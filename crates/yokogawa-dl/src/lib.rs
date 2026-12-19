//! Remote control of Yokogawa DL-series oscilloscopes over RS-232.
//!
//! Tested on a DL1640 (model 701630, firmware F1.12). The scope's
//! `MISC > Remote Cntl` menu must match the port settings: the defaults here
//! are 57600 baud, 8-NO-1, no handshake, LF terminator. A PC-side USB-serial
//! adapter needs a null-modem adapter in front of the scope.
//!
//! ```no_run
//! let mut scope = yokogawa_dl::Scope::open_serial("/dev/ttyUSB0", 57600)?;
//! println!("{}", scope.identify()?);
//! let wave = scope.capture(1)?;
//! println!("{} points, {} V p-p", wave.volts.len(), wave.peak_to_peak());
//! # Ok::<(), yokogawa_dl::Error>(())
//! ```

use std::fmt;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

mod capture;
pub use capture::Capture;
mod devices;
pub use devices::{Device, Devices, Drift, Reported, product};
mod math;
pub use math::{MathOp, Spectrum};
mod screen;
mod settings;
mod setup;
pub use setup::{RejectedGroup, Setup};
mod transfer;
pub use transfer::{Span, Transfer};
mod waveform;
pub use serialport;
pub use settings::{AcquireMode, Coupling, Slope, TriggerMode, TriggerSource};
pub use waveform::{DIVISOR, MATH1, MATH2, Waveform, parse_trace, to_csv_many, trace_name};

/// Everything that can go wrong talking to the scope.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("serial port: {0}")]
    Serial(#[from] serialport::Error),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("no reply within {0:?} (check baud, null-modem and terminator)")]
    Timeout(Duration),
    #[error("unexpected reply to {command:?}: {reply:?}")]
    Parse { command: String, reply: String },
    #[error("scope error {code}: {message}")]
    Scope { code: i32, message: String },
    #[error("the scope sent an empty record (is acquisition running? use capture())")]
    EmptyRecord,
    #[error("invalid argument: {0}")]
    Argument(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// The reply to `*IDN?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub maker: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} (serial {}, firmware {})",
            self.maker, self.model, self.serial, self.firmware
        )
    }
}

/// Automated measurements, by the scope's own mnemonic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    PeakToPeak,
    Rms,
    Average,
    Max,
    Min,
    High,
    Low,
    Frequency,
    Period,
    Rise,
    Fall,
    PositiveWidth,
    NegativeWidth,
    Duty,
    StdDev,
}

impl Measure {
    pub const ALL: [Measure; 15] = [
        Measure::PeakToPeak,
        Measure::Rms,
        Measure::Average,
        Measure::Max,
        Measure::Min,
        Measure::High,
        Measure::Low,
        Measure::Frequency,
        Measure::Period,
        Measure::Rise,
        Measure::Fall,
        Measure::PositiveWidth,
        Measure::NegativeWidth,
        Measure::Duty,
        Measure::StdDev,
    ];

    /// The command mnemonic, as in `:MEASure:CHANnel1:<mnemonic>:VALue?`.
    pub fn mnemonic(self) -> &'static str {
        match self {
            Measure::PeakToPeak => "PTOP",
            Measure::Rms => "RMS",
            Measure::Average => "AVER",
            Measure::Max => "MAX",
            Measure::Min => "MIN",
            Measure::High => "HIGH",
            Measure::Low => "LOW",
            Measure::Frequency => "FREQ",
            Measure::Period => "PER",
            Measure::Rise => "RISE",
            Measure::Fall => "FALL",
            Measure::PositiveWidth => "PWID",
            Measure::NegativeWidth => "NWID",
            Measure::Duty => "DUTY",
            Measure::StdDev => "SDEV",
        }
    }

    /// Parses a mnemonic or a friendly name (`ptop`, `pp`, `rms`, `freq`, ...).
    pub fn parse(name: &str) -> Option<Measure> {
        let n = name.to_ascii_lowercase();
        let found = match n.as_str() {
            "pp" | "p-p" | "peak-to-peak" => Measure::PeakToPeak,
            "mean" | "avg" | "average" => Measure::Average,
            "frequency" => Measure::Frequency,
            "period" => Measure::Period,
            "stddev" | "sdev" => Measure::StdDev,
            _ => {
                return Measure::ALL
                    .into_iter()
                    .find(|m| m.mnemonic().eq_ignore_ascii_case(&n));
            }
        };
        Some(found)
    }
}

