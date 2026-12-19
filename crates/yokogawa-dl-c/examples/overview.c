/* Thins CH1's record to about 1000 points, then downloads the samples around
 * its highest point in full.
 * cc -Iinclude examples/overview.c ../../target/release/libyokogawa_dl.a -lpthread -ldl -lm -o overview */
#include <stdio.h>
#include "yokogawa_dl.h"

static int report(const char *what) {
    fprintf(stderr, "%s: %s\n", what, dl_last_error());
    return 1;
}

int main(int argc, char **argv) {
    dl_scope *scope = dl_open(argc > 1 ? argv[1] : "/dev/ttyUSB0", 57600);
    if (!scope) return report("open");
    const uint8_t channel = 1;
    int running, code = 1;
    dl_waveform *all = NULL, *part = NULL;
    if (dl_is_running(scope, &running)) { report("running"); goto close; }
    /* Both downloads must read the same record. */
    if (dl_stop(scope)) { report("stop"); goto close; }

    dl_transfer overview = { .overview = 1000 };
    if (dl_capture_with(scope, &channel, 1, &overview, &all)) { report("overview"); goto restart; }
    const double *volts = dl_waveform_volts(all);
    size_t top = 0;
    for (size_t i = 1; i < dl_waveform_len(all); i++)
        if (volts[i] > volts[top]) top = i;
    double dt = dl_waveform_dt(all), at = dl_waveform_t0(all) + top * dt;
    printf("overview: %zu points, highest %g V near %g s\n", dl_waveform_len(all), volts[top], at);

    dl_transfer window = { .from = at - 20 * dt, .to = at + 20 * dt };
    if (dl_capture_with(scope, &channel, 1, &window, &part)) { report("window"); goto restart; }
    printf("window: %zu points from %g s, every %g s\n",
           dl_waveform_len(part), dl_waveform_t0(part), dl_waveform_dt(part));
    code = 0;
restart:
    if (running && dl_start(scope)) code = report("start");
close:
    dl_waveform_free(all);
    dl_waveform_free(part);
    dl_close(scope);
    return code;
}
