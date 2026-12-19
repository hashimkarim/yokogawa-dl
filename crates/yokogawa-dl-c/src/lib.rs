//! C API over the `yokogawa-dl` crate. `include/yokogawa_dl.h` is the contract.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int};
use std::time::Duration;

use yokogawa_dl::{Error, MathOp, Measure, Scope, Setup, Span, Transfer, Waveform};

type SerialScope = Scope<Box<dyn yokogawa_dl::serialport::SerialPort>>;

pub struct DlScope(SerialScope);
pub struct DlWaveform(Waveform);

#[repr(C)]
pub struct DlTransfer {
    from: f64,
    to: f64,
    overview: u32,
    decimate: c_int,
    fast: c_int,
    back: u32,
}

const DL_OK: c_int = 0;
const DL_ERR_ARGUMENT: c_int = -1;
const DL_ERR_IO: c_int = -2;
const DL_ERR_TIMEOUT: c_int = -3;
const DL_ERR_PARSE: c_int = -4;
const DL_ERR_SCOPE: c_int = -5;
const DL_ERR_EMPTY: c_int = -6;
const DL_ERR_BUFFER: c_int = -7;

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_error(message: String) {
    let text = CString::new(message.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = text);
}

fn fail(err: Error) -> c_int {
    let code = match &err {
        Error::Serial(_) | Error::Io(_) => DL_ERR_IO,
        Error::Timeout(_) => DL_ERR_TIMEOUT,
        Error::Parse { .. } => DL_ERR_PARSE,
        Error::Scope { .. } => DL_ERR_SCOPE,
        Error::EmptyRecord => DL_ERR_EMPTY,
        Error::Argument(_) => DL_ERR_ARGUMENT,
    };
    set_error(err.to_string());
    code
}

fn argument(message: &str) -> c_int {
    set_error(message.to_string());
    DL_ERR_ARGUMENT
}

unsafe fn text<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

/// Copies `reply` into the caller's buffer, always NUL-terminated.
unsafe fn copy_out(reply: &str, out: *mut c_char, out_len: usize) -> c_int {
    if out.is_null() || out_len == 0 {
        return argument("output buffer is NULL or empty");
    }
    let bytes = reply.as_bytes();
    let n = bytes.len().min(out_len - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), n);
        *out.add(n) = 0;
    }
    if n < bytes.len() {
        set_error(format!(
            "reply is {} bytes, buffer holds {}",
            bytes.len(),
            out_len - 1
        ));
        DL_ERR_BUFFER
    } else {
        DL_OK
    }
}

macro_rules! scope_or_fail {
    ($ptr:expr) => {
        match unsafe { $ptr.as_mut() } {
            Some(s) => &mut s.0,
            None => return argument("scope is NULL"),
        }
    };
}

