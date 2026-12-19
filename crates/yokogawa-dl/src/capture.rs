//! Samples, screen, setup and identity read from one frozen record.

use std::io::{Read, Write};

use crate::{Error, Reported, Result, Scope, Setup, Transfer, Waveform};

/// What one [`Scope::capture_with_setup`] read from a single frozen record.
#[derive(Debug, Clone, PartialEq)]
pub struct Capture {
    pub waves: Vec<Waveform>,
    pub screenshot: Option<Vec<u8>>,
    pub setup: Setup,
    pub reported: Reported,
}

impl<T: Read + Write> Scope<T> {
    /// Reads `channels` (possibly none), optionally the screen, the setup and
    /// the scope's identity, all while the record is frozen, so the
    /// screenshot and setup belong to the same record as the samples. A
    /// running scope is stopped for the reads and restarted.
    pub fn capture_with_setup(&mut self, channels: &[u8], screenshot: bool) -> Result<Capture> {
        if channels.is_empty() && !screenshot {
            return Err(Error::Argument("nothing to capture".into()));
        }
        let was_running = self.is_running()?;
        if was_running {
            self.stop()?;
        }
        let result = (|| {
            let waves = if channels.is_empty() {
                Vec::new()
            } else {
                self.read_frozen(channels, &Transfer::default(), was_running)?
            };
            // Stopped now, so screenshot() neither stops nor restarts.
            let screenshot = if screenshot {
                Some(self.screenshot()?)
            } else {
                None
            };
            Ok(Capture {
                waves,
                screenshot,
                setup: self.setup()?,
                reported: self.reported()?,
            })
        })();
        if was_running {
            self.start()?;
        }
        result
    }
}
