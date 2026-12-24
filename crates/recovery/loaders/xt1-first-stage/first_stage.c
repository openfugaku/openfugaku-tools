/* First stage of an X-T1 5.52 recovery card.
 *
 * The boot ROM loads this as ffboot.bin and start.S moves it to SRAM. It reads ffmain.bin (the RAM image) to the
 * address where the ROM would have put ffboot.bin, checks its size and CRC-32, and hands over like the ROM.
 * The ROM restarts the whole 30 MB file after one failed read, three times at most; this retries 32 KiB blocks.
 *
 * Green LED: toggles every 256 KiB while loading. Red blinks, repeated: 1 = ffmain.bin did not open, 2 = empty or
 * over 64 MiB, 3 = one block failed every retry, 8 = wrong size or CRC-32.
 *
 * It writes RAM, SD0 and the LED pins only. ROM addresses are for the 16 KiB EXR II boot ROM with SHA-256
 * 4ecedfbfc1910bde488d36abe4380621f8845e6afcfc6cf54a49a33ec0abf9be; LED pins are the X-T1's.
 * build.sh defines IMAGE_SIZE and a placeholder IMAGE_CRC, which the card builder replaces.
 *
 * With GCC 16.1.0 and the real CRC-32 this builds the exact program that recovered a camera. Keep it that way, or
 * test the change on one.
 */
#include <stdint.h>

#define REG32(a) (*(volatile uint32_t *)(a))
#define REG16(a) (*(volatile uint16_t *)(a))
#define REG8(a) (*(volatile uint8_t *)(a))

/* ROM routines (ARM state, AAPCS). */
#define rom_setclk ((void (*)(int ctl, unsigned field))0x800010ac)              /* SD clock off, divider, wait stable, on */
#define rom_cmd ((int (*)(int ctl, unsigned cmd_mode, unsigned arg))0x800010f4) /* 0 = ok */
#define rom_hw_reset ((int (*)(int ctl))0x8000155c)                            /* reset all, power, 4-bit; 0 = ok */
#define rom_card_init ((int (*)(int ctl))0x80001184)                           /* CMD0..ACMD6; 0 = ok */
#define rom_open ((int (*)(const char *name))0x80001dc4)                       /* 0 = ok */
#define rom_read ((int (*)(void *dst, unsigned len, uint16_t *count))0x80001e88) /* len <= 0xffff; 0 = ok */

#define SD0 0xfff50000u
#define SD_RESPONSE (SD0 + 0x10)
#define SD_CLOCK (SD0 + 0x2c)
#define SD_RESET (SD0 + 0x2f)
#define SD_NORMAL_STATUS (SD0 + 0x30)
#define SD_ERROR_STATUS (SD0 + 0x32)

#define ROM_FILE 0xfff00404u  /* ROM FAT volume + open-file state, 0x30 bytes */
#define ROM_FILE_SIZE (ROM_FILE + 0x20)
#define ROM_CARD_RCA 0xfff00434u /* RCA << 16, written by the ROM after CMD3 */

#define LOAD_ADDRESS 0x40000000u /* where the ROM loads ffboot.bin (literal at ROM 0x80000a94) */
#define CHUNK 0x8000u            /* the ROM's own chunk size */
/* A limit for the load; check_image() then requires the exact size. */
#define MAX_IMAGE 0x04000000u
#define CHUNK_TRIES 48
#define CARD_INIT_TABLE_WORDS 20
#define SLOWDOWN 4 /* run SD0 at base/4 (~11.8 MHz) whatever divider the ROM left */

/* GPIO port 15 (0xfff893c0): data register writes are mask << 16 | value. */
#define LED_DATA 0xfff893c0u
#define LED_GREEN 0x00050001u /* pin 0 high, pin 2 low */
#define LED_RED 0x00050004u
#define LED_OFF 0x00050005u

static const struct { uint32_t address, clear, value; } led_init[] = {
    /* what the X-T1 green LED card writes: pin 0, then pin 2 */
    {0xfff893d8, 3, 0},     {0xfff893cc, 0, 0x30000},  {0xfff893c8, 0, 0x10001},
    {0xfff893c0, 0, 0x10001}, {0xfff893c4, 0, 0x10001}, {0xfff893d8, 0x30, 0},
    {0xfff893cc, 0, 0x300000}, {0xfff893c8, 0, 0x40004}, {0xfff893c0, 0, 0x40000},
    {0xfff893c4, 0, 0x40004},
};

static unsigned base_ratio, run_ratio; /* SD clock = 47.3 MHz base / ratio */

static void delay(unsigned n)
{
    while (n--)
        __asm__ volatile("");
}

/* SDHCI 3.0 10-bit divider: N in bits 15:8 (low) and 7:6 (high); clock = base / (N ? 2N : 1). */
static unsigned clock_ratio(unsigned control)
{
    unsigned n = (control >> 8 & 0xff) | (control >> 6 & 3) << 8;
    return n ? 2 * n : 1;
}
static unsigned clock_field(unsigned ratio)
{
    unsigned n = ratio / 2;
    if (n > 0x3ff)
        n = 0x3ff;
    return (n & 0xff) << 8 | (n >> 8) << 6;
}

static void fail(unsigned code)
{
    for (;;) {
        for (unsigned i = 0; i < code; i++) {
            REG32(LED_DATA) = LED_RED;
            delay(3000000);
            REG32(LED_DATA) = LED_OFF;
            delay(3000000);
        }
        delay(20000000);
    }
}

static int card_state(void)
{
    if (rom_cmd(0, 0x0d1a0000, REG32(ROM_CARD_RCA))) /* CMD13 SEND_STATUS, R1 */
        return -1;
    return REG32(SD_RESPONSE) >> 9 & 15;
}