/// One scope connection. `T` is the byte stream: a serial port in practice,
/// anything `Read + Write` in tests.
pub struct Scope<T: Read + Write> {
    io: T,
    timeout: Duration,
    baud: u32,
    pending: Vec<u8>,
    /// A reply may still be on its way, so the next line read might not answer
    /// the next question. Cleared by a complete reply or by `resync`.
    unsure: bool,
    /// Numbers the resync questions, so a late answer to an earlier one is not
    /// taken for the current one.
    resyncs: usize,
    /// The scope may still be set to thin records or to read an older one
    /// (see [`Transfer`]).
    altered: bool,
}

impl Scope<Box<dyn serialport::SerialPort>> {
    /// Opens a serial port (8-N-1, no flow control) and prepares the scope.
    pub fn open_serial(path: &str, baud: u32) -> Result<Self> {
        let port = serialport::new(path, baud)
            .data_bits(serialport::DataBits::Eight)
            .parity(serialport::Parity::None)
            .stop_bits(serialport::StopBits::One)
            .flow_control(serialport::FlowControl::None)
            .timeout(Duration::from_millis(50))
            .open()?;
        let mut scope = Scope::new(port)?;
        scope.baud = baud;
        // A program stopped halfway through an overview or an older record
        // leaves the scope sending those for every later read.
        scope.write(transfer::WHOLE_NEWEST)?;
        Ok(scope)
    }
}

impl<T: Read + Write> Scope<T> {
    /// Wraps an open stream, clears the scope's input buffer and switches
    /// replies to bare values (`:COMMunicate:HEADer OFF`, `VERBose OFF`).
    /// Those two settings only change the reply format, never acquisition.
    pub fn new(io: T) -> Result<Self> {
        let mut scope = Scope {
            io,
            timeout: Duration::from_secs(3),
            baud: 57600,
            pending: Vec::new(),
            unsure: false,
            resyncs: 0,
            altered: false,
        };
        scope.io.write_all(b"\n")?;
        scope.drain()?;
        scope.write(":COMMunicate:HEADer OFF;VERBose OFF")?;
        Ok(scope)
    }

    /// How long to wait for a text reply (default 3 s). Waveform transfers
    /// add time for their size on top of this.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Sends one command line. The LF terminator is added here. After an
    /// earlier timeout this first gets back in step with the scope, and fails
    /// with a timeout (sending nothing) if the scope still does not answer.
    pub fn write(&mut self, command: &str) -> Result<()> {
        if command.contains(['\n', '\r']) {
            return Err(Error::Argument("command must not contain CR or LF".into()));
        }
        if self.unsure {
            self.resync()?;
        }
        self.send_line(command)
    }

    fn send_line(&mut self, command: &str) -> Result<()> {
        self.io.write_all(command.as_bytes())?;
        self.io.write_all(b"\n")?;
        self.io.flush()?;
        Ok(())
    }

    /// Sends a query and returns its reply line without the terminator.
    /// The scope does not answer a query it rejects, so after a timeout the
    /// error queue is read once and a queued error replaces the timeout.
    pub fn query(&mut self, command: &str) -> Result<String> {
        let reply = self.query_line(command);
        self.explain_silence(reply)
    }

