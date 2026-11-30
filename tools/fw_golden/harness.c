/*
 * Runs the Explorer firmware's own send_data_packet() (User/Src/packet.c)
 * on the host and prints each frame with the inputs that produced it.
 * Output: tests/data/explorer_fw_golden.txt. See gen.sh.
 */
#include <stdio.h>
#include <string.h>

#include "User/Inc/packet.h"

static int64_t g_now_us;
static uint8_t g_frame[65536];
static uint16_t g_frame_len;

int64_t mcu_utils_systime_get_unix_time_us(void) { return g_now_us; }
bool mcu_utils_uart1_tx_ready(void) { return true; }
HAL_StatusTypeDef mcu_utils_uart1_write(uint8_t* tx_data, uint16_t tx_len, bool wait) {
    (void)wait;
    memcpy(g_frame, tx_data, tx_len);
    g_frame_len = tx_len;
    return HAL_OK;
}

static uint64_t rng = 0x243F6A8885A308D3ull;
static uint32_t next_u32(void) {
    rng = rng * 6364136223846793005ull + 1442695040888963407ull;
    return (uint32_t)(rng >> 32);
}

static uint32_t f2u(float f) { uint32_t u; memcpy(&u, &f, 4); return u; }

static void run(const char* sensors, uint8_t sr, uint16_t interval, bool gnss, int64_t ts, int64_t delay_us,
                float hdop, uint8_t sats, uint16_t pps_age, bool flags) {
    explorer_global_states_t st;
    memset(&st, 0, sizeof st);
    st.use_accelerometer = strcmp(sensors, "geophone") != 0;
    st.channel_6d = strcmp(sensors, "both") == 0;
    st.use_gnss_time = gnss;
    st.sample_rate = sr;
    st.packet_sending_interval = interval;
    st.channel_chunk_length = (uint8_t)(interval * sr / 1000);
    st.device_id = 0x53494D31;
    st.gnss_location.latitude = 22.5625f;
    st.gnss_location.longitude = 88.3671875f;
    st.gnss_location.elevation = 9.25f;
    st.gnss_status.hdop = hdop;
    st.gnss_status.satellites = sats;
    st.gnss_fixed = flags;
    st.gnss_time_valid = flags;
    st.gnss_locked = !flags;
    st.gnss_pps_age_seconds = pps_age;
    uint8_t n = st.channel_chunk_length;
    st.adc_acquisition_channel_buffer = array_int32_make(3 * n);
    st.accel_acquisition_channel_buffer = array_int16_make(3 * n);
    for (int i = 0; i < 3 * n; i++) {
        uint32_t r = next_u32();
        int32_t v = (int32_t)r;
        if (i == 0) v = INT32_MIN;
        if (i == 1) v = INT32_MAX;
        if (i == 2) v = -1;
        st.adc_acquisition_channel_buffer->data[i] = v;
        st.accel_acquisition_channel_buffer->data[i] = (int16_t)(i == 3 ? INT16_MIN : i == 4 ? INT16_MAX : (int16_t)(r >> 16));
    }
    st.uart1_packet_buffer = array_uint8_make(get_data_packet_size(st.use_accelerometer, st.channel_6d, n));
    float temperature = 31.375f;
    g_now_us = ts * 1000 + delay_us;
    if (!send_data_packet(&st, temperature, ts)) {
        fprintf(stderr, "send_data_packet failed\n");
        return;
    }
    printf("case %s %u %u %d %lld %lld\n", sensors, sr, interval, gnss, (long long)ts, (long long)delay_us);
    printf("var %u %u %u %u %u %u %u %d %d %d %u\n", st.device_id, f2u(st.gnss_location.latitude),
           f2u(st.gnss_location.longitude), f2u(st.gnss_location.elevation), f2u(temperature), f2u(hdop), sats,
           st.gnss_locked, st.gnss_fixed, st.gnss_time_valid, pps_age);
    if (!st.use_accelerometer || st.channel_6d)
        for (int c = 0; c < 3; c++) {
            printf("ch %d", c + 1);
            for (int i = 0; i < n; i++) printf(" %d", st.adc_acquisition_channel_buffer->data[i + c * n]);
            printf("\n");
        }
    if (st.use_accelerometer || st.channel_6d)
        for (int c = 0; c < 3; c++) {
            printf("ch %d", c + 4);
            for (int i = 0; i < n; i++) printf(" %d", st.accel_acquisition_channel_buffer->data[i + c * n]);
            printf("\n");
        }
    printf("frame ");
    for (int i = 0; i < g_frame_len; i++) printf("%02x", g_frame[i]);
    printf("\n");
    free(st.adc_acquisition_channel_buffer);
    free(st.accel_acquisition_channel_buffer);
    free(st.uart1_packet_buffer);
}

int main(void) {
    const char* sensors[] = {"both", "geophone", "accelerometer"};
    const uint8_t rates[] = {50, 100, 250};
    /* 500 and 1000 ms are left out: packet.c shifts 2 or 3 into bit 30 of
     * a signed int there, which is undefined behaviour in C. The shipped
     * firmware uses 100 ms (PACKET_SENDING_INTERVAL). */
    const uint16_t intervals[] = {100, 200};
    const int64_t base = 1795800000000LL;
    int k = 0;
    for (int s = 0; s < 3; s++)
        for (int g = 0; g < 2; g++)
            for (int r = 0; r < 3; r++)
                for (int iv = 0; iv < 2; iv++, k++) {
                    /* Walk every variable slot, a delay that is valid and one that is not. */
                    int slot = k % 10;
                    int64_t ts = base + slot * 1000 + (k * 37) % 1000;
                    int64_t delay = (k % 20 == 5) ? -5 : 207123 + k; /* slot 5 gets both kinds */
                    run(sensors[s], rates[r], intervals[iv], g, ts, delay, k % 5 == 0 ? 25.5f : 0.94f, (uint8_t)(k % 41),
                        (uint16_t)(k % 4 == 0 ? 65535 : k), k % 2);
                }
    /* GNSS status edge cases in slot 6. */
    float hd[] = {0.0f, 0.05f, 0.94f, 25.49f, 25.5f, -1.0f};
    for (int i = 0; i < 6; i++)
        run("both", 250, 100, true, base + 6000 + i, 1000, hd[i], (uint8_t)(29 + i), (uint16_t)(i * 13107), i % 2);
    return 0;
}
