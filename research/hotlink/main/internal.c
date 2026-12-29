/* ESP32-C5 SPI2 receive test. Drive the input matrix with constants.
 * No connection to external SPI pins. Only built in the RAM test profile. */
#include <inttypes.h>
#include <stdio.h>
#include <string.h>
#include "driver/spi_slave.h"
#include "esp_attr.h"
#include "esp_rom_gpio.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "soc/gpio_sig_map.h"

enum { RUNS = 3, FRAMES = 128, MAX_BYTES = 1024, MAX_DEPTH = 4 };
static DMA_ATTR uint8_t rx[MAX_DEPTH][MAX_BYTES];
static uint8_t stimulus[MAX_BYTES];
static spi_slave_transaction_t descriptors[MAX_DEPTH];
static volatile unsigned armed, completed;
static volatile int64_t setup_us[FRAMES], done_us[FRAMES];

static void IRAM_ATTR ready(spi_slave_transaction_t *t)
{
    unsigned i = armed;
    if (i < FRAMES) setup_us[i] = esp_timer_get_time();
    armed = i + 1;
}

static void IRAM_ATTR done(spi_slave_transaction_t *t)
{
    unsigned i = completed;
    if (i < FRAMES) done_us[i] = esp_timer_get_time();
    completed = i + 1;
}

static inline void input(unsigned signal, bool high)
{
    esp_rom_gpio_connect_in_signal(high ? GPIO_MATRIX_CONST_ONE_INPUT :
                                   GPIO_MATRIX_CONST_ZERO_INPUT, signal, false);
}

static void send_frame(unsigned bytes)
{
    input(FSPICS0_IN_IDX, false);
    for (unsigned i = 0; i < bytes; ++i) {
        for (unsigned mask = 128; mask; mask >>= 1) {
            input(FSPID_IN_IDX, stimulus[i] & mask);
            input(FSPICLK_IN_IDX, true);
            input(FSPICLK_IN_IDX, false);
        }
    }
    input(FSPICS0_IN_IDX, true);
}

static void submit(unsigned slot, unsigned bytes)
{
    spi_slave_transaction_t *t = &descriptors[slot];
    *t = (spi_slave_transaction_t){ .length = bytes * 8, .rx_buffer = rx[slot] };
    ESP_ERROR_CHECK(spi_slave_queue_trans(SPI2_HOST, t, pdMS_TO_TICKS(500)));
}

static bool trial(unsigned bytes, unsigned depth, bool dma)
{
    armed = completed = 0;
    spi_bus_config_t bus = {
        .mosi_io_num = -1, .miso_io_num = -1, .sclk_io_num = -1,
        .quadwp_io_num = -1, .quadhd_io_num = -1, .max_transfer_sz = bytes,
    };
    spi_slave_interface_config_t slave = {
        .spics_io_num = -1, .mode = 0, .queue_size = depth,
        .post_setup_cb = ready, .post_trans_cb = done,
    };
    ESP_ERROR_CHECK(spi_slave_initialize(SPI2_HOST, &bus, &slave,
                                        dma ? SPI_DMA_CH_AUTO : SPI_DMA_DISABLED));
    input(FSPICS0_IN_IDX, true);
    input(FSPICLK_IN_IDX, false);
    input(FSPID_IN_IDX, false);
    for (unsigned i = 0; i < depth; ++i) submit(i, bytes);
    for (unsigned i = 0; i < FRAMES; ++i) {
        uint32_t x = i ^ 0x70000000u;
        memcpy(stimulus, &i, 4);
        for (unsigned j = 4; j < bytes; ++j) {
            x = x * 1664525u + 1013904223u;
            stimulus[j] = x >> 24;
        }
        int64_t limit = esp_timer_get_time() + 100000;
        while (armed <= i && esp_timer_get_time() < limit) {}
        if (armed != i + 1) {
            printf("FAIL setup frame=%u armed=%u\n", i, armed);
            return false;
        }
        send_frame(bytes);
        unsigned slot = i % depth;
        spi_slave_transaction_t *t = NULL;
        esp_err_t result = spi_slave_get_trans_result(SPI2_HOST, &t, pdMS_TO_TICKS(500));
        if (result != ESP_OK || t != &descriptors[slot] || t->trans_len != bytes * 8 ||
            completed != i + 1 || memcmp(stimulus, rx[slot], bytes)) {
            printf("FAIL frame=%u result=%d bits=%u completed=%u\n",
                   i, result, t ? (unsigned)t->trans_len : 0, completed);
            return false;
        }
        if (i + depth < FRAMES) submit(slot, bytes);
    }
    ESP_ERROR_CHECK(spi_slave_free(SPI2_HOST));
    int64_t sum = 0, peak = 0;
    for (unsigned i = 1; i < FRAMES; ++i) {
        int64_t gap = setup_us[i] - done_us[i - 1];
        if (gap < 0) return false;
        sum += gap;
        if (gap > peak) peak = gap;
    }
    printf("RX bytes=%u depth=%u dma=%d frames=%u gap_sum_us=%" PRId64
           " gap_max_us=%" PRId64 " span_us=%" PRId64 "\n",
           bytes, depth, dma, FRAMES, sum, peak, done_us[FRAMES-1] - setup_us[0]);
    return true;
}

static bool sweep(void)
{
    for (unsigned bytes = 16; bytes <= MAX_BYTES; bytes *= 4) {
        for (unsigned dma = bytes > 64; dma <= 1; ++dma) {
            for (unsigned depth = 1; depth <= MAX_DEPTH; depth *= 2) {
                vTaskDelay(1);
                if (!trial(bytes, depth, dma)) {
                    printf("STOP bytes=%u depth=%u dma=%u\n", bytes, depth, dma);
                    return false;
                }
            }
        }
    }
    return true;
}

void app_main(void)
{
    printf("Internal SPI2 RX mode 0\n");
    for (unsigned i = 0; i < RUNS; ++i) {
        printf("RUN %u\n", i + 1);
        if (!sweep()) return;
    }
    printf("RX PASS\n");
}