    fn query_line(&mut self, command: &str) -> Result<String> {
        self.write(command)?;
        self.unsure = true;
        let line = self.read_line(self.timeout)?;
        self.unsure = false;
        Ok(String::from_utf8_lossy(&line).trim().to_string())
    }

    /// Turns a timeout into the scope's own error, if it queued one.
    fn explain_silence<R>(&mut self, reply: Result<R>) -> Result<R> {
        match reply {
            Err(Error::Timeout(waited)) if self.unsure => match self.resync() {
                Ok(Some((code, message))) => Err(Error::Scope { code, message }),
                _ => Err(Error::Timeout(waited)),
            },
            other => other,
        }
    }

    /// Gets back in step after a reply went missing: asks a question whose
    /// answer cannot be mistaken, and throws away everything before it.
    /// Returns the first error the scope had queued.
    ///
    /// A DL1640 drops a pending reply when the next message arrives, and cuts
    /// one it is sending without ending the line, so the answer can follow a
    /// fragment directly.
    fn resync(&mut self) -> Result<Option<(i32, String)>> {
        self.unsure = true;
        self.resyncs += 1;
        let count = 1 + self.resyncs % 8;
        // Headers off first: `setup` may have been interrupted with them on.
        self.send_line(&format!(
            ":COMMunicate:HEADer OFF;HEADer?;:STATus:ERRor?;:COMMunicate:HEADer?{}",
            ";HEADer?".repeat(count - 1)
        ))?;
        let mut next = loop {
            // The wait restarts whenever bytes arrive: a long block may still
            // be coming in.
            match self.pending.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    let line: Vec<u8> = self.pending.drain(..=i).collect();
                    if let Some(error) = resync_answer(&line, count) {
                        break error;
                    }
                }
                None => self.fill(Instant::now() + self.timeout, self.timeout)?,
            }
        };
        self.unsure = false;
        // Empty the queue, so an old error is not blamed on the next setting.
        let mut first = None;
        while let Some(error) = next {
            if !is_interruption(error.0) {
                first.get_or_insert(error);
            }
            next = self.next_error()?;
        }
        Ok(first)
    }

    /// Sends a query whose reply is an IEEE 488.2 definite-length block
    /// (`#<n><length><data>`) and returns the data bytes. The scope has the
    /// timeout to start replying; the data then gets twice its wire time.
    /// A rejected query fails with the scope's error, as in [`Scope::query`].
    pub fn query_block(&mut self, command: &str) -> Result<Vec<u8>> {
        let data = self.read_block(command);
        self.explain_silence(data)
    }

    fn read_block(&mut self, command: &str) -> Result<Vec<u8>> {
        self.write(command)?;
        self.unsure = true;
        let deadline = Instant::now() + self.timeout;
        let head = self.read_exact(2, deadline)?;
        if head[0] != b'#' || !head[1].is_ascii_digit() || head[1] == b'0' {
            return Err(Error::Parse {
                command: command.into(),
                reply: String::from_utf8_lossy(&head).into(),
            });
        }
        let digits = (head[1] - b'0') as usize;
        let len_text = self.read_exact(digits, deadline)?;
        let len: usize = std::str::from_utf8(&len_text)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Parse {
                command: command.into(),
                reply: String::from_utf8_lossy(&len_text).into(),
            })?;
        // 10 bits per byte on the wire.
        let wire = Duration::from_secs_f64(len as f64 * 10.0 / self.baud as f64);
        let data = self.read_exact(len, Instant::now() + self.timeout + wire * 2)?;
        // The block is followed by the terminator.
        self.read_line(Duration::from_millis(500))?;
        self.unsure = false;
        Ok(data)
    }

    /// `*IDN?`
    pub fn identify(&mut self) -> Result<Identity> {
        let reply = self.query("*IDN?")?;
        let parts: Vec<&str> = reply.split(',').map(str::trim).collect();
        match parts.as_slice() {
            [maker, model, serial, firmware] => Ok(Identity {
                maker: maker.to_string(),
                model: model.to_string(),
                serial: serial.to_string(),
                firmware: firmware.to_string(),
            }),
            _ => Err(Error::Parse {
                command: "*IDN?".into(),
                reply,
            }),
        }
    }

    /// Pops the oldest entry from the scope's error queue (`:STATus:ERRor?`).
    /// `None` means the queue is empty.
    pub fn next_error(&mut self) -> Result<Option<(i32, String)>> {
        let reply = self.query_line(":STATus:ERRor?")?;
        parse_error(&reply).ok_or_else(|| {
            // That line answered some other question; this answer is still due.
            self.unsure = true;
            Error::Parse {
                command: ":STATus:ERRor?".into(),
                reply,
            }
        })
    }

    /// Fails with the first queued scope error, after emptying the queue.
    pub fn check(&mut self) -> Result<()> {
        let mut first = None;
        while let Some(err) = self.next_error()? {
            first.get_or_insert(err);
        }
        match first {
            Some((code, message)) => Err(Error::Scope { code, message }),
            None => Ok(()),
        }
    }

    /// Sends a setting command, then fails if the scope rejected it.
    pub fn set(&mut self, command: &str) -> Result<()> {
        self.write(command)?;
        self.check()
    }

    /// Reads a number reply (`4.1666667E+00`). The scope answers `NAN` for a
    /// measurement it cannot make; that comes back as `f64::NAN`.
    pub fn query_f64(&mut self, command: &str) -> Result<f64> {
        let reply = self.query(command)?;
        let value = reply.split_whitespace().last().unwrap_or("");
        if value.eq_ignore_ascii_case("nan") || value.starts_with('*') {
            return Ok(f64::NAN);
        }
        value.parse().map_err(|_| Error::Parse {
            command: command.into(),
            reply,
        })
    }

    /// One automated measurement value for a channel (1-4). The measurement
    /// must be switched on in the scope's measure menu to be valid.
    pub fn measure(&mut self, channel: u8, what: Measure) -> Result<f64> {
        check_channel(channel)?;
        self.query_f64(&format!(
            ":MEASure:CHANnel{channel}:{}:VALue?",
            what.mnemonic()
        ))
    }

    /// Starts acquisition (`:STARt`).
    pub fn start(&mut self) -> Result<()> {
        self.set(":STARt")
    }

    /// Stops acquisition (`:STOP`), freezing the record for a clean transfer.
    pub fn stop(&mut self) -> Result<()> {
        self.set(":STOP")
    }

    /// Whether acquisition is running (bit 0 of `:STATus:CONDition?`).
    pub fn is_running(&mut self) -> Result<bool> {
        Ok(self.query_f64(":STATus:CONDition?")? as u32 & 1 == 1)
    }

    /// Stops the scope if it is running, reads one channel's record, and
    /// restores the run state, even when the read fails.
    pub fn capture(&mut self, channel: u8) -> Result<Waveform> {
        Ok(self.capture_many(&[channel])?.remove(0))
    }

    /// Like [`Scope::capture`] for several channels, all from the same frozen
    /// record so their samples line up in time.
    ///
    /// A settings change clears the record, so stopping right after one can
    /// freeze an empty record. If that happens on a running scope, this
    /// restarts it, waits one record length plus 200 ms, and tries again until
    /// the reply timeout runs out.
    pub fn capture_many(&mut self, channels: &[u8]) -> Result<Vec<Waveform>> {
        self.capture_many_with(channels, &Transfer::default())
    }

    /// [`Scope::capture_many`] with a choice of what to download.
    pub fn capture_many_with(
        &mut self,
        channels: &[u8],
        transfer: &Transfer,
    ) -> Result<Vec<Waveform>> {
        if channels.is_empty() {
            return Err(Error::Argument("no channels given".into()));
        }
        transfer.check()?;
        let was_running = self.is_running()?;
        if was_running {
            self.stop()?;
        }
        let waves = self.read_frozen(channels, transfer, was_running);
        if was_running {
            self.start()?;
        }
        waves
    }

    fn read_frozen(
        &mut self,
        channels: &[u8],
        transfer: &Transfer,
        may_rerun: bool,
    ) -> Result<Vec<Waveform>> {
        let deadline = Instant::now() + self.timeout;
        loop {
            match channels
                .iter()
                .map(|&c| self.waveform_with(c, transfer))
                .collect()
            {
                Err(Error::EmptyRecord)
                    if may_rerun && transfer.back == 0 && Instant::now() < deadline =>
                {
                    let record = Duration::from_secs_f64((self.timebase()? * 10.0).max(0.0));
                    self.start()?;
                    std::thread::sleep(record + Duration::from_millis(200));
                    self.stop()?;
                }
                other => return other,
            }
        }
    }

    /// Reads the record of one channel (1-4, [`MATH1`] or [`MATH2`]) as volts. The scope must be
    /// stopped: a running DL1640 sends an empty record. [`Scope::capture`]
    /// handles that. Changes only the `:WAVeform` transfer settings (trace,
    /// format, byte order, start/end).
    pub fn waveform(&mut self, channel: u8) -> Result<Waveform> {
        self.waveform_with(channel, &Transfer::default())
    }

    fn drain(&mut self) -> Result<()> {
        let mut buf = [0u8; 256];
        let end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < end {
            match self.io.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => break,
                Err(e) => return Err(e.into()),
            }
        }
        self.pending.clear();
        Ok(())
    }

    fn fill(&mut self, deadline: Instant, wait: Duration) -> Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            match self.io.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    self.pending.extend_from_slice(&buf[..n]);
                    return Ok(());
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) => return Err(e.into()),
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(wait));
            }
        }
    }

    fn read_line(&mut self, wait: Duration) -> Result<Vec<u8>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(i) = self.pending.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=i).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            self.fill(deadline, wait)?;
        }
    }

    fn read_exact(&mut self, n: usize, deadline: Instant) -> Result<Vec<u8>> {
        let wait = deadline.saturating_duration_since(Instant::now());
        while self.pending.len() < n {
            self.fill(deadline, wait)?;
        }
        Ok(self.pending.drain(..n).collect())
    }
}

