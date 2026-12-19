//! The computed traces MATH1 and MATH2, and the spectrum they can hold.

use std::fmt;
use std::io::{Read, Write};

use crate::{DIVISOR, Error, MATH1, Result, Scope};

/// What a math trace computes. MATH1 takes channels 1 and 2, MATH2 takes 3
/// and 4. Written and parsed as `1+2`, `1-2`, `1*2`, `1` and `fft1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathOp {
    Add(u8, u8),
    Subtract(u8, u8),
    /// F1.12 counts a channel's offset twice here: it computes
    /// `(a + offset_a) * (b + offset_b)` where `a` and `b` are the channels'
    /// volts. Right only with both offsets at 0.
    Multiply(u8, u8),
    /// The channel itself (smoothed, if MATH smoothing is on).
    Through(u8),
    /// Power spectrum in dB; read it with [`Scope::spectrum`].
    Spectrum(u8),
}

impl fmt::Display for MathOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MathOp::Add(a, b) => write!(f, "{a}+{b}"),
            MathOp::Subtract(a, b) => write!(f, "{a}-{b}"),
            MathOp::Multiply(a, b) => write!(f, "{a}*{b}"),
            MathOp::Through(a) => write!(f, "{a}"),
            MathOp::Spectrum(a) => write!(f, "fft{a}"),
        }
    }
}

impl MathOp {
    /// Parses `1+2`, `1-2`, `1*2`, `1` or `fft1`.
    pub fn parse(text: &str) -> Option<MathOp> {
        let t: String = text.split_whitespace().collect::<String>().to_lowercase();
        let channel = |s: &str| s.parse().ok().filter(|c| (1..=4).contains(c));
        if let Some(a) = t.strip_prefix("fft") {
            return Some(MathOp::Spectrum(channel(a)?));
        }
        for (sign, op) in [
            ('+', MathOp::Add as fn(u8, u8) -> MathOp),
            ('-', MathOp::Subtract),
            ('*', MathOp::Multiply),
        ] {
            if let Some((a, b)) = t.split_once(sign) {
                return Some(op(channel(a)?, channel(b)?));
            }
        }
        Some(MathOp::Through(channel(&t)?))
    }

    fn command(self) -> String {
        match self {
            MathOp::Add(a, b) => format!("PLUS,{a},{b}"),
            MathOp::Subtract(a, b) => format!("MINus,{a},{b}"),
            MathOp::Multiply(a, b) => format!("MULTiple,{a},{b}"),
            MathOp::Through(a) => format!("THRough,{a}"),
            MathOp::Spectrum(a) => format!("PS,{a}"),
        }
    }

    /// The scope's reply, such as `MIN,1,2`.
    fn from_reply(reply: &str) -> Option<MathOp> {
        let mut parts = reply.split(',').map(str::trim);
        let name = parts.next()?;
        let a = parts.next()?.parse().ok()?;
        let b = || parts.next()?.parse().ok();
        Some(match name {
            "PLUS" => MathOp::Add(a, { b }()?),
            "MIN" => MathOp::Subtract(a, { b }()?),
            "MULT" => MathOp::Multiply(a, { b }()?),
            "THR" => MathOp::Through(a),
            "PS" => MathOp::Spectrum(a),
            _ => return None,
        })
    }

    fn sources(self) -> (u8, u8) {
        match self {
            MathOp::Add(a, b) | MathOp::Subtract(a, b) | MathOp::Multiply(a, b) => (a, b),
            MathOp::Through(a) | MathOp::Spectrum(a) => (a, a),
        }
    }
}

/// A power spectrum from 0 Hz up.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrum {
    /// Hertz between points.
    pub df: f64,
    /// Level of each point in dB, as the scope computes it.
    pub db: Vec<f64>,
}

