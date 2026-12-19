//! Python bindings over the `yokogawa-dl` crate (imported as `dl`: the module function takes its name).

use std::sync::Mutex;
use std::time::Duration;

use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyTimeoutError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use dl::{
    AcquireMode, Coupling, Error, MathOp, Measure, Slope, Span, Transfer, TriggerMode,
    TriggerSource, Waveform as RsWaveform,
};

type SerialScope = dl::Scope<Box<dyn dl::serialport::SerialPort>>;

create_exception!(
    yokogawa_dl,
    DlError,
    PyException,
    "A failure talking to the scope."
);
create_exception!(
    yokogawa_dl,
    ScopeError,
    DlError,
    "The scope rejected a command (its error queue)."
);

fn to_py(err: Error) -> PyErr {
    match err {
        Error::Timeout(_) => PyTimeoutError::new_err(err.to_string()),
        Error::Argument(_) => PyValueError::new_err(err.to_string()),
        Error::Scope { .. } => ScopeError::new_err(err.to_string()),
        _ => DlError::new_err(err.to_string()),
    }
}

/// A DL-series scope on a serial port. Use as a context manager to close the
/// port on exit:
///
///     with Scope("/dev/ttyUSB0") as scope:
///         wave = scope.capture(1)
#[pyclass(module = "yokogawa_dl")]
struct Scope {
    inner: Mutex<Option<SerialScope>>,
}

impl Scope {
    fn with<T: Send>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut SerialScope) -> Result<T, Error> + Send,
    ) -> PyResult<T> {
        py.detach(|| {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| DlError::new_err("scope lock poisoned"))?;
            let scope = guard
                .as_mut()
                .ok_or_else(|| DlError::new_err("scope is closed"))?;
            f(scope).map_err(to_py)
        })
    }
}

#[pymethods]
impl Scope {
    /// Opens the port (8-N-1, no flow control). `baud` must match the scope's
    /// MISC > Remote Cntl setting; `timeout` is seconds per text reply.
    #[new]
    #[pyo3(signature = (port = "/dev/ttyUSB0", baud = 57600, timeout = 3.0))]
    fn new(py: Python<'_>, port: &str, baud: u32, timeout: f64) -> PyResult<Self> {
        let port = port.to_string();
        let mut scope = py
            .detach(|| SerialScope::open_serial(&port, baud))
            .map_err(to_py)?;
        scope.set_timeout(Duration::from_secs_f64(timeout));
        Ok(Scope {
            inner: Mutex::new(Some(scope)),
        })
    }

    /// Closes the port. Further calls raise DlError.
    fn close(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.take();
        }
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __exit__(&self, _t: Py<PyAny>, _v: Py<PyAny>, _tb: Py<PyAny>) -> bool {
        self.close();
        false
    }

    /// The *IDN? reply as (maker, model, serial, firmware).
    fn identify(&self, py: Python<'_>) -> PyResult<(String, String, String, String)> {
        let id = self.with(py, |s| s.identify())?;
        Ok((id.maker, id.model, id.serial, id.firmware))
    }

    /// Sends a query, returns the reply line.
    fn query(&self, py: Python<'_>, command: &str) -> PyResult<String> {
        let command = command.to_string();
        self.with(py, move |s| s.query(&command))
    }

    /// Sends a setting command; raises ScopeError if the scope rejects it.
    fn write(&self, py: Python<'_>, command: &str) -> PyResult<()> {
        let command = command.to_string();
        self.with(py, move |s| s.set(&command))
    }

    /// One automated measurement: "pp", "rms", "freq", "max", "min", ...
    /// Returns nan when the scope cannot measure it.
    fn measure(&self, py: Python<'_>, channel: u8, what: &str) -> PyResult<f64> {
        let m = Measure::parse(what)
            .ok_or_else(|| PyValueError::new_err(format!("unknown measurement {what:?}")))?;
        self.with(py, move |s| s.measure(channel, m))
    }

