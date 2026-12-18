//! Screen capture with `:IMAGe:SEND?`.

use std::io::{Read, Write};
use std::time::Duration;

use crate::{Result, Scope};

impl<T: Read + Write> Scope<T> {
    /// Returns the screen as a colour PNG. The image format and tone are the
    /// front panel's IMAGE SAVE settings, so they are put back afterwards.
    /// A running scope sends an empty image, so it is stopped for the
    /// capture (the screen then shows the frozen record) and restarted.
    pub fn screenshot(&mut self) -> Result<Vec<u8>> {
        let format = self.query(":IMAGe:FORMat?")?;
        let tone = self.query(":IMAGe:TONE?")?;
        self.set(":IMAGe:FORMat PNG;TONE COLor")?;
        let was_running = self.is_running()?;
        if was_running {
            self.stop()?;
        }
        // The scope renders the image before it starts sending.
        let old = self.timeout;
        self.timeout = old.max(Duration::from_secs(30));
        let image = self.query_block(":IMAGe:SEND?");
        self.timeout = old;
        if was_running {
            self.start()?;
        }
        self.set(&format!(":IMAGe:FORMat {format};TONE {tone}"))?;
        image
    }
}