static void line_reset(void)
{
    REG8(SD_RESET) = 6; /* software reset for CMD and DAT lines; the ROM never does this */
    while (REG8(SD_RESET) & 6)
        ;
    REG16(SD_ERROR_STATUS) = 0xffff;
    REG16(SD_NORMAL_STATUS) = 0xffff;
}

/* After a failed read: clear the host, put the card back in transfer state, else re-initialize. */
static void recover(unsigned attempt)
{
    line_reset();
    delay(200000);
    int state = card_state();
    if (state == 5 || state == 6) { /* data / receive: stop the transfer like ROM 0x80001414 */
        rom_cmd(0, 0x0cdb0000, 0);
        line_reset();
        state = card_state();
    }
    if (state == 4 && attempt % 8 != 7)
        return;
    /* Full re-init without ROM 0x80001308, which would rewrite SD0's parent clock (0xfff88028). */
    if (run_ratio < base_ratio * SLOWDOWN * 4)
        run_ratio *= 2; /* each re-init halves the clock, down to ~2.9 MHz */
    if (rom_hw_reset(0))
        return;
    rom_setclk(0, clock_field(base_ratio * 128)); /* ~370 kHz, stock identification divider 0x4000 */
    /* ROM 0x80001184 reads its 10-entry command table through the reset-time ROM alias at 0x22e0
     * (literal at 0x80001658). After the remap 0 is DRAM, so put the table there for the call. */
    uint32_t saved[CARD_INIT_TABLE_WORDS];
    for (unsigned i = 0; i < CARD_INIT_TABLE_WORDS; i++) {
        saved[i] = REG32(LOAD_ADDRESS + 0x22e0 + 4 * i);
        REG32(LOAD_ADDRESS + 0x22e0 + 4 * i) = REG32(0x800022e0 + 4 * i);
    }
    int failed = rom_card_init(0);
    for (unsigned i = 0; i < CARD_INIT_TABLE_WORDS; i++)
        REG32(LOAD_ADDRESS + 0x22e0 + 4 * i) = saved[i];
    if (!failed)
        rom_setclk(0, clock_field(run_ratio));
    line_reset();
}

static uint32_t crc32(const uint32_t *p, uint32_t bytes);
static void check_image(uint32_t size);
static uint32_t crc32(const uint32_t *p, uint32_t bytes)
{
    static const uint32_t t[16] = {
        0x00000000, 0x1db71064, 0x3b6e20c8, 0x26d930ac, 0x76dc4190, 0x6b6b51f4, 0x4db26158, 0x5005713c,
        0xedb88320, 0xf00f9344, 0xd6d6a3e8, 0xcb61b38c, 0x9b64c2b0, 0x86d3d2d4, 0xa00ae278, 0xbdbdf21c,
    };
    uint32_t c = ~0u;
    for (uint32_t i = 0; i < bytes; i++) {
        uint32_t b = p[i / 4] >> (8 * (i % 4)) & 0xff;
        c = t[(c ^ b) & 15] ^ c >> 4;
        c = t[(c ^ b >> 4) & 15] ^ c >> 4;
    }
    return ~c;
}

static void check_image(uint32_t size)
{
    if (size != IMAGE_SIZE || crc32((const uint32_t *)LOAD_ADDRESS, size) != IMAGE_CRC)
        fail(8);
}

void stage1_main(void)
{
    for (unsigned i = 0; i < sizeof led_init / sizeof led_init[0]; i++) {
        uint32_t v = led_init[i].value;
        if (led_init[i].clear)
            v |= REG32(led_init[i].address) & ~led_init[i].clear;
        REG32(led_init[i].address) = v;
    }

    unsigned original = REG16(SD_CLOCK) & 0xffc0;
    /* Ratios are from the raw 47.3 MHz base: both ffsys headers keep that parent, only +0x33c's divider
     * differs (stock 0 -> 47.3 MHz, alt-header 0x200 -> 11.8 MHz), so ~11.8 MHz results either way. */
    base_ratio = 1;
    (void)clock_ratio;
    run_ratio = base_ratio * SLOWDOWN;
    rom_setclk(0, clock_field(run_ratio));

    unsigned attempt = 0;
    while (rom_open("ffmain.bin")) {
        if (++attempt == 16)
            fail(1);
        recover(attempt);
    }
    uint32_t size = REG32(ROM_FILE_SIZE);
    if (size == 0 || size > MAX_IMAGE)
        fail(2);

    uint32_t snapshot[12];
    unsigned chunk = 0;
    for (uint32_t pos = 0; pos < size; pos += CHUNK, chunk++) {
        unsigned len = size - pos < CHUNK ? size - pos : CHUNK;
        for (unsigned i = 0; i < 12; i++)
            snapshot[i] = REG32(ROM_FILE + 4 * i);
        for (attempt = 0;; attempt++) {
            uint16_t count = 0;
            if (rom_read((void *)(LOAD_ADDRESS + pos), len, &count) == 0 && count == len)
                break;
            if (attempt == CHUNK_TRIES)
                fail(3);
            recover(attempt);
            /* Rewind to the chunk start: the ROM closes the file on error and keeps no other state. */
            for (unsigned i = 0; i < 12; i++)
                REG32(ROM_FILE + 4 * i) = snapshot[i];
        }
        if (chunk % 8 == 7)
            REG32(LED_DATA) = chunk & 8 ? LED_OFF : LED_GREEN;
    }

    check_image(size);
    rom_setclk(0, original); /* leave SD0 as the ROM would have */
    REG32(LED_DATA) = LED_OFF; /* the image's entry code lights it again */
}
