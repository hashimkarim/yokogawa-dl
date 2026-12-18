//! Python bindings over the `yokogawa-dl` crate (imported as `dl`: the module function takes its name).

use std::sync::Mutex;
use std::time::Duration;

use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyTimeoutError, PyValueError};
use pyo3::prelude::*;

use dl::{Error, Measure, Waveform as RsWaveform};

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
    fn capture(&self, py: Python<'_>, channel: u8) -> PyResult<Waveform> {
        self.with(py, move |s| s.capture(channel)).map(Waveform)
    }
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
            "<Waveform CH{} {} points dt={:.3e}s p-p={:.4}V>",
            self.0.channel,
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
    m.add("DlError", m.py().get_type::<DlError>())?;
    m.add("ScopeError", m.py().get_type::<ScopeError>())?;
    Ok(())
}