impl Spectrum {
    /// `freq_hz,db` lines with a header.
    pub fn to_csv(&self) -> String {
        let mut out = String::from("freq_hz,db\n");
        for (i, db) in self.db.iter().enumerate() {
            out.push_str(&format!("{:.6e},{db:.4}\n", i as f64 * self.df));
        }
        out
    }
}

fn check_math(math: u8) -> Result<()> {
    if (1..=2).contains(&math) {
        Ok(())
    } else {
        Err(Error::Argument(format!("math {math} is not 1 or 2")))
    }
}

impl<T: Read + Write> Scope<T> {
    /// What MATH1 or MATH2 (`math` 1 or 2) computes; `None` if it is off.
    pub fn math(&mut self, math: u8) -> Result<Option<MathOp>> {
        check_math(math)?;
        if self.query_f64(&format!(":MATH{math}:DISPlay?"))? == 0.0 {
            return Ok(None);
        }
        let command = format!(":MATH{math}:OPERation?");
        let reply = self.query(&command)?;
        match MathOp::from_reply(&reply) {
            Some(op) => Ok(Some(op)),
            None => Err(Error::Parse { command, reply }),
        }
    }

    /// Computes `op` on MATH1 or MATH2 and shows it, or switches the trace
    /// off. Works on a stopped record too. A saved [`crate::Setup`] does not
    /// include math.
    pub fn set_math(&mut self, math: u8, op: Option<MathOp>) -> Result<()> {
        check_math(math)?;
        let Some(op) = op else {
            return self.set(&format!(":MATH{math}:DISPlay OFF"));
        };
        let inputs = if math == 1 { 1..=2 } else { 3..=4 };
        let (a, b) = op.sources();
        if !(inputs.contains(&a) && inputs.contains(&b)) {
            return Err(Error::Argument(format!(
                "MATH{math} cannot compute {op}: it takes channels {} and {}",
                inputs.start(),
                inputs.end()
            )));
        }
        self.set(&format!(
            ":MATH{math}:OPERation {};DISPlay ON",
            op.command()
        ))
    }

    /// Reads the spectrum from MATH1 or MATH2, which must be set to
    /// [`MathOp::Spectrum`]. Stops a running scope for the read and restarts
    /// it. The scope's MATH menu sets the window and the number of points.
    ///
    /// The scope computes it from every Nth sample, so that the whole record
    /// fits the number of points. Nothing filters out what is above half that
    /// lower rate: it shows up folded to a wrong, lower frequency.
    pub fn spectrum(&mut self, math: u8) -> Result<Spectrum> {
        let source = match self.math(math)? {
            Some(MathOp::Spectrum(source)) => source,
            other => {
                let now = other.map_or("off".into(), |op| op.to_string());
                return Err(Error::Argument(format!(
                    "MATH{math} is {now}, not a spectrum (set it to fft<channel>)"
                )));
            }
        };
        let was_running = self.is_running()?;
        if was_running {
            self.stop()?;
        }
        let result = self.read_spectrum(math, source);
        if was_running {
            self.start()?;
        }
        result
    }

    fn read_spectrum(&mut self, math: u8, source: u8) -> Result<Spectrum> {
        let points = self.query_f64(&format!(":MATH{math}:FFT:POINt?"))?;
        self.set(&format!(":WAVeform:TRACe {source}"))?;
        let record = self.record_points()? as f64;
        if record < points {
            // It sends something then, but not a spectrum at any rate we found.
            return Err(Error::Argument(format!(
                "the record has {record} samples, fewer than the {points} points of the FFT: \
                 set 1000 points in the MATH menu or take a longer record"
            )));
        }
        // 1000 points from 2004 samples takes every 2nd, from 10,020 every 10th.
        let stride = (record / points).round();
        let trace = self.read_trace(MATH1 + math - 1, &Default::default())?;
        Ok(Spectrum {
            df: 1.0 / trace.dt / stride / points,
            db: trace
                .raw
                .iter()
                .map(|&r| trace.range * f64::from(r) / DIVISOR + trace.offset)
                .collect(),
        })
    }
}
