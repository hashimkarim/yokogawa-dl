/* Prints the scope's setup, writes each value back unchanged (so the setup
 * stays as found), then captures CH1 and CH2 from one record.
 * Usage: ./settings [port] */
#include <stdio.h>
#include "yokogawa_dl.h"

#define TRY(call)                                                        \
    do {                                                                 \
        int rc_ = (call);                                                \
        if (rc_ != DL_OK) {                                              \
            fprintf(stderr, "%s -> %d: %s\n", #call, rc_, dl_last_error()); \
            dl_close(scope);                                             \
            return 1;                                                    \
        }                                                                \
    } while (0)

int main(int argc, char **argv) {
    dl_scope *scope = dl_open(argc > 1 ? argv[1] : "/dev/ttyUSB0", 57600);
    if (!scope) {
        fprintf(stderr, "open: %s\n", dl_last_error());
        return 1;
    }
    double tdiv, vdiv, level, pos, bw;
    uint32_t probe;
    uint64_t rlen;
    char mode[16], source[16], slope[16], coupling[16], acq[16];

    TRY(dl_timebase(scope, &tdiv));
    TRY(dl_vdiv(scope, 1, &vdiv));
    TRY(dl_probe(scope, 1, &probe));
    TRY(dl_bandwidth(scope, 1, &bw));
    TRY(dl_coupling(scope, 1, coupling, sizeof coupling));
    TRY(dl_trigger_mode(scope, mode, sizeof mode));
    TRY(dl_trigger_source(scope, source, sizeof source));
    TRY(dl_trigger_slope(scope, slope, sizeof slope));
    TRY(dl_trigger_level(scope, &level));
    TRY(dl_trigger_position(scope, &pos));
    TRY(dl_record_length(scope, &rlen));
    TRY(dl_acquire_mode(scope, acq, sizeof acq));
    printf("tdiv %g s, CH1 %g V/div %s probe %u bw %g, trigger %s src %s %s %g V at %g%%, %llu pts %s\n",
           tdiv, vdiv, coupling, probe, bw, mode, source, slope, level, pos,
           (unsigned long long)rlen, acq);

    TRY(dl_set_timebase(scope, tdiv));
    TRY(dl_set_vdiv(scope, 1, vdiv));
    TRY(dl_set_probe(scope, 1, probe));
    TRY(dl_set_bandwidth(scope, 1, bw));
    TRY(dl_set_coupling(scope, 1, coupling));
    TRY(dl_set_trigger_mode(scope, mode));
    TRY(dl_set_trigger_source(scope, source));
    TRY(dl_set_trigger_slope(scope, slope));
    TRY(dl_set_trigger_level(scope, level));
    TRY(dl_set_trigger_position(scope, pos));
    TRY(dl_set_record_length(scope, rlen));
    TRY(dl_set_acquire_mode(scope, acq));
    puts("all settings written back");

    if (dl_set_coupling(scope, 1, "sideways") != DL_ERR_ARGUMENT) {
        fprintf(stderr, "bad keyword was not rejected\n");
        return 1;
    }

    const uint8_t chans[2] = {1, 2};
    dl_waveform *waves[2];
    TRY(dl_capture_many(scope, chans, 2, waves));
    for (int i = 0; i < 2; i++) {
        printf("CH%u: %zu points, dt %g s\n", dl_waveform_channel(waves[i]),
               dl_waveform_len(waves[i]), dl_waveform_dt(waves[i]));
        dl_waveform_free(waves[i]);
    }
    dl_close(scope);
    return 0;
}