fn check_trace(trace: u8) -> Result<()> {
    if (1..=MATH2).contains(&trace) {
        Ok(())
    } else {
        Err(Error::Argument(format!("trace {trace} is not 1-{MATH2}")))
    }
}

fn check_channel(channel: u8) -> Result<()> {
    if (1..=4).contains(&channel) {
        Ok(())
    } else {
        Err(Error::Argument(format!("channel {channel} is not 1-4")))
    }
}

/// `113,"Undefined header;:BOGUS?"`; the inner `None` is an empty queue.
fn parse_error(reply: &str) -> Option<Option<(i32, String)>> {
    let (code, message) = reply.split_once(',')?;
    let code: i32 = code.trim().parse().ok()?;
    let message = message.trim().trim_matches('"').to_string();
    Some((code != 0).then_some((code, message)))
}

/// The error in `[fragment]0;<code>,"<message>";0;0\n`, the answer to a resync
/// question with `count` trailing zeros.
fn resync_answer(line: &[u8], count: usize) -> Option<Option<(i32, String)>> {
    let line = String::from_utf8_lossy(line);
    let body = line.trim_end().strip_suffix(&";0".repeat(count))?;
    if !body.ends_with('"') {
        return None; // another count, so an older question
    }
    let code_end = body.rfind(",\"")?;
    let code_start = body[..code_end].rfind(';')? + 1;
    parse_error(&body[code_start..])
}

/// Query INTERRUPTED (410) and UNTERMINATED (440): our own resync question
/// cutting off a slow reply, not something the caller did.
fn is_interruption(code: i32) -> bool {
    matches!(code, 410 | 440)
}

#[cfg(test)]
mod tests;
