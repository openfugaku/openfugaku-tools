/* Clock sweep: this board supplies the clock and the other end answers.
 * Three wires and ground, each through a series resistor (README).
 * Nothing is driven until the operator arms the run over USB and the other
 * end then sends its start pattern on select. */
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/spi_master.h"
#include "esp_attr.h"
#include "esp_rom_sys.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "hal/gpio_ll.h"
#include "soc/gpio_struct.h"
#include "soc/spi_pins.h"
#include "sweep_frame.h"

enum {
    SELECT = SPI2_IOMUX_PIN_NUM_CS, CLOCK = SPI2_IOMUX_PIN_NUM_CLK, DATA = SPI2_IOMUX_PIN_NUM_MOSI,
    FRAMES = 16, KNOCKS = 5, RELEASE_US = 100000, ARM_US = 120 * 1000000,
    RECEIVE = 2, TRANSMIT = 3, /* named from the other end, as in its report */
};

/* Exact divisions of the 160 MHz source. */
static const int rates[] = {
    250000, 1000000, 2000000, 4000000, 5000000, 8000000,
    10000000, 13333333, 16000000, 20000000, 26666666, 40000000,
};
enum { STEPS = sizeof rates / sizeof *rates };

struct step { int hz; unsigned frames, good, bits, late; };
static struct step results[STEPS][2];
static DRAM_ATTR uint8_t tx[STEPS][FRAMES][SWEEP_FRAME_BYTES], rx[STEPS][FRAMES][SWEEP_FRAME_BYTES];

static inline IRAM_ATTR bool selected(void) { return !gpio_ll_get_level(&GPIO, SELECT); }

static void release_wires(void)
{
    const int pins[] = {CLOCK, DATA, SELECT};
    for (unsigned i = 0; i < 3; ++i) {
        ESP_ERROR_CHECK(gpio_reset_pin(pins[i]));
        ESP_ERROR_CHECK(gpio_set_pull_mode(pins[i], GPIO_FLOATING));
        ESP_ERROR_CHECK(gpio_set_direction(pins[i], GPIO_MODE_INPUT));
    }
}

/* Five low pulses of 50 us, 50 us apart. Ordinary use of the wire holds it
 * low for a millisecond or more. Interrupts stay off for one pulse at most. */
static bool IRAM_ATTR knocked(int64_t deadline)
{
    unsigned count = 0;
    int64_t rose = 0;
    while (esp_timer_get_time() < deadline) {
        if (!selected()) {
            if (count && esp_timer_get_time() - rose > 200) count = 0;
            continue;
        }
        int64_t fell = esp_timer_get_time();
        while (selected() && esp_timer_get_time() - fell < 1000) {}
        rose = esp_timer_get_time();
        int64_t width = rose - fell;
        count = width >= 25 && width <= 150 ? count + 1 : 0;
        if (count == KNOCKS) return true;
    }
    return false;
}

static esp_err_t attach(spi_device_handle_t *device, int hz)
{
    spi_device_interface_config_t config = {
        .mode = 3, .clock_source = SPI_CLK_SRC_PLL_F160M, .clock_speed_hz = hz,
        .spics_io_num = -1, .queue_size = 1,
        /* One data wire. Extra clocks would shift the other end's frame. */
        .flags = SPI_DEVICE_3WIRE | SPI_DEVICE_HALFDUPLEX | SPI_DEVICE_NO_DUMMY,
        /* Read on the following edge: half a cycle more for the reply. */
        .sample_point = SPI_SAMPLING_POINT_PHASE_0,
    };
    return spi_bus_add_device(SPI2_HOST, &config, device);
}

/* Wait for the next selection. The other end is ready once it goes low. */
static bool IRAM_ATTR wait_select(void)
{
    int64_t limit = esp_timer_get_time() + RELEASE_US;
    while (!selected()) if (esp_timer_get_time() > limit) return false;
    return true;
}

