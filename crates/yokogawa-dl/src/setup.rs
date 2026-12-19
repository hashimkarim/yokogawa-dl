//! Save and restore the front-panel setup with `*LRN?`.
//!
//! `*LRN?` returns the ACQuire, CHANnel, TIMebase and TRIGger settings as one
//! command string, but only replayable with headers on, and the DL1640
//! (F1.12) abbreviates the simple trigger source as `:TRIG:SOUR`, which it
//! then rejects. [`Setup`] keeps the string as absolute command groups with
//! that fixed, and restore sends one group at a time so a failure names it.
//! The acquisition counts can only be set while stopped.

use std::io::{Read, Write};
use std::time::Duration;

use crate::{Error, Result, Scope};

/// A saved setup: absolute command groups such as
/// `:ACQ:RLEN 10000;MODE NORM;...`, replayable in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub groups: Vec<String>,
}

/// A group the scope refused during [`Scope::restore_setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedGroup {
    pub group: String,
    pub code: i32,
    pub message: String,
}

impl Setup {
    /// Parses a `*LRN?` reply (headers on) or a saved setup text.
    pub fn parse(text: &str) -> Setup {
        let mut groups = Vec::new();
        let mut current = String::new();
        let mut quoted = false;
        let chars: Vec<char> = text.trim().chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            if c == '"' {
                quoted = !quoted;
            }
            // A new absolute group starts at ";:" outside quotes.
            if !quoted && c == ';' && chars.get(i + 1) == Some(&':') {
                groups.push(std::mem::take(&mut current));
                continue;
            }
            if c == '\n' || c == '\r' {
                // Saved setups put one group per line.
                if !quoted && !current.is_empty() {
                    groups.push(std::mem::take(&mut current));
                }
                continue;
            }
            current.push(c);
        }
        if !current.is_empty() {
            groups.push(current);
        }
        Setup {
            groups: groups.into_iter().map(|g| fix_group(&g)).collect(),
        }
    }

    /// The probe attenuation this setup gives a channel (1-4).
    pub fn probe(&self, channel: u8) -> Option<u32> {
        self.channel_setting(channel, "PROB")?
            .parse::<f64>()
            .ok()
            .map(|v| v as u32)
    }

    /// Whether a channel is displayed.
    pub fn displayed(&self, channel: u8) -> Option<bool> {
        Some(self.channel_setting(channel, "DISP")? == "1")
    }

    /// A setting from a channel's group, e.g. `PROB` from
    /// `:CHAN2:PROB 10;DISP 1`. `*LRN?` writes channel 1 as `:CHAN:`.
    fn channel_setting(&self, channel: u8, key: &str) -> Option<&str> {
        self.groups.iter().find_map(|g| {
            let rest = g.strip_prefix(":CHAN")?;
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let n = if digits.is_empty() {
                1
            } else {
                digits.parse().ok()?
            };
            if n != channel {
                return None;
            }
            let body = rest[digits.len()..].strip_prefix(':')?;
            split_unquoted(body, ';').into_iter().find_map(|part| {
                let (k, value) = part.trim().split_once(' ')?;
                k.eq_ignore_ascii_case(key).then_some(value.trim())
            })
        })
    }

    /// One group per line, for saving to a file.
    pub fn to_text(&self) -> String {
        let mut out = self.groups.join("\n");
        out.push('\n');
        out
    }
}

/// `:TRIG:SOUR <src>;...` is the simple trigger source, which must be
/// spelled `:TRIG:SIMP:SOUR`. `:TRIG:SOUR:CHAN...` (enhanced) is left alone.
/// A channel's probe rescales its V/div, so `PROB` goes first in a channel
/// group; replayed in `*LRN?` order, `VDIV` would come back scaled.
fn fix_group(group: &str) -> String {
    if let Some(rest) = group.strip_prefix(":TRIG:SOUR ") {
        return format!(":TRIG:SIMP:SOUR {rest}");
    }
    if group.starts_with(":CHAN") {
        return probe_first(group);
    }
    group.to_string()
}

fn probe_first(group: &str) -> String {
    let first_space = group.find(' ').unwrap_or(group.len());
    let Some(colon) = group[..first_space].rfind(':') else {
        return group.to_string();
    };
    let (header, body) = group.split_at(colon + 1);
    let mut items = split_unquoted(body, ';');
    let Some(i) = items.iter().position(|item| item.starts_with("PROB ")) else {
        return group.to_string();
    };
    let probe = items.remove(i);
    items.insert(0, probe);
    format!("{header}{}", items.join(";"))
}

fn split_unquoted(text: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            parts.push(&text[start..i]);
            start = i + 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

impl<T: Read + Write> Scope<T> {
    /// Reads the current setup (`*LRN?`). Headers are switched on for the
    /// query and off again.
    pub fn setup(&mut self) -> Result<Setup> {
        self.write(":COMMunicate:HEADer ON")?;
        let reply = self.query("*LRN?");
        self.write(":COMMunicate:HEADer OFF")?;
        Ok(Setup::parse(&reply?))
    }

    /// Replays a saved setup one group at a time, waiting for each to finish
    /// (`*OPC?`). Groups the scope rejects are skipped and returned; an empty
    /// list means the whole setup applied.
    ///
    /// The acquisition counts only accept writes while stopped (884
    /// otherwise), so the replay runs stopped and the run state is put back.
    pub fn restore_setup(&mut self, setup: &Setup) -> Result<Vec<RejectedGroup>> {
        let was_running = self.is_running()?;
        if was_running {
            self.stop()?;
        }
        let old = self.timeout;
        self.timeout = old.max(Duration::from_secs(10));
        let result = (|| {
            let mut rejected = Vec::new();
            for group in &setup.groups {
                self.write(group)?;
                self.query("*OPC?")?;
                let mut first = None;
                while let Some(err) = self.next_error()? {
                    first.get_or_insert(err);
                }
                if let Some((code, message)) = first {
                    rejected.push(RejectedGroup {
                        group: group.clone(),
                        code,
                        message,
                    });
                }
            }
            Ok::<_, Error>(rejected)
        })();
        self.timeout = old;
        // Writing :TRIG:MODE starts acquisition, so a stopped scope is
        // stopped again.
        if was_running {
            self.start()?;
        } else {
            self.stop()?;
        }
        result
    }
}
