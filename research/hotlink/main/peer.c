/* Isolated four-wire bench. No driver or pin is configured until the
 * operator requests one run on USB. Do not attach to a shared data line. */
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include "driver/spi_slave.h"
#include "driver/gpio.h"
#include "esp_attr.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "soc/spi_pins.h"

enum {
    BYTES = CONFIG_HOTLINK_BYTES, COUNT = CONFIG_HOTLINK_COUNT,
    STREAM_COUNT = CONFIG_HOTLINK_STREAM_COUNT,
    DEPTH = CONFIG_HOTLINK_DEPTH, TOTAL = COUNT * BYTES,
};
#ifdef CONFIG_HOTLINK_DMA
#define ENGINE SPI_DMA_CH_AUTO
#else
#define ENGINE SPI_DMA_DISABLED
_Static_assert(BYTES <= 64, "Enable DMA above 64 bytes");
#endif
_Static_assert(BYTES % 4 == 0 && TOTAL <= 65536 && DEPTH <= COUNT, "Invalid run size");

static DMA_ATTR uint8_t tx[COUNT][BYTES], rx[COUNT][BYTES];
static spi_slave_transaction_t transactions[DEPTH];
static volatile int64_t first_ready, last_done, max_interval;

static void IRAM_ATTR ready(spi_slave_transaction_t *transaction)
{
    if (!first_ready) first_ready = esp_timer_get_time();
}

static void IRAM_ATTR done(spi_slave_transaction_t *transaction)
{
    int64_t now = esp_timer_get_time();
    if (last_done && now - last_done > max_interval) max_interval = now - last_done;
    last_done = now;
}

static void release_output(void)
{
    ESP_ERROR_CHECK(gpio_reset_pin(SPI2_IOMUX_PIN_NUM_MISO));
    ESP_ERROR_CHECK(gpio_set_pull_mode(SPI2_IOMUX_PIN_NUM_MISO, GPIO_FLOATING));
}

static void queue(unsigned index, unsigned slot)
{
    spi_slave_transaction_t *t = &transactions[index % DEPTH];
    *t = (spi_slave_transaction_t){
        .length = BYTES * 8, .rx_buffer = rx[slot], .tx_buffer = tx[slot]
    };
    ESP_ERROR_CHECK(spi_slave_queue_trans(SPI2_HOST, t, pdMS_TO_TICKS(1000)));
}

/* Reproducible stimulus, with different payloads in each direction. */
static void pattern(uint8_t *frame, uint32_t seq, uint32_t seed)
{
    memcpy(frame, &seq, 4);
    uint32_t x = seed ^ seq;
    for (unsigned i = 4; i < BYTES; ++i) {
        x = x * 1664525u + 1013904223u;
        frame[i] = x >> 24;
    }
}

static void dump(char direction, const uint8_t *data)
{
    for (unsigned i = 0; i < TOTAL; i += 32) {
        printf("%c %u ", direction, i);
        for (unsigned j = i; j < TOTAL && j < i + 32; ++j) printf("%02x", data[j]);
        putchar('\n');
    }
}

void app_main(void)
{
    printf("Hotlink idle. Send ! for a burst or S for one continuous run on isolated SPI2.\n");
    int command;
    while ((command = getchar()) != '!' && command != 'S') {
        clearerr(stdin);
        vTaskDelay(pdMS_TO_TICKS(50));
    }
    const bool stream = command == 'S';
    const unsigned count = stream ? STREAM_COUNT : COUNT;
    unsigned errors = 0, first_error = count;
    static uint8_t expected[BYTES];
    for (unsigned i = 0; i < (stream ? DEPTH : COUNT); ++i) pattern(tx[i], i, 0xc5000000u);
    spi_bus_config_t bus = {
        .mosi_io_num = SPI2_IOMUX_PIN_NUM_MOSI, .miso_io_num = SPI2_IOMUX_PIN_NUM_MISO,
        .sclk_io_num = SPI2_IOMUX_PIN_NUM_CLK, .quadwp_io_num = -1,
        .quadhd_io_num = -1, .max_transfer_sz = BYTES,
    };
    spi_slave_interface_config_t slave = {
        .spics_io_num = SPI2_IOMUX_PIN_NUM_CS, .mode = CONFIG_HOTLINK_MODE,
        .queue_size = DEPTH, .post_setup_cb = ready, .post_trans_cb = done,
    };
    ESP_ERROR_CHECK(spi_slave_initialize(SPI2_HOST, &bus, &slave, ENGINE));
    printf("%s bytes=%d count=%u depth=%d mode=%d dma=%d\n",
           stream ? "STREAM" : "BEGIN", BYTES, count, DEPTH, CONFIG_HOTLINK_MODE, ENGINE != SPI_DMA_DISABLED);
    fflush(stdout);
    vTaskDelay(pdMS_TO_TICKS(100));
    uint32_t idle = ulTaskGetIdleRunTimeCounter();
    int64_t start = esp_timer_get_time();
    for (unsigned i = 0; i < DEPTH; ++i) queue(i, i);
    for (unsigned i = 0; i < count; ++i) {
        spi_slave_transaction_t *t = NULL;
        esp_err_t status = spi_slave_get_trans_result(SPI2_HOST, &t, pdMS_TO_TICKS(5000));
        if (status != ESP_OK || t != &transactions[i % DEPTH] || t->trans_len != BYTES * 8) {
            /* The driver owns any outstanding buffers. Keep them alive. */
            release_output();
            printf("FAIL frame=%u status=%d bits=%u reset peer before retry\n",
                   i, status, t ? (unsigned)t->trans_len : 0);
            return;
        }
        if (esp_timer_get_time() - start >= 1800000000LL) {
            release_output();
            printf("FAIL frame=%u time limit, reset peer before retry\n", i);
            return;
        }
        unsigned slot = i % DEPTH;
        if (stream) {
            pattern(expected, i, 0x70000000u);
            if (memcmp(expected, rx[slot], BYTES)) {
                if (!errors) first_error = i;
                ++errors;
            }
        }
        if (i + DEPTH < count) {
            if (stream) pattern(tx[slot], i + DEPTH, 0xc5000000u);
            queue(i + DEPTH, stream ? slot : i + DEPTH);
        }
    }
    int64_t end = esp_timer_get_time();
    idle = ulTaskGetIdleRunTimeCounter() - idle;
    ESP_ERROR_CHECK(spi_slave_free(SPI2_HOST));
    release_output();
    if (stream) {
        printf("STREAM_END elapsed_us=%" PRId64 " idle_us=%" PRIu32 " armed_us=%" PRId64
               " max_interval_us=%" PRId64 " errors=%u first_error=%u\n",
               end - start, idle, last_done - first_ready, max_interval, errors, first_error);
        return;
    }
    for (unsigned i = 0; i < COUNT; ++i) {
        pattern(expected, i, 0x70000000u);
        errors += memcmp(expected, rx[i], BYTES) != 0;
    }
    dump('T', (const uint8_t *)tx);
    dump('R', (const uint8_t *)rx);
    printf("END elapsed_us=%" PRId64 " idle_us=%" PRIu32 " armed_us=%" PRId64
           " errors=%u\n", end - start, idle, last_done - first_ready, errors);
}
