//! What part of a record to download, and in which format.

use std::io::{Read, Write};

use crate::{Error, Result, Scope, Waveform, check_channel};

/// Which samples to download.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Span {
    /// The whole record.
    #[default]
    Full,
    /// The samples from `from` to `to`, in seconds from the trigger (negative:
    /// before it). Cut to the record where it reaches past an end.
    Time { from: f64, to: f64 },
    /// The whole record, thinned by the scope to at most about `points` (at
    /// least 1000). The scope rounds down to its own sizes: about 1000,
    /// 10,000, 100,000... A shorter record comes whole.
    Overview {
        points: u32,
        /// `true` keeps each stretch's lowest and highest sample, so spikes
        /// survive but the points are not evenly spaced in time. `false`
        /// keeps every Nth sample.
        peaks: bool,
    },
}

impl Span {
    /// The span for optional choices, as command lines and tools take them.
    /// An overview wins over a window; a window with one end open reaches to
    /// that end of the record.
    pub fn pick(from: Option<f64>, to: Option<f64>, overview: Option<u32>, peaks: bool) -> Span {
        match (from, to, overview) {
            (_, _, Some(points)) => Span::Overview { points, peaks },
            (None, None, None) => Span::Full,
            (from, to, None) => Span::Time {
                from: from.unwrap_or(f64::MIN),
                to: to.unwrap_or(f64::MAX),
            },
        }
    }
}

/// How to download a record. The default is all of it at full resolution.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transfer {
    pub span: Span,
    /// One byte per sample instead of two: half the time and half the vertical
    /// resolution. The scope rounds down, so a value can be one ADC step low.
    pub fast: bool,
}

impl Transfer {
    /// The whole record thinned to about `points`, keeping the peaks.
    pub fn overview(points: u32) -> Transfer {
        Transfer {
            span: Span::Overview {
                points,
                peaks: true,
            },
            fast: false,
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        match self.span {
            Span::Time { from, to } if !(from.is_finite() && to.is_finite() && from <= to) => Err(
                Error::Argument(format!("time window {from} to {to} s is not a range")),
            ),
            Span::Overview { points, .. } if points < 1000 => Err(Error::Argument(format!(
                "an overview has at least 1000 points, not {points}"
            ))),
            _ => Ok(()),
        }
    }
}

/// First and last sample of a time window. `trigger` is the trigger's sample.
fn window(
    from: f64,
    to: f64,
    len: usize,
    sample_rate: f64,
    trigger: f64,
) -> Result<(usize, usize)> {
    // Rounded to a thousandth of a sample, so 1e-6 s lands on its sample.
    let sample = |t: f64| ((t * sample_rate + trigger) * 1e3).round() / 1e3;
    let first = sample(from).ceil().max(0.0);
    let last = sample(to).floor().min(len as f64 - 1.0);
    if first > last {
        return Err(Error::Argument(format!(
            "no samples from {from:e} to {to:e} s; the record covers {:e} to {:e} s",
            -trigger / sample_rate,
            (len as f64 - 1.0 - trigger) / sample_rate
        )));
    }
    Ok((first as usize, last as usize))
}

impl<T: Read + Write> Scope<T> {
    /// [`Scope::waveform`] with a choice of what to download.
    pub fn waveform_with(&mut self, channel: u8, transfer: &Transfer) -> Result<Waveform> {
        check_channel(channel)?;
        transfer.check()?;
        if self.thinned {
            self.stop_thinning()?;
        }
        let format = if transfer.fast { "BYTE" } else { "WORD" };
        self.set(&format!(
            ":WAVeform:TRACe {channel};FORMat {format};BYTeorder LSBFirst"
        ))?;
        let full = self.record_points()?;
        let Span::Overview { points, peaks } = transfer.span else {
            return self.read_samples(channel, transfer, full, full);
        };
        let method = if peaks { "PP" } else { "DECimation" };
        self.thinned = true;
        let wave = self
            .set(&format!(":WAVeform:COMPression {method};DLENgth {points}"))
            .and_then(|()| self.record_points())
            .and_then(|sent| self.read_samples(channel, transfer, full, sent));
        let restored = self.stop_thinning();
        let wave = wave?;
        restored?;
        Ok(wave)
    }

