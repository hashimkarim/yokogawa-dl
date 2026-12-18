/* C API for the yokogawa-dl Rust library: remote control of Yokogawa
 * DL-series oscilloscopes over RS-232.
 *
 * Every function that can fail returns 0 on success and a negative code on
 * failure; dl_last_error() then describes the failure for the calling thread.
 * Strings passed in are NUL-terminated UTF-8. Text replies are copied into a
 * caller buffer and always NUL-terminated; a reply that does not fit returns
 * DL_ERR_BUFFER and the buffer holds the truncated text.
 *
 * Link with -lyokogawa_dl (shared) or libyokogawa_dl.a plus -lpthread -ldl -lm.
 */
#ifndef YOKOGAWA_DL_H
#define YOKOGAWA_DL_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define DL_OK 0
#define DL_ERR_ARGUMENT -1 /* NULL pointer, bad channel, bad UTF-8 */
#define DL_ERR_IO -2       /* serial port or i/o failure */
#define DL_ERR_TIMEOUT -3  /* no reply: check baud, null-modem, terminator */
#define DL_ERR_PARSE -4    /* reply not understood */
#define DL_ERR_SCOPE -5    /* the scope queued an error (see dl_last_error) */
#define DL_ERR_EMPTY -6    /* empty record: acquisition was running */
#define DL_ERR_BUFFER -7   /* reply longer than the caller's buffer */

typedef struct dl_scope dl_scope;
typedef struct dl_waveform dl_waveform;

/* Description of the last failure on this thread, or "" if none. Valid until
 * the next call on this thread. */
const char *dl_last_error(void);

/* Opens a serial port (8-N-1, no flow control) and prepares the scope.
 * Returns NULL on failure. Close with dl_close(). */
dl_scope *dl_open(const char *port, uint32_t baud);
void dl_close(dl_scope *scope);

/* Reply timeout in milliseconds for text queries (default 3000). */
int dl_set_timeout_ms(dl_scope *scope, uint32_t ms);

/* "*IDN?" reply, e.g. "YOKOGAWA,701630,0,F1.12". */
int dl_identify(dl_scope *scope, char *out, size_t out_len);

/* Sends a query and copies its reply line. */
int dl_query(dl_scope *scope, const char *command, char *out, size_t out_len);

/* Sends a setting command and fails with DL_ERR_SCOPE if the scope rejected it. */
int dl_write(dl_scope *scope, const char *command);

/* One automated measurement. `what` is a mnemonic or name: "pp", "rms",
 * "freq", "max", "min", ... NaN means the scope could not measure it. */
int dl_measure(dl_scope *scope, uint8_t channel, const char *what, double *out);

int dl_start(dl_scope *scope);
int dl_stop(dl_scope *scope);
/* *running is set to 1 if acquisition runs, else 0. */
int dl_is_running(dl_scope *scope, int *running);

/* Stops the scope if needed, reads channel 1-4, restores the run state.
 * Free the result with dl_waveform_free(). */
int dl_capture(dl_scope *scope, uint8_t channel, dl_waveform **out);

size_t dl_waveform_len(const dl_waveform *wave);
/* dl_waveform_len() samples in volts; owned by the waveform. */
const double *dl_waveform_volts(const dl_waveform *wave);
/* Raw signed counts as sent by the scope; owned by the waveform. */
const int16_t *dl_waveform_raw(const dl_waveform *wave);
/* Seconds between samples, and time of sample 0 relative to the trigger. */
double dl_waveform_dt(const dl_waveform *wave);
double dl_waveform_t0(const dl_waveform *wave);
void dl_waveform_free(dl_waveform *wave);

#ifdef __cplusplus
}
#endif

#endif
