/* Prints the scope's identity, CH1 P-P, and a CH1 capture summary.
 * Build: see the README ("C"). Usage: ./capture [port] */
#include <stdio.h>
#include "yokogawa_dl.h"

int main(int argc, char **argv) {
    const char *port = argc > 1 ? argv[1] : "/dev/ttyUSB0";
    dl_scope *scope = dl_open(port, 57600);
    if (!scope) {
        fprintf(stderr, "open: %s\n", dl_last_error());
        return 1;
    }
    char idn[128];
    double pp;
    dl_waveform *wave = NULL;
    int rc = dl_identify(scope, idn, sizeof idn);
    if (rc == DL_OK) rc = dl_measure(scope, 1, "pp", &pp);
    if (rc == DL_OK) rc = dl_capture(scope, 1, &wave);
    if (rc != DL_OK) {
        fprintf(stderr, "error %d: %s\n", rc, dl_last_error());
        dl_close(scope);
        return 1;
    }
    const double *v = dl_waveform_volts(wave);
    size_t n = dl_waveform_len(wave);
    double lo = v[0], hi = v[0];
    for (size_t i = 1; i < n; i++) {
        if (v[i] < lo) lo = v[i];
        if (v[i] > hi) hi = v[i];
    }
    printf("%s\nCH1 measured p-p %.4f V; captured %zu points, dt %.3e s, t0 %.3e s, p-p %.4f V\n",
           idn, pp, n, dl_waveform_dt(wave), dl_waveform_t0(wave), hi - lo);
    dl_waveform_free(wave);
    dl_close(scope);
    return 0;
}