    fn start(&self, py: Python<'_>) -> PyResult<()> {
        self.with(py, |s| s.start())
    }

    fn stop(&self, py: Python<'_>) -> PyResult<()> {
        self.with(py, |s| s.stop())
    }

    #[getter]
    fn running(&self, py: Python<'_>) -> PyResult<bool> {
        self.with(py, |s| s.is_running())
    }

    /// Stops the scope if needed, reads channel 1-4, restores the run state.
    ///
    /// Downloads the whole record unless told otherwise: `start` and `stop`
    /// are seconds from the trigger; `overview` is the whole record thinned to
    /// at most about that many points (1000 or more), keeping the peaks, or
    /// every Nth sample with `decimate`; `fast` halves the time and the
    /// voltage steps; `back` picks an older record, up to history().
    /// `channel` can also be MATH1 or MATH2.
    #[pyo3(signature = (channel, *, start=None, stop=None, overview=None, decimate=false, fast=false, back=0))]
    #[allow(clippy::too_many_arguments)]
    fn capture(
        &self,
        py: Python<'_>,
        channel: u8,
        start: Option<f64>,
        stop: Option<f64>,
        overview: Option<u32>,
        decimate: bool,
        fast: bool,
        back: u32,
    ) -> PyResult<Waveform> {
        let waves = self.capture_many(
            py,
            vec![channel],
            start,
            stop,
            overview,
            decimate,
            fast,
            back,
        )?;
        Ok(waves.into_iter().next().expect("one channel, one waveform"))
    }

    /// Like capture() for several channels, all from one frozen record.
    /// Takes the same options.
    #[pyo3(signature = (channels, *, start=None, stop=None, overview=None, decimate=false, fast=false, back=0))]
    #[allow(clippy::too_many_arguments)]
    fn capture_many(
        &self,
        py: Python<'_>,
        channels: Vec<u8>,
        start: Option<f64>,
        stop: Option<f64>,
        overview: Option<u32>,
        decimate: bool,
        fast: bool,
        back: u32,
    ) -> PyResult<Vec<Waveform>> {
        if overview.is_some() && (start.is_some() || stop.is_some()) {
            return Err(PyValueError::new_err(
                "give overview or start/stop, not both",
            ));
        }
        let transfer = Transfer {
            span: Span::pick(start, stop, overview, !decimate),
            fast,
            back,
        };
        let waves = self.with(py, move |s| s.capture_many_with(&channels, &transfer))?;
        Ok(waves.into_iter().map(Waveform).collect())
    }

    /// How many older records the scope holds, for `back`. Stop the scope
    /// first: a running one holds none.
    fn history(&self, py: Python<'_>) -> PyResult<u32> {
        self.with(py, |s| s.history())
    }

    /// What MATH1 or MATH2 (`math` 1 or 2) computes: "1+2", "1-2", "1*2", "1"
    /// (the channel itself), "fft1", or None if it is off.
    fn math(&self, py: Python<'_>, math: u8) -> PyResult<Option<String>> {
        let op = self.with(py, move |s| s.math(math))?;
        Ok(op.map(|op| op.to_string()))
    }

    /// MATH1 takes channels 1 and 2, MATH2 takes 3 and 4. None switches the
    /// trace off. Keep channel offsets at 0 for a product: F1.12 counts them
    /// twice. save_setup() does not include math.
    #[pyo3(signature = (math, op))]
    fn set_math(&self, py: Python<'_>, math: u8, op: Option<&str>) -> PyResult<()> {
        let op = op
            .map(|text| keyword(MathOp::parse, text, "math"))
            .transpose()?;
        self.with(py, move |s| s.set_math(math, op))
    }

    /// The spectrum from a math trace set to "fft<channel>", as
    /// (hertz between points, levels in dB from 0 Hz up).
    fn spectrum(&self, py: Python<'_>, math: u8) -> PyResult<(f64, Vec<f64>)> {
        let spectrum = self.with(py, move |s| s.spectrum(math))?;
        Ok((spectrum.df, spectrum.db))
    }

