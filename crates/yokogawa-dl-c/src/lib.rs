//! C API over the `yokogawa-dl` crate. `include/yokogawa_dl.h` is the contract.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int};
use std::time::Duration;

use yokogawa_dl::{Error, Measure, Scope, Waveform};

type SerialScope = Scope<Box<dyn yokogawa_dl::serialport::SerialPort>>;

pub struct DlScope(SerialScope);
pub struct DlWaveform(Waveform);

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
