//! Typed front-panel settings: vertical, timebase, trigger, acquisition.
//! Command syntax from the DL1600 communication manual (IM 701610-17E).
//! Every setter reads the scope's error queue, so a rejected value fails.

use std::io::{Read, Write};
use std::time::Duration;

use crate::{Error, Result, Scope, check_channel};

macro_rules! keyword_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident => $kw:literal $(| $alias:literal)*),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            /// The keyword the scope sends and accepts.
            pub fn keyword(self) -> &'static str {
                match self { $($name::$variant => $kw),+ }
            }

            /// Parses the scope's reply or a user's name, ignoring case.
            pub fn parse(text: &str) -> Option<$name> {
                let t = text.trim();
                $(if t.eq_ignore_ascii_case($kw) $(|| t.eq_ignore_ascii_case($alias))* {
                    return Some($name::$variant);
                })+
                None
            }
        }
    };
}

keyword_enum!(
    /// Channel input coupling.
    Coupling { Ac => "AC", Dc => "DC", Gnd => "GND" | "ground" }
);

keyword_enum!(
    /// `:TRIGger:MODE`.
    TriggerMode {
        Auto => "AUTO",
        AutoLevel => "ALEV" | "ALEVEL",
        Normal => "NORM" | "NORMAL",
        Single => "SING" | "SINGLE",
        NSingle => "NSIN" | "NSINGLE",
    }
);

keyword_enum!(
    /// Trigger slope of the simple trigger.
    Slope { Rise => "RISE" | "rising", Fall => "FALL" | "falling", Both => "BOTH" }
);

keyword_enum!(
    /// `:ACQuire:MODE`.
    AcquireMode { Normal => "NORM" | "NORMAL", Average => "AVER" | "AVERAGE", Envelope => "ENV" | "ENVELOPE" }
);

/// Source of the simple trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerSource {
    Channel(u8),
    External,
    Line,
}

impl TriggerSource {
    pub fn keyword(self) -> String {
        match self {
            TriggerSource::Channel(c) => c.to_string(),
            TriggerSource::External => "EXT".into(),
            TriggerSource::Line => "LINE".into(),
        }
    }

    /// Parses `1`-`4`, `EXT`/`external`, `LINE`.
    pub fn parse(text: &str) -> Option<TriggerSource> {
        let t = text.trim();
        if let Ok(c) = t.parse::<u8>() {
            return (1..=4).contains(&c).then_some(TriggerSource::Channel(c));
        }
        if t.eq_ignore_ascii_case("EXT") || t.eq_ignore_ascii_case("external") {
            Some(TriggerSource::External)
        } else if t.eq_ignore_ascii_case("LINE") {
            Some(TriggerSource::Line)
        } else {
            None
        }
    }
}

impl<T: Read + Write> Scope<T> {
    /// The last word of a reply, for keyword answers.
    fn query_word(&mut self, command: &str) -> Result<String> {
        let reply = self.query(command)?;
        Ok(reply.split_whitespace().last().unwrap_or("").to_string())
    }

    fn query_keyword<K>(&mut self, command: &str, parse: fn(&str) -> Option<K>) -> Result<K> {
        let word = self.query_word(command)?;
        parse(&word).ok_or_else(|| Error::Parse {
            command: command.into(),
            reply: word,
        })
    }

    // ---- timebase ----

    /// Seconds per division.
    pub fn timebase(&mut self) -> Result<f64> {
        self.query_f64(":TIMebase:TDIV?")
    }

    /// Seconds per division (2 ns to 800 s, in the scope's 1-2-5 steps).
    pub fn set_timebase(&mut self, seconds_per_div: f64) -> Result<()> {
        self.set(&format!(":TIMebase:TDIV {seconds_per_div:E}"))
    }

    /// Current sample rate in samples per second.
    pub fn sample_rate(&mut self) -> Result<f64> {
        self.query_f64(":TIMebase:SRATe?")
    }

    // ---- vertical ----

    /// Volts per division of a channel (includes the probe factor).
    pub fn vdiv(&mut self, channel: u8) -> Result<f64> {
        check_channel(channel)?;
        self.query_f64(&format!(":CHANnel{channel}:VDIV?"))
    }

    pub fn set_vdiv(&mut self, channel: u8, volts_per_div: f64) -> Result<()> {
        check_channel(channel)?;
        self.set(&format!(":CHANnel{channel}:VDIV {volts_per_div:E}"))
    }

    pub fn coupling(&mut self, channel: u8) -> Result<Coupling> {
        check_channel(channel)?;
        self.query_keyword(&format!(":CHANnel{channel}:COUPling?"), Coupling::parse)
    }

    pub fn set_coupling(&mut self, channel: u8, coupling: Coupling) -> Result<()> {
        check_channel(channel)?;
        self.set(&format!(
            ":CHANnel{channel}:COUPling {}",
            coupling.keyword()
        ))
    }

    /// Probe attenuation (1, 10, 100, 1000).
    pub fn probe(&mut self, channel: u8) -> Result<u32> {
        check_channel(channel)?;
        Ok(self.query_f64(&format!(":CHANnel{channel}:PROBe?"))? as u32)
    }

    pub fn set_probe(&mut self, channel: u8, attenuation: u32) -> Result<()> {
        check_channel(channel)?;
        self.set(&format!(":CHANnel{channel}:PROBe {attenuation}"))
    }

    /// Offset voltage of a channel.
    pub fn offset(&mut self, channel: u8) -> Result<f64> {
        check_channel(channel)?;
        self.query_f64(&format!(":CHANnel{channel}:OFFSet?"))
    }

    pub fn set_offset(&mut self, channel: u8, volts: f64) -> Result<()> {
        check_channel(channel)?;
        self.set(&format!(":CHANnel{channel}:OFFSet {volts:E}"))
    }