static bool IRAM_ATTR wait_release(void)
{
    int64_t limit = esp_timer_get_time() + RELEASE_US;
    while (selected()) if (esp_timer_get_time() > limit) return false;
    return true;
}

/* Left alone, the serial block holds the data wire low between sends, and
 * its clock rests low until the first transfer. So the pad's output enable
 * is ours, on only around a send, and a transfer nobody listens to comes
 * first. The caller must not have been selected yet. */
static inline IRAM_ATTR void drive_data(bool drive)
{
    if (drive) gpio_ll_output_enable(&GPIO, DATA);
    else gpio_ll_output_disable(&GPIO, DATA);
}

static esp_err_t start_bus(void)
{
    spi_bus_config_t bus = {
        .mosi_io_num = DATA, .miso_io_num = -1, .sclk_io_num = CLOCK,
        .quadwp_io_num = -1, .quadhd_io_num = -1, .max_transfer_sz = SWEEP_FRAME_BYTES,
        .flags = SPICOMMON_BUSFLAG_GPIO_PINS, /* the matrix can gate the pad */
    };
    esp_err_t status = spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_DISABLED);
    if (status != ESP_OK) return status;
    gpio_ll_set_output_enable_ctrl(&GPIO, DATA, false, false);
    drive_data(false);
    spi_device_handle_t device;
    status = attach(&device, rates[STEPS - 1]);
    if (status != ESP_OK) return status;
    spi_transaction_t t = {.length = 8, .tx_buffer = tx};
    status = spi_device_polling_transmit(device, &t);
    spi_bus_remove_device(device);
    return status;
}

static const char *run(void)
{
    if (start_bus() != ESP_OK) return "bus";
    const char *error = NULL;
    for (unsigned s = 0; s < STEPS && !error; ++s) {
        spi_device_handle_t device;
        int khz = 0;
        if (attach(&device, rates[s]) != ESP_OK) { error = "device"; break; }
        spi_device_get_actual_freq(device, &khz);
        spi_device_acquire_bus(device, portMAX_DELAY);
        for (unsigned d = 0; d < 2 && !error; ++d) {
            struct step *result = &results[s][d];
            result->hz = khz * 1000;
            for (unsigned f = 0; f < FRAMES; ++f) {
                spi_transaction_t t = {0};
                if (d) t.rxlength = SWEEP_FRAME_BYTES * 8, t.rx_buffer = rx[s][f];
                else t.length = SWEEP_FRAME_BYTES * 8, t.tx_buffer = tx[s][f];
                if (!wait_select()) { error = "select"; break; }
                esp_rom_delay_us(5);
                drive_data(!d);
                esp_err_t status = spi_device_polling_transmit(device, &t);
                drive_data(false);
                if (status != ESP_OK) { error = "transfer"; break; }
                ++result->frames;
                if (!wait_release()) { ++result->late; error = "release"; break; }
            }
        }
        spi_device_release_bus(device);
        spi_bus_remove_device(device);
    }
    spi_bus_free(SPI2_HOST);
    return error;
}

static void report(const char *error)
{
    for (unsigned s = 0; s < STEPS; ++s) {
        for (unsigned d = 0; d < 2; ++d) {
            struct step *r = &results[s][d];
            if (d) for (unsigned f = 0; f < r->frames; ++f) {
                uint8_t want[SWEEP_FRAME_BYTES];
                sweep_frame(want, TRANSMIT, s, f);
                unsigned bits = sweep_bit_errors(rx[s][f], want);
                r->bits += bits;
                r->good += !bits;
            }
            printf("STEP %u test=%u hz=%d frames=%u good=%u bits=%u late=%u\n",
                   s, d ? TRANSMIT : RECEIVE, r->hz, r->frames, r->good, r->bits, r->late);
            /* The first frame that went wrong, to tell a shift from noise. */
            for (unsigned f = 0; d && f < r->frames; ++f) {
                uint8_t want[SWEEP_FRAME_BYTES];
                sweep_frame(want, TRANSMIT, s, f);
                if (!sweep_bit_errors(rx[s][f], want)) continue;
                printf("BAD %u %u ", s, f);
                for (unsigned i = 0; i < SWEEP_FRAME_BYTES; ++i) printf("%02x", rx[s][f][i]);
                putchar('\n');
                break;
            }
        }
    }
    printf("SWEEP_END %s\n", error ? error : "ok");
}