#[unsafe(no_mangle)]
pub extern "C" fn dl_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_open(port: *const c_char, baud: u32) -> *mut DlScope {
    let Some(port) = (unsafe { text(port) }) else {
        argument("port is NULL or not UTF-8");
        return std::ptr::null_mut();
    };
    match Scope::open_serial(port, baud) {
        Ok(scope) => Box::into_raw(Box::new(DlScope(scope))),
        Err(e) => {
            fail(e);
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_close(scope: *mut DlScope) {
    if !scope.is_null() {
        drop(unsafe { Box::from_raw(scope) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_timeout_ms(scope: *mut DlScope, ms: u32) -> c_int {
    scope_or_fail!(scope).set_timeout(Duration::from_millis(ms.into()));
    DL_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_identify(
    scope: *mut DlScope,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    match scope_or_fail!(scope).query("*IDN?") {
        Ok(reply) => unsafe { copy_out(&reply, out, out_len) },
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_query(
    scope: *mut DlScope,
    command: *const c_char,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    let s = scope_or_fail!(scope);
    let Some(command) = (unsafe { text(command) }) else {
        return argument("command is NULL or not UTF-8");
    };
    match s.query(command) {
        Ok(reply) => unsafe { copy_out(&reply, out, out_len) },
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_write(scope: *mut DlScope, command: *const c_char) -> c_int {
    let s = scope_or_fail!(scope);
    let Some(command) = (unsafe { text(command) }) else {
        return argument("command is NULL or not UTF-8");
    };
    s.set(command).map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_measure(
    scope: *mut DlScope,
    channel: u8,
    what: *const c_char,
    out: *mut f64,
) -> c_int {
    let s = scope_or_fail!(scope);
    let Some(name) = (unsafe { text(what) }) else {
        return argument("measurement is NULL or not UTF-8");
    };
    let Some(m) = Measure::parse(name) else {
        return argument(&format!("unknown measurement {name:?}"));
    };
    if out.is_null() {
        return argument("out is NULL");
    }
    match s.measure(channel, m) {
        Ok(v) => {
            unsafe { *out = v };
            DL_OK
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_start(scope: *mut DlScope) -> c_int {
    scope_or_fail!(scope).start().map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_stop(scope: *mut DlScope) -> c_int {
    scope_or_fail!(scope).stop().map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_is_running(scope: *mut DlScope, running: *mut c_int) -> c_int {
    let s = scope_or_fail!(scope);
    if running.is_null() {
        return argument("running is NULL");
    }
    match s.is_running() {
        Ok(r) => {
            unsafe { *running = r.into() };
            DL_OK
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_capture(
    scope: *mut DlScope,
    channel: u8,
    out: *mut *mut DlWaveform,
) -> c_int {
    let s = scope_or_fail!(scope);
    if out.is_null() {
        return argument("out is NULL");
    }
    match s.capture(channel) {
        Ok(w) => {
            unsafe { *out = Box::into_raw(Box::new(DlWaveform(w))) };
            DL_OK
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_len(wave: *const DlWaveform) -> usize {
    unsafe { wave.as_ref() }.map_or(0, |w| w.0.volts.len())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_volts(wave: *const DlWaveform) -> *const f64 {
    unsafe { wave.as_ref() }.map_or(std::ptr::null(), |w| w.0.volts.as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_raw(wave: *const DlWaveform) -> *const i16 {
    unsafe { wave.as_ref() }.map_or(std::ptr::null(), |w| w.0.raw.as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_dt(wave: *const DlWaveform) -> f64 {
    unsafe { wave.as_ref() }.map_or(f64::NAN, |w| w.0.dt)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_t0(wave: *const DlWaveform) -> f64 {
    unsafe { wave.as_ref() }.map_or(f64::NAN, |w| w.0.t0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_free(wave: *mut DlWaveform) {
    if !wave.is_null() {
        drop(unsafe { Box::from_raw(wave) });
    }
}

// ---- settings ----
//
// Numeric settings come as `dl_set_<name>` / `dl_<name>` pairs. Keyword
// settings (coupling, trigger mode/source/slope, acquire mode) take and return
// the scope's keyword text, e.g. "DC", "AUTO", "1", "RISE", "NORM".

use yokogawa_dl::{AcquireMode, Coupling, Slope, TriggerMode, TriggerSource};

/// Writes `value` through `out` after the scope call succeeds.
unsafe fn put<V>(result: Result<V, Error>, out: *mut V) -> c_int {
    if out.is_null() {
        return argument("out is NULL");
    }
    match result {
        Ok(v) => {
            unsafe { *out = v };
            DL_OK
        }
        Err(e) => fail(e),
    }
}

macro_rules! global_f64 {
    ($get:ident, $set:ident, $rs_get:ident, $rs_set:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $get(scope: *mut DlScope, out: *mut f64) -> c_int {
            let s = scope_or_fail!(scope);
            unsafe { put(s.$rs_get(), out) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set(scope: *mut DlScope, value: f64) -> c_int {
            scope_or_fail!(scope)
                .$rs_set(value)
                .map_or_else(fail, |()| DL_OK)
        }
    };
}

macro_rules! channel_f64 {
    ($get:ident, $set:ident, $rs_get:ident, $rs_set:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $get(scope: *mut DlScope, channel: u8, out: *mut f64) -> c_int {
            let s = scope_or_fail!(scope);
            unsafe { put(s.$rs_get(channel), out) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set(scope: *mut DlScope, channel: u8, value: f64) -> c_int {
            scope_or_fail!(scope)
                .$rs_set(channel, value)
                .map_or_else(fail, |()| DL_OK)
        }
    };
}

global_f64!(dl_timebase, dl_set_timebase, timebase, set_timebase);
global_f64!(
    dl_trigger_level,
    dl_set_trigger_level,
    trigger_level,
    set_trigger_level
);
global_f64!(
    dl_trigger_position,
    dl_set_trigger_position,
    trigger_position,
    set_trigger_position
);
channel_f64!(dl_vdiv, dl_set_vdiv, vdiv, set_vdiv);
channel_f64!(dl_offset, dl_set_offset, offset, set_offset);
channel_f64!(dl_position, dl_set_position, position, set_position);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_sample_rate(scope: *mut DlScope, out: *mut f64) -> c_int {
    let s = scope_or_fail!(scope);
    unsafe { put(s.sample_rate(), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_probe(scope: *mut DlScope, channel: u8, out: *mut u32) -> c_int {
    let s = scope_or_fail!(scope);
    unsafe { put(s.probe(channel), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_probe(scope: *mut DlScope, channel: u8, attenuation: u32) -> c_int {
    scope_or_fail!(scope)
        .set_probe(channel, attenuation)
        .map_or_else(fail, |()| DL_OK)
}

/// 0 Hz means full bandwidth.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_bandwidth(scope: *mut DlScope, channel: u8, out: *mut f64) -> c_int {
    let s = scope_or_fail!(scope);
    unsafe { put(s.bandwidth(channel).map(|b| b.unwrap_or(0.0)), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_bandwidth(scope: *mut DlScope, channel: u8, hertz: f64) -> c_int {
    let bw = (hertz > 0.0).then_some(hertz);
    scope_or_fail!(scope)
        .set_bandwidth(channel, bw)
        .map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_record_length(scope: *mut DlScope, out: *mut u64) -> c_int {
    let s = scope_or_fail!(scope);
    unsafe { put(s.record_length(), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_record_length(scope: *mut DlScope, points: u64) -> c_int {
    scope_or_fail!(scope)
        .set_record_length(points)
        .map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_high_resolution(scope: *mut DlScope, out: *mut c_int) -> c_int {
    let s = scope_or_fail!(scope);
    unsafe { put(s.high_resolution().map(c_int::from), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_high_resolution(scope: *mut DlScope, on: c_int) -> c_int {
    scope_or_fail!(scope)
        .set_high_resolution(on != 0)
        .map_or_else(fail, |()| DL_OK)
}

/// Parses a keyword argument or reports DL_ERR_ARGUMENT.
macro_rules! keyword_arg {
    ($ptr:expr, $parse:expr, $what:literal) => {{
        let Some(text) = (unsafe { text($ptr) }) else {
            return argument(concat!($what, " is NULL or not UTF-8"));
        };
        match $parse(text) {
            Some(k) => k,
            None => return argument(&format!(concat!("unknown ", $what, " {:?}"), text)),
        }
    }};
}

macro_rules! global_keyword {
    ($get:ident, $set:ident, $rs_get:ident, $rs_set:ident, $ty:ty, $what:literal) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $get(
            scope: *mut DlScope,
            out: *mut c_char,
            out_len: usize,
        ) -> c_int {
            match scope_or_fail!(scope).$rs_get() {
                Ok(k) => unsafe { copy_out(&k.keyword(), out, out_len) },
                Err(e) => fail(e),
            }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $set(scope: *mut DlScope, value: *const c_char) -> c_int {
            let s = scope_or_fail!(scope);
            let k: $ty = keyword_arg!(value, <$ty>::parse, $what);
            s.$rs_set(k).map_or_else(fail, |()| DL_OK)
        }
    };
}

global_keyword!(
    dl_trigger_mode,
    dl_set_trigger_mode,
    trigger_mode,
    set_trigger_mode,
    TriggerMode,
    "trigger mode"
);
global_keyword!(
    dl_trigger_source,
    dl_set_trigger_source,
    trigger_source,
    set_trigger_source,
    TriggerSource,
    "trigger source"
);
global_keyword!(
    dl_trigger_slope,
    dl_set_trigger_slope,
    trigger_slope,
    set_trigger_slope,
    Slope,
    "slope"
);
global_keyword!(
    dl_acquire_mode,
    dl_set_acquire_mode,
    acquire_mode,
    set_acquire_mode,
    AcquireMode,
    "acquire mode"
);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_coupling(
    scope: *mut DlScope,
    channel: u8,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    match scope_or_fail!(scope).coupling(channel) {
        Ok(k) => unsafe { copy_out(k.keyword(), out, out_len) },
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_coupling(
    scope: *mut DlScope,
    channel: u8,
    value: *const c_char,
) -> c_int {
    let s = scope_or_fail!(scope);
    let k = keyword_arg!(value, Coupling::parse, "coupling");
    s.set_coupling(channel, k).map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_single(
    scope: *mut DlScope,
    seconds: f64,
    triggered: *mut c_int,
) -> c_int {
    let s = scope_or_fail!(scope);
    if !(seconds.is_finite() && seconds > 0.0) {
        return argument("seconds must be positive");
    }
    unsafe {
        put(
            s.single(Duration::from_secs_f64(seconds)).map(c_int::from),
            triggered,
        )
    }
}

/// Fills `out[0..count]` with one waveform per channel, all from one record.
/// On failure nothing is allocated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_capture_many(
    scope: *mut DlScope,
    channels: *const u8,
    count: usize,
    out: *mut *mut DlWaveform,
) -> c_int {
    unsafe { dl_capture_with(scope, channels, count, std::ptr::null(), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_capture_with(
    scope: *mut DlScope,
    channels: *const u8,
    count: usize,
    transfer: *const DlTransfer,
    out: *mut *mut DlWaveform,
) -> c_int {
    let s = scope_or_fail!(scope);
    if channels.is_null() || out.is_null() || count == 0 {
        return argument("channels/out is NULL or count is 0");
    }
    let chans = unsafe { std::slice::from_raw_parts(channels, count) };
    let transfer = match unsafe { transfer.as_ref() } {
        None => Transfer::default(),
        Some(t) => {
            let window = t.from != 0.0 || t.to != 0.0;
            if window && t.overview != 0 {
                return argument("give overview or from/to, not both");
            }
            Transfer {
                span: Span::pick(
                    window.then_some(t.from),
                    window.then_some(t.to),
                    (t.overview != 0).then_some(t.overview),
                    t.decimate == 0,
                ),
                fast: t.fast != 0,
                back: t.back,
            }
        }
    };
    match s.capture_many_with(chans, &transfer) {
        Ok(waves) => {
            for (i, w) in waves.into_iter().enumerate() {
                unsafe { *out.add(i) = Box::into_raw(Box::new(DlWaveform(w))) };
            }
            DL_OK
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_history(scope: *mut DlScope, older: *mut u32) -> c_int {
    let s = scope_or_fail!(scope);
    unsafe { put(s.history(), older) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_math(
    scope: *mut DlScope,
    math: u8,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    match scope_or_fail!(scope).math(math) {
        Ok(op) => {
            let text = op.map_or("off".into(), |op| op.to_string());
            unsafe { copy_out(&text, out, out_len) }
        }
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_set_math(scope: *mut DlScope, math: u8, op: *const c_char) -> c_int {
    let s = scope_or_fail!(scope);
    let Some(name) = (unsafe { text(op) }) else {
        return argument("op is NULL or not UTF-8");
    };
    let op = if name.eq_ignore_ascii_case("off") {
        None
    } else if let Some(op) = MathOp::parse(name) {
        Some(op)
    } else {
        return argument(&format!("unknown math {name:?}"));
    };
    s.set_math(math, op).map_or_else(fail, |()| DL_OK)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_spectrum(
    scope: *mut DlScope,
    math: u8,
    hz_per_point: *mut f64,
    db: *mut f64,
    capacity: usize,
    count: *mut usize,
) -> c_int {
    let s = scope_or_fail!(scope);
    if hz_per_point.is_null() || db.is_null() || count.is_null() {
        return argument("hz_per_point, db or count is NULL");
    }
    let spectrum = match s.spectrum(math) {
        Ok(spectrum) => spectrum,
        Err(e) => return fail(e),
    };
    let n = spectrum.db.len();
    unsafe {
        *hz_per_point = spectrum.df;
        *count = n;
        std::ptr::copy_nonoverlapping(spectrum.db.as_ptr(), db, n.min(capacity));
    }
    if n > capacity {
        set_error(format!("spectrum has {n} points, buffer holds {capacity}"));
        return DL_ERR_BUFFER;
    }
    DL_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_waveform_channel(wave: *const DlWaveform) -> u8 {
    unsafe { wave.as_ref() }.map_or(0, |w| w.0.channel)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_screenshot(scope: *mut DlScope, path: *const c_char) -> c_int {
    let s = scope_or_fail!(scope);
    let Some(path) = (unsafe { text(path) }) else {
        return argument("path is NULL or not UTF-8");
    };
    match s.screenshot() {
        Ok(png) => std::fs::write(path, png).map_or_else(|e| fail(e.into()), |()| DL_OK),
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_save_setup(
    scope: *mut DlScope,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    let s = scope_or_fail!(scope);
    match s.setup() {
        Ok(setup) => unsafe { copy_out(&setup.to_text(), out, out_len) },
        Err(e) => fail(e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dl_restore_setup(scope: *mut DlScope, setup: *const c_char) -> c_int {
    let s = scope_or_fail!(scope);
    let Some(setup) = (unsafe { text(setup) }) else {
        return argument("setup is NULL or not UTF-8");
    };
    match s.restore_setup(&Setup::parse(setup)) {
        Ok(rejected) if rejected.is_empty() => DL_OK,
        Ok(rejected) => {
            let lines: Vec<String> = rejected
                .iter()
                .map(|r| format!("{} {}: {}", r.code, r.message, r.group))
                .collect();
            set_error(format!("rejected groups:\n{}", lines.join("\n")));
            DL_ERR_SCOPE
        }
        Err(e) => fail(e),
    }
}