    /// Vertical position in divisions.
    pub fn position(&mut self, channel: u8) -> Result<f64> {
        check_channel(channel)?;
        self.query_f64(&format!(":CHANnel{channel}:POSition?"))
    }

    pub fn set_position(&mut self, channel: u8, divisions: f64) -> Result<()> {
        check_channel(channel)?;
        self.set(&format!(":CHANnel{channel}:POSition {divisions:.2}"))
    }

    /// Input filter in hertz; `None` is full bandwidth.
    pub fn bandwidth(&mut self, channel: u8) -> Result<Option<f64>> {
        check_channel(channel)?;
        let word = self.query_word(&format!(":CHANnel{channel}:BWIDth?"))?;
        if word.eq_ignore_ascii_case("FULL") {
            return Ok(None);
        }
        word.parse().map(Some).map_err(|_| Error::Parse {
            command: ":CHANnel:BWIDth?".into(),
            reply: word,
        })
    }

    /// `None` for full bandwidth, else one of 20 MHz, 1.28 MHz, 640, 320,
    /// 160, 80, 20 or 10 kHz.
    pub fn set_bandwidth(&mut self, channel: u8, hertz: Option<f64>) -> Result<()> {
        check_channel(channel)?;
        match hertz {
            None => self.set(&format!(":CHANnel{channel}:BWIDth FULL")),
            Some(hz) => self.set(&format!(":CHANnel{channel}:BWIDth {hz:E}")),
        }
    }

    pub fn displayed(&mut self, channel: u8) -> Result<bool> {
        check_channel(channel)?;
        Ok(self.query_f64(&format!(":CHANnel{channel}:DISPlay?"))? != 0.0)
    }

    pub fn set_displayed(&mut self, channel: u8, on: bool) -> Result<()> {
        check_channel(channel)?;
        self.set(&format!(
            ":CHANnel{channel}:DISPlay {}",
            if on { "ON" } else { "OFF" }
        ))
    }

    // ---- trigger ----

    pub fn trigger_mode(&mut self) -> Result<TriggerMode> {
        self.query_keyword(":TRIGger:MODE?", TriggerMode::parse)
    }

    pub fn set_trigger_mode(&mut self, mode: TriggerMode) -> Result<()> {
        self.set(&format!(":TRIGger:MODE {}", mode.keyword()))
    }

    pub fn trigger_source(&mut self) -> Result<TriggerSource> {
        self.query_keyword(":TRIGger:SIMPle:SOURce?", TriggerSource::parse)
    }

    pub fn set_trigger_source(&mut self, source: TriggerSource) -> Result<()> {
        if let TriggerSource::Channel(c) = source {
            check_channel(c)?;
        }
        self.set(&format!(":TRIGger:SIMPle:SOURce {}", source.keyword()))
    }

    /// Trigger level of the current simple-trigger source, in volts.
    pub fn trigger_level(&mut self) -> Result<f64> {
        self.query_f64(":TRIGger:SIMPle:LEVel?")
    }

    pub fn set_trigger_level(&mut self, volts: f64) -> Result<()> {
        self.set(&format!(":TRIGger:SIMPle:LEVel {volts:E}"))
    }

    pub fn trigger_slope(&mut self) -> Result<Slope> {
        self.query_keyword(":TRIGger:SIMPle:SLOPe?", Slope::parse)
    }

    pub fn set_trigger_slope(&mut self, slope: Slope) -> Result<()> {
        self.set(&format!(":TRIGger:SIMPle:SLOPe {}", slope.keyword()))
    }

    /// Trigger position as a percentage of the record (0-100).
    pub fn trigger_position(&mut self) -> Result<f64> {
        self.query_f64(":TRIGger:POSition?")
    }

    pub fn set_trigger_position(&mut self, percent: f64) -> Result<()> {
        self.set(&format!(":TRIGger:POSition {percent:.1}"))
    }

    // ---- acquisition ----

    /// Record length in points.
    pub fn record_length(&mut self) -> Result<u64> {
        Ok(self.query_f64(":ACQuire:RLENgth?")? as u64)
    }

    pub fn set_record_length(&mut self, points: u64) -> Result<()> {
        self.set(&format!(":ACQuire:RLENgth {points}"))
    }

    pub fn acquire_mode(&mut self) -> Result<AcquireMode> {
        self.query_keyword(":ACQuire:MODE?", AcquireMode::parse)
    }

    pub fn set_acquire_mode(&mut self, mode: AcquireMode) -> Result<()> {
        self.set(&format!(":ACQuire:MODE {}", mode.keyword()))
    }

    /// High-resolution mode: finer vertical steps, half the maximum record length.
    pub fn high_resolution(&mut self) -> Result<bool> {
        Ok(self.query_f64(":ACQuire:RESolution?")? != 0.0)
    }

    pub fn set_high_resolution(&mut self, on: bool) -> Result<()> {
        self.set(&format!(
            ":ACQuire:RESolution {}",
            if on { "ON" } else { "OFF" }
        ))
    }

    /// One single-trigger acquisition (`:SSTart?`): arms the scope and waits
    /// up to `wait` (100 ms steps, at most 3600 s) for it to trigger and stop.
    /// Returns `true` if it triggered. Afterwards the trigger mode is SINGLE
    /// and the scope is stopped, ready for [`Scope::waveform`].
    pub fn single(&mut self, wait: Duration) -> Result<bool> {
        let tenths = (wait.as_millis() / 100).clamp(1, 36000);
        let old = self.timeout;
        self.timeout = old + Duration::from_millis(tenths as u64 * 100);
        let reply = self.query_f64(&format!(":SSTart? {tenths}"));
        self.timeout = old;
        Ok(reply? == 0.0)
    }
}