    fn stop_thinning(&mut self) -> Result<()> {
        self.set(":WAVeform:DLENgth AUTO")?;
        self.thinned = false;
        Ok(())
    }

    /// Points the scope would send for the selected trace.
    fn record_points(&mut self) -> Result<usize> {
        let len = self.query_f64(":WAVeform:LENGth?")? as usize;
        if len == 0 {
            return Err(Error::Parse {
                command: ":WAVeform:LENGth?".into(),
                reply: "0".into(),
            });
        }
        Ok(len)
    }

    /// Reads the selected trace: `sent` points standing for a record of `full`.
    fn read_samples(
        &mut self,
        channel: u8,
        transfer: &Transfer,
        full: usize,
        sent: usize,
    ) -> Result<Waveform> {
        let (first, last) = match transfer.span {
            Span::Time { from, to } => {
                let sample_rate = self.query_f64(":WAVeform:SRATe?")?;
                let trigger = self.query_f64(":WAVeform:TRIGger?")?;
                window(from, to, full, sample_rate, trigger)?
            }
            _ => (0, sent - 1),
        };
        self.set(&format!(":WAVeform:STARt {first};END {last}"))?;
        let range = self.query_f64(":WAVeform:RANGe?")?;
        let offset = self.query_f64(":WAVeform:OFFSet?")?;
        let sample_rate = self.query_f64(":WAVeform:SRATe?")?;
        let trigger = self.query_f64(":WAVeform:TRIGger?")?;
        let data = self.query_block(":WAVeform:SEND?")?;
        if data.is_empty() {
            return Err(Error::EmptyRecord);
        }
        let raw: Vec<i16> = if transfer.fast {
            // A BYTE sample is the upper byte of the WORD one.
            data.iter().map(|&b| i16::from(b as i8) * 256).collect()
        } else {
            data.chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect()
        };
        // Thinned or not, the scope reports the record's own rate and trigger.
        let stride = full as f64 / sent as f64;
        Ok(Waveform::from_raw(
            channel,
            &raw,
            range,
            offset,
            sample_rate / stride,
            trigger / stride - first as f64,
        ))
    }

    /// Roughly how long a capture of `channels` channels will take on the wire,
    /// from the record the scope has now.
    pub fn transfer_seconds(&mut self, channels: usize, transfer: &Transfer) -> Result<f64> {
        transfer.check()?;
        if self.thinned {
            self.stop_thinning()?;
        }
        let full = self.record_points()?;
        let points = match transfer.span {
            Span::Full => full,
            Span::Time { from, to } => {
                let sample_rate = self.query_f64(":WAVeform:SRATe?")?;
                let trigger = self.query_f64(":WAVeform:TRIGger?")?;
                let (first, last) = window(from, to, full, sample_rate, trigger)?;
                last - first + 1
            }
            Span::Overview { points, .. } => full.min(points as usize),
        };
        let bytes = points * channels * if transfer.fast { 1 } else { 2 };
        // 10 bits a byte on the wire.
        Ok(bytes as f64 * 10.0 / self.baud as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::window;

    /// 100 samples at 1 MS/s with the trigger on sample 50.
    #[test]
    fn a_window_takes_the_samples_inside_it() {
        let w = |from, to| window(from, to, 100, 1e6, 50.0);
        assert_eq!(w(0.0, 0.0).unwrap(), (50, 50));
        assert_eq!(w(-3e-6, 7e-6).unwrap(), (47, 57));
        assert_eq!(w(0.5e-6, 2.5e-6).unwrap(), (51, 52));
        assert_eq!(w(-1.0, 1.0).unwrap(), (0, 99), "cut to the record");
        assert_eq!(w(f64::MIN, 0.0).unwrap(), (0, 50), "open start");
        assert_eq!(w(0.0, f64::MAX).unwrap(), (50, 99), "open end");
        assert!(w(1.0, 2.0).is_err(), "past the end");
        assert!(w(-2.0, -1.0).is_err(), "before the start");
        assert!(w(0.2e-6, 0.8e-6).is_err(), "between two samples");
    }
}
