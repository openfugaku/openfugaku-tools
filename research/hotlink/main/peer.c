/* Isolated four-wire bench. No driver or pin is configured until the
 * operator requests one run on USB. Do not attach to a shared data line. */
#include <inttypes.h>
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
static volatile int64_t first_ready, last_done;

static void IRAM_ATTR ready(spi_slave_transaction_t *transaction)
{
    if (transaction->tx_buffer == tx[0]) first_ready = esp_timer_get_time();
}

static void IRAM_ATTR done(spi_slave_transaction_t *transaction)
{
    last_done = esp_timer_get_time();
}

static void release_output(void)
{
    ESP_ERROR_CHECK(gpio_reset_pin(SPI2_IOMUX_PIN_NUM_MISO));
    ESP_ERROR_CHECK(gpio_set_pull_mode(SPI2_IOMUX_PIN_NUM_MISO, GPIO_FLOATING));
}

static void queue(unsigned index)
{
    spi_slave_transaction_t *t = &transactions[index % DEPTH];
    *t = (spi_slave_transaction_t){
        .length = BYTES * 8, .rx_buffer = rx[index], .tx_buffer = tx[index]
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
    printf("Hotlink idle. Send ! on USB to enable isolated SPI2 for one run.\n");
    while (getchar() != '!') {
        clearerr(stdin);
        vTaskDelay(pdMS_TO_TICKS(50));
    }
    for (unsigned i = 0; i < COUNT; ++i) pattern(tx[i], i, 0xc5000000u);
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
    printf("BEGIN bytes=%d count=%d depth=%d mode=%d dma=%d\n",
           BYTES, COUNT, DEPTH, CONFIG_HOTLINK_MODE, ENGINE != SPI_DMA_DISABLED);
    fflush(stdout);
    vTaskDelay(pdMS_TO_TICKS(100));
    uint32_t idle = ulTaskGetIdleRunTimeCounter();
    int64_t start = esp_timer_get_time();
    for (unsigned i = 0; i < DEPTH; ++i) queue(i);
    for (unsigned i = 0; i < COUNT; ++i) {
        spi_slave_transaction_t *t = NULL;
        esp_err_t status = spi_slave_get_trans_result(SPI2_HOST, &t, pdMS_TO_TICKS(5000));
        if (status != ESP_OK || t != &transactions[i % DEPTH] || t->trans_len != BYTES * 8) {
            /* The driver owns any outstanding buffers. Keep them alive. */
            release_output();
            printf("FAIL frame=%u status=%d bits=%u reset peer before retry\n",
                   i, status, t ? (unsigned)t->trans_len : 0);
            return;
        }
        if (i + DEPTH < COUNT) queue(i + DEPTH);
    }
    int64_t end = esp_timer_get_time();
    idle = ulTaskGetIdleRunTimeCounter() - idle;
    ESP_ERROR_CHECK(spi_slave_free(SPI2_HOST));
    release_output();
    unsigned errors = 0;
    static uint8_t expected[BYTES];
    for (unsigned i = 0; i < COUNT; ++i) {
        pattern(expected, i, 0x70000000u);
        errors += memcmp(expected, rx[i], BYTES) != 0;
    }
    dump('T', (const uint8_t *)tx);
    dump('R', (const uint8_t *)rx);
    printf("END elapsed_us=%" PRId64 " idle_us=%" PRIu32 " armed_us=%" PRId64
           " errors=%u\n", end - start, idle, last_done - first_ready, errors);
}
