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

/* The computed traces, wherever a capture takes a channel (see dl_set_math). */
#define DL_MATH1 5
#define DL_MATH2 6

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

/* Like dl_capture for `count` channels, all from one frozen record. Fills
 * out[0..count]; free each with dl_waveform_free(). Nothing is allocated on
 * failure. */
int dl_capture_many(dl_scope *scope, const uint8_t *channels, size_t count, dl_waveform **out);

/* What to download of a record. All zero is the whole record at full
 * resolution. A window and an overview do not combine. */
typedef struct {
    /* Only this window, in seconds from the trigger (negative: before it).
     * Both 0: no window. */
    double from;
    double to;
    /* The whole record thinned by the scope to at most about this many points
     * (1000 or more), keeping the peaks. 0: not thinned. */
    uint32_t overview;
    int decimate; /* thin by keeping every Nth sample; spikes can vanish */
    int fast;     /* one byte per sample: twice the speed, half the steps */
    /* An older record: 1 is the one before the newest, up to dl_history(). */
    uint32_t back;
} dl_transfer;

/* dl_capture_many with a choice of what to download. `transfer` may be NULL
 * for the whole record. */
int dl_capture_with(dl_scope *scope, const uint8_t *channels, size_t count,
                    const dl_transfer *transfer, dl_waveform **out);

/* How many older records the scope holds, for dl_transfer.back. Stop the scope
 * first: a running one holds none. */
int dl_history(dl_scope *scope, uint32_t *older);

/* What MATH1 or MATH2 (math 1 or 2) computes: "1+2", "1-2", "1*2", "1" (the
 * channel itself), "fft1" or "off". MATH1 takes channels 1 and 2, MATH2 takes
 * 3 and 4. Keep channel offsets at 0 for a product: F1.12 counts them twice.
 * dl_save_setup does not include math. */
int dl_math(dl_scope *scope, uint8_t math, char *out, size_t out_len);
int dl_set_math(dl_scope *scope, uint8_t math, const char *op);

/* The spectrum from a math trace set to "fft<channel>": *count levels in dB
 * from 0 Hz up, *hz_per_point apart. Returns DL_ERR_BUFFER if there are more
 * than `capacity` (up to 5010); db then holds the first `capacity`. */
int dl_spectrum(dl_scope *scope, uint8_t math, double *hz_per_point, double *db, size_t capacity,
                size_t *count);

/* One single-trigger acquisition: arms the scope and waits up to `seconds`
 * (100 ms steps). *triggered is 1 if it triggered. Leaves the trigger mode at
 * SINGLE and the scope stopped, ready for dl_capture(). */
int dl_single(dl_scope *scope, double seconds, int *triggered);

/* Writes the screen to `path` as a colour PNG. A running scope is stopped for
 * the capture and restarted; the IMAGE SAVE format is put back. */
int dl_screenshot(dl_scope *scope, const char *path);

/* The current setup (*LRN?) as one command group per line, about 2 KB. */
int dl_save_setup(dl_scope *scope, char *out, size_t out_len);

/* Replays a setup from dl_save_setup. Returns DL_ERR_SCOPE if the scope
 * rejected any group (the rest still apply); dl_last_error() lists them. */
int dl_restore_setup(dl_scope *scope, const char *setup);

/* ---- settings ----
 * Numbers: dl_<name> reads, dl_set_<name> writes. Keywords are the scope's
 * text: coupling "AC"/"DC"/"GND"; trigger mode "AUTO"/"ALEV"/"NORM"/"SING"/
 * "NSIN"; trigger source "1".."4"/"EXT"/"LINE"; slope "RISE"/"FALL"/"BOTH";
 * acquire mode "NORM"/"AVER"/"ENV". Setters accept long names too
 * ("normal", "single", ...). A value the scope rejects returns DL_ERR_SCOPE. */
int dl_timebase(dl_scope *scope, double *seconds_per_div);
int dl_set_timebase(dl_scope *scope, double seconds_per_div);
int dl_sample_rate(dl_scope *scope, double *samples_per_second);

int dl_vdiv(dl_scope *scope, uint8_t channel, double *volts_per_div);
int dl_set_vdiv(dl_scope *scope, uint8_t channel, double volts_per_div);
int dl_offset(dl_scope *scope, uint8_t channel, double *volts);
int dl_set_offset(dl_scope *scope, uint8_t channel, double volts);
int dl_position(dl_scope *scope, uint8_t channel, double *divisions);
int dl_set_position(dl_scope *scope, uint8_t channel, double divisions);
int dl_probe(dl_scope *scope, uint8_t channel, uint32_t *attenuation);
int dl_set_probe(dl_scope *scope, uint8_t channel, uint32_t attenuation);
/* 0 Hz means full bandwidth. */
int dl_bandwidth(dl_scope *scope, uint8_t channel, double *hertz);
int dl_set_bandwidth(dl_scope *scope, uint8_t channel, double hertz);
int dl_coupling(dl_scope *scope, uint8_t channel, char *out, size_t out_len);
int dl_set_coupling(dl_scope *scope, uint8_t channel, const char *coupling);

int dl_trigger_mode(dl_scope *scope, char *out, size_t out_len);
int dl_set_trigger_mode(dl_scope *scope, const char *mode);
int dl_trigger_source(dl_scope *scope, char *out, size_t out_len);
int dl_set_trigger_source(dl_scope *scope, const char *source);
int dl_trigger_slope(dl_scope *scope, char *out, size_t out_len);
int dl_set_trigger_slope(dl_scope *scope, const char *slope);
int dl_trigger_level(dl_scope *scope, double *volts);
int dl_set_trigger_level(dl_scope *scope, double volts);
/* Percent of the record, 0-100. */
int dl_trigger_position(dl_scope *scope, double *percent);
int dl_set_trigger_position(dl_scope *scope, double percent);

int dl_record_length(dl_scope *scope, uint64_t *points);
int dl_set_record_length(dl_scope *scope, uint64_t points);
int dl_acquire_mode(dl_scope *scope, char *out, size_t out_len);
int dl_set_acquire_mode(dl_scope *scope, const char *mode);
int dl_high_resolution(dl_scope *scope, int *on);
int dl_set_high_resolution(dl_scope *scope, int on);

uint8_t dl_waveform_channel(const dl_waveform *wave);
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