/* With nothing connected: after a send at each rate the data wire must follow
 * a weak pull either way, so it is not driven, and a read must see it. */
static void self_test(void)
{
    ESP_ERROR_CHECK(start_bus());
    unsigned failed = 0;
    for (unsigned s = 0; s < STEPS; ++s) {
        spi_device_handle_t device;
        int khz = 0;
        ESP_ERROR_CHECK(attach(&device, rates[s]));
        ESP_ERROR_CHECK(spi_device_get_actual_freq(device, &khz));
        ESP_ERROR_CHECK(spi_device_acquire_bus(device, portMAX_DELAY));
        /* Bits: 1 clock not idle high, 2 and 4 data driven low or high after
         * a send, 8 and 16 a slow read that missed the pull, 32 a send that
         * never reached the pad. */
        ESP_ERROR_CHECK(gpio_input_enable(CLOCK));
        unsigned faults = gpio_get_level(CLOCK) != 1;
        int64_t start = 0, took = 0;
        for (unsigned pull = 0; pull < 2; ++pull) {
            uint8_t back[SWEEP_FRAME_BYTES] = {0};
            spi_transaction_t send = {.length = SWEEP_FRAME_BYTES * 8, .tx_buffer = tx[s][pull]};
            spi_transaction_t read = {.rxlength = SWEEP_FRAME_BYTES * 8, .rx_buffer = back};
            gpio_set_pull_mode(DATA, pull ? GPIO_PULLUP_ONLY : GPIO_PULLDOWN_ONLY);
            start = esp_timer_get_time();
            drive_data(true);
            ESP_ERROR_CHECK(spi_device_polling_transmit(device, &send));
            took = esp_timer_get_time() - start;
            /* Still driven here: low, against the pull. */
            if (pull && gpio_get_level(DATA)) faults |= 32;
            drive_data(false);
            esp_rom_delay_us(20);
            if (gpio_get_level(DATA) != (int)pull) faults |= pull ? 2 : 4;
            ESP_ERROR_CHECK(spi_device_polling_transmit(device, &read));
            /* The weak pull is too slow to follow a faster clock. */
            for (unsigned i = 0; rates[s] <= 2000000 && i < SWEEP_FRAME_BYTES; ++i)
                if (back[i] != (pull ? 0xff : 0)) faults |= pull ? 8 : 16;
        }
        failed += faults != 0;
        printf("SELF hz=%d send_us=%d faults=%u\n", khz * 1000, (int)took, faults);
        spi_device_release_bus(device);
        spi_bus_remove_device(device);
    }
    spi_bus_free(SPI2_HOST);
    release_wires();
    printf("SELF_END failed=%u\n", failed);
}

void app_main(void)
{
    release_wires();
    for (unsigned s = 0; s < STEPS; ++s)
        for (unsigned f = 0; f < FRAMES; ++f) sweep_frame(tx[s][f], RECEIVE, s, f);
    printf("Hotlink clock sweep idle. Send c to arm, t with nothing connected to self-test.\n");
    for (;;) {
        int key;
        while ((key = getchar()) != 'c' && key != 't') {
            clearerr(stdin);
            vTaskDelay(pdMS_TO_TICKS(50));
        }
        if (key == 't') {
            self_test();
            continue;
        }
        memset(results, 0, sizeof results);
        memset(rx, 0, sizeof rx);
        printf("ARMED\n");
        fflush(stdout);
        vTaskDelay(pdMS_TO_TICKS(20));
        if (!knocked(esp_timer_get_time() + ARM_US)) {
            printf("SWEEP_END no start pattern\n");
            continue;
        }
        const char *error = run();
        release_wires();
        report(error);
    }
}
