/// Raw WORD counts per `:WAVeform:RANGe` unit: volts = range * raw / DIVISOR + offset.
/// On a DL1640 one ADC step is 128 counts and a division is 24 steps; checked
/// against the scope's own MAX/MIN/RMS readings of the same stopped record.
pub const DIVISOR: f64 = 3072.0;

/// The computed traces, wherever a capture takes a channel. Their settings are
/// [`crate::Scope::set_math`].
pub const MATH1: u8 = 5;
pub const MATH2: u8 = 6;

/// `ch1` to `ch4`, `math1`, `math2`.
pub fn trace_name(trace: u8) -> String {
    match trace {
        MATH1 => "math1".into(),
        MATH2 => "math2".into(),
        _ => format!("ch{trace}"),
    }
}

/// `1` to `4`, `ch1` to `ch4`, `math1` or `math2`.
pub fn parse_trace(text: &str) -> Option<u8> {
    let t = text.trim().to_ascii_lowercase();
    (1..=MATH2).find(|&n| trace_name(n) == t || (n < MATH1 && n.to_string() == t))
}

/// One channel's record, scaled to volts.
#[derive(Debug, Clone, PartialEq)]
pub struct Waveform {
    /// 1-4, [`MATH1`] or [`MATH2`].
    pub channel: u8,
    /// Seconds between samples.
    pub dt: f64,
    /// Time of sample 0 relative to the trigger (negative: before it).
    pub t0: f64,
    pub volts: Vec<f64>,
    /// The raw signed counts as sent, for re-scaling or archiving.
    pub raw: Vec<i16>,
    pub range: f64,
    pub offset: f64,
}

impl Waveform {
    /// Builds a waveform from the scope's raw counts and its transfer settings.
    /// `trigger` is the trigger position in samples from the record start.
    pub fn from_raw(
        channel: u8,
        raw: &[i16],
        range: f64,
        offset: f64,
        sample_rate: f64,
        trigger: f64,
    ) -> Waveform {
        let dt = 1.0 / sample_rate;
        Waveform {
            channel,
            dt,
            t0: -trigger * dt,
            volts: raw
                .iter()
                .map(|&r| range * r as f64 / DIVISOR + offset)
                .collect(),
            raw: raw.to_vec(),
            range,
            offset,
        }
    }

    /// Time of sample `i` relative to the trigger.
    pub fn time(&self, i: usize) -> f64 {
        self.t0 + i as f64 * self.dt
    }

    pub fn max(&self) -> f64 {
        self.volts.iter().copied().fold(f64::NEG_INFINITY, f64::max)
    }

    pub fn min(&self) -> f64 {
        self.volts.iter().copied().fold(f64::INFINITY, f64::min)
    }

    pub fn peak_to_peak(&self) -> f64 {
        self.max() - self.min()
    }

    pub fn rms(&self) -> f64 {
        if self.volts.is_empty() {
            return f64::NAN;
        }
        (self.volts.iter().map(|v| v * v).sum::<f64>() / self.volts.len() as f64).sqrt()
    }

    /// `time,volts` lines with a header, for spreadsheets and plotting tools.
    pub fn to_csv(&self) -> String {
        let mut out = String::with_capacity(self.volts.len() * 24);
        out.push_str("time_s,volts\n");
        for (i, v) in self.volts.iter().enumerate() {
            out.push_str(&format!("{:.6e},{:.6e}\n", self.time(i), v));
        }
        out
    }
}

/// `time_s,ch1_v,ch2_v,...` (a computed trace is `math1`: its unit depends on
/// what it computes) for waveforms from one record (see
/// `Scope::capture_many`). Fails unless all share length, dt and t0.
pub fn to_csv_many(waves: &[Waveform]) -> Option<String> {
    let first = waves.first()?;
    if waves
        .iter()
        .any(|w| w.volts.len() != first.volts.len() || w.dt != first.dt || w.t0 != first.t0)
    {
        return None;
    }
    let mut out = String::from("time_s");
    for w in waves {
        let unit = if w.channel < MATH1 { "_v" } else { "" };
        out.push_str(&format!(",{}{unit}", trace_name(w.channel)));
    }
    out.push('\n');
    for i in 0..first.volts.len() {
        out.push_str(&format!("{:.6e}", first.time(i)));
        for w in waves {
            out.push_str(&format!(",{:.6e}", w.volts[i]));
        }
        out.push('\n');
    }
    Some(out)
}