    /// One single-trigger acquisition: arms the scope and waits up to
    /// `seconds` for the trigger. Returns True if it triggered. Leaves the
    /// trigger mode at "SING" and the scope stopped, ready for capture().
    fn single(&self, py: Python<'_>, seconds: f64) -> PyResult<bool> {
        if !(seconds.is_finite() && seconds > 0.0) {
            return Err(PyValueError::new_err("seconds must be positive"));
        }
        self.with(py, move |s| s.single(Duration::from_secs_f64(seconds)))
    }

    /// The screen as colour PNG bytes. A running scope is stopped for the
    /// capture and restarted; the IMAGE SAVE format is put back.
    fn screenshot<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let png = self.with(py, |s| s.screenshot())?;
        Ok(PyBytes::new(py, &png))
    }

    /// The current setup (*LRN?) as text, one command group per line.
    fn save_setup(&self, py: Python<'_>) -> PyResult<String> {
        self.with(py, |s| s.setup().map(|setup| setup.to_text()))
    }

    /// Replays a setup from save_setup. Returns the groups the scope rejected
    /// as (code, message, group) tuples; the rest still apply.
    fn restore_setup(&self, py: Python<'_>, setup: &str) -> PyResult<Vec<(i32, String, String)>> {
        let setup = dl::Setup::parse(setup);
        let rejected = self.with(py, move |s| s.restore_setup(&setup))?;
        Ok(rejected
            .into_iter()
            .map(|r| (r.code, r.message, r.group))
            .collect())
    }

    // ---- global settings, as properties ----
    // Keyword settings read back as the scope's keyword ("AUTO", "RISE", ...)
    // and accept long names too ("normal", "single", "falling").

    /// Seconds per division.
    #[getter]
    fn timebase(&self, py: Python<'_>) -> PyResult<f64> {
        self.with(py, |s| s.timebase())
    }
    #[setter]
    fn set_timebase(&self, py: Python<'_>, value: f64) -> PyResult<()> {
        self.with(py, move |s| s.set_timebase(value))
    }

    /// Samples per second (read-only; follows the timebase).
    #[getter]
    fn sample_rate(&self, py: Python<'_>) -> PyResult<f64> {
        self.with(py, |s| s.sample_rate())
    }

    /// "AUTO", "ALEV", "NORM", "SING" or "NSIN".
    #[getter]
    fn trigger_mode(&self, py: Python<'_>) -> PyResult<String> {
        self.with(py, |s| s.trigger_mode())
            .map(|k| k.keyword().into())
    }
    #[setter]
    fn set_trigger_mode(&self, py: Python<'_>, value: &str) -> PyResult<()> {
        let k = keyword(TriggerMode::parse, value, "trigger mode")?;
        self.with(py, move |s| s.set_trigger_mode(k))
    }

    /// "1"-"4", "EXT" or "LINE". Accepts an int channel too.
    #[getter]
    fn trigger_source(&self, py: Python<'_>) -> PyResult<String> {
        self.with(py, |s| s.trigger_source()).map(|k| k.keyword())
    }
    #[setter]
    fn set_trigger_source(&self, py: Python<'_>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let text = value.str()?.to_string();
        let k = keyword(TriggerSource::parse, &text, "trigger source")?;
        self.with(py, move |s| s.set_trigger_source(k))
    }

    /// Trigger level in volts.
    #[getter]
    fn trigger_level(&self, py: Python<'_>) -> PyResult<f64> {
        self.with(py, |s| s.trigger_level())
    }
    #[setter]
    fn set_trigger_level(&self, py: Python<'_>, value: f64) -> PyResult<()> {
        self.with(py, move |s| s.set_trigger_level(value))
    }

    /// "RISE", "FALL" or "BOTH".
    #[getter]
    fn trigger_slope(&self, py: Python<'_>) -> PyResult<String> {
        self.with(py, |s| s.trigger_slope())
            .map(|k| k.keyword().into())
    }
    #[setter]
    fn set_trigger_slope(&self, py: Python<'_>, value: &str) -> PyResult<()> {
        let k = keyword(Slope::parse, value, "slope")?;
        self.with(py, move |s| s.set_trigger_slope(k))
    }

    /// Trigger position, percent of the record (0-100).
    #[getter]
    fn trigger_position(&self, py: Python<'_>) -> PyResult<f64> {
        self.with(py, |s| s.trigger_position())
    }
    #[setter]
    fn set_trigger_position(&self, py: Python<'_>, value: f64) -> PyResult<()> {
        self.with(py, move |s| s.set_trigger_position(value))
    }

    /// Record length in points.
    #[getter]
    fn record_length(&self, py: Python<'_>) -> PyResult<u64> {
        self.with(py, |s| s.record_length())
    }
    #[setter]
    fn set_record_length(&self, py: Python<'_>, value: u64) -> PyResult<()> {
        self.with(py, move |s| s.set_record_length(value))
    }

    /// "NORM", "AVER" or "ENV".
    #[getter]
    fn acquire_mode(&self, py: Python<'_>) -> PyResult<String> {
        self.with(py, |s| s.acquire_mode())
            .map(|k| k.keyword().into())
    }
    #[setter]
    fn set_acquire_mode(&self, py: Python<'_>, value: &str) -> PyResult<()> {
        let k = keyword(AcquireMode::parse, value, "acquire mode")?;
        self.with(py, move |s| s.set_acquire_mode(k))
    }

    /// High-resolution mode (finer vertical steps, half the record length).
    #[getter]
    fn high_resolution(&self, py: Python<'_>) -> PyResult<bool> {
        self.with(py, |s| s.high_resolution())
    }
    #[setter]
    fn set_high_resolution(&self, py: Python<'_>, value: bool) -> PyResult<()> {
        self.with(py, move |s| s.set_high_resolution(value))
    }

    // ---- per-channel settings, as get/set method pairs ----

    /// Volts per division (includes the probe factor).
    fn vdiv(&self, py: Python<'_>, channel: u8) -> PyResult<f64> {
        self.with(py, move |s| s.vdiv(channel))
    }
    fn set_vdiv(&self, py: Python<'_>, channel: u8, volts_per_div: f64) -> PyResult<()> {
        self.with(py, move |s| s.set_vdiv(channel, volts_per_div))
    }

    /// "AC", "DC" or "GND".
    fn coupling(&self, py: Python<'_>, channel: u8) -> PyResult<String> {
        self.with(py, move |s| s.coupling(channel))
            .map(|k| k.keyword().into())
    }
    fn set_coupling(&self, py: Python<'_>, channel: u8, coupling: &str) -> PyResult<()> {
        let k = keyword(Coupling::parse, coupling, "coupling")?;
        self.with(py, move |s| s.set_coupling(channel, k))
    }

    /// Probe attenuation: 1, 10, 100 or 1000.
    fn probe(&self, py: Python<'_>, channel: u8) -> PyResult<u32> {
        self.with(py, move |s| s.probe(channel))
    }
    fn set_probe(&self, py: Python<'_>, channel: u8, attenuation: u32) -> PyResult<()> {
        self.with(py, move |s| s.set_probe(channel, attenuation))
    }

    /// Offset voltage.
    fn offset(&self, py: Python<'_>, channel: u8) -> PyResult<f64> {
        self.with(py, move |s| s.offset(channel))
    }
    fn set_offset(&self, py: Python<'_>, channel: u8, volts: f64) -> PyResult<()> {
        self.with(py, move |s| s.set_offset(channel, volts))
    }

    /// Vertical position in divisions.
    fn position(&self, py: Python<'_>, channel: u8) -> PyResult<f64> {
        self.with(py, move |s| s.position(channel))
    }
    fn set_position(&self, py: Python<'_>, channel: u8, divisions: f64) -> PyResult<()> {
        self.with(py, move |s| s.set_position(channel, divisions))
    }

    /// Input filter in hertz, or None for full bandwidth.
    fn bandwidth(&self, py: Python<'_>, channel: u8) -> PyResult<Option<f64>> {
        self.with(py, move |s| s.bandwidth(channel))
    }
    #[pyo3(signature = (channel, hertz))]
    fn set_bandwidth(&self, py: Python<'_>, channel: u8, hertz: Option<f64>) -> PyResult<()> {
        self.with(py, move |s| s.set_bandwidth(channel, hertz))
    }

    /// Whether the channel is displayed.
    fn displayed(&self, py: Python<'_>, channel: u8) -> PyResult<bool> {
        self.with(py, move |s| s.displayed(channel))
    }
    fn set_displayed(&self, py: Python<'_>, channel: u8, on: bool) -> PyResult<()> {
        self.with(py, move |s| s.set_displayed(channel, on))
    }
}

