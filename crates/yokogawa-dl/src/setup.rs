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

    /// One group per line, for saving to a file.
    pub fn to_text(&self) -> String {
        let mut out = self.groups.join("\n");
        out.push('\n');
        out
    }
}

/// `:TRIG:SOUR <src>;...` is the simple trigger source, which must be
/// spelled `:TRIG:SIMP:SOUR`. `:TRIG:SOUR:CHAN...` (enhanced) is left alone.
fn fix_group(group: &str) -> String {
    match group.strip_prefix(":TRIG:SOUR ") {
        Some(rest) => format!(":TRIG:SIMP:SOUR {rest}"),
        None => group.to_string(),
    }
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
    /// otherwise), so a running scope is stopped for the replay and started
    /// again afterwards.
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
        if was_running {
            self.start()?;
        }
        result
    }
}