fn keyword<K>(parse: fn(&str) -> Option<K>, text: &str, what: &str) -> PyResult<K> {
    parse(text).ok_or_else(|| PyValueError::new_err(format!("unknown {what} {text:?}")))
}

/// "time_s,ch1_v,..." CSV for waveforms from one record (capture_many).
#[pyfunction]
fn to_csv_many(waves: Vec<PyRef<'_, Waveform>>) -> PyResult<String> {
    let rs: Vec<RsWaveform> = waves.iter().map(|w| w.0.clone()).collect();
    dl::to_csv_many(&rs)
        .ok_or_else(|| PyValueError::new_err("waveforms do not share one time axis"))
}

/// One channel's record in volts.
#[pyclass(module = "yokogawa_dl", frozen)]
struct Waveform(RsWaveform);

#[pymethods]
impl Waveform {
    #[getter]
    fn channel(&self) -> u8 {
        self.0.channel
    }
    /// Samples in volts.
    #[getter]
    fn volts(&self) -> Vec<f64> {
        self.0.volts.clone()
    }
    /// Raw signed counts as sent by the scope.
    #[getter]
    fn raw(&self) -> Vec<i16> {
        self.0.raw.clone()
    }
    /// Seconds between samples.
    #[getter]
    fn dt(&self) -> f64 {
        self.0.dt
    }
    /// Time of sample 0 relative to the trigger, in seconds.
    #[getter]
    fn t0(&self) -> f64 {
        self.0.t0
    }
    /// Sample times relative to the trigger, in seconds.
    fn times(&self) -> Vec<f64> {
        (0..self.0.volts.len()).map(|i| self.0.time(i)).collect()
    }
    fn peak_to_peak(&self) -> f64 {
        self.0.peak_to_peak()
    }
    fn rms(&self) -> f64 {
        self.0.rms()
    }
    /// "time_s,volts" CSV text.
    fn to_csv(&self) -> String {
        self.0.to_csv()
    }
    fn __len__(&self) -> usize {
        self.0.volts.len()
    }
    fn __repr__(&self) -> String {
        format!(
            "<Waveform {} {} points dt={:.3e}s p-p={:.4}V>",
            dl::trace_name(self.0.channel).to_uppercase(),
            self.0.volts.len(),
            self.0.dt,
            self.0.peak_to_peak()
        )
    }
}

#[pymodule]
fn yokogawa_dl(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Scope>()?;
    m.add_class::<Waveform>()?;
    m.add_function(wrap_pyfunction!(to_csv_many, m)?)?;
    m.add("MATH1", dl::MATH1)?;
    m.add("MATH2", dl::MATH2)?;
    m.add("DlError", m.py().get_type::<DlError>())?;
    m.add("ScopeError", m.py().get_type::<ScopeError>())?;
    Ok(())
}
