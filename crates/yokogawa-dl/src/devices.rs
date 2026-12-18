//! Named device profiles: which scope is on which port, what its rating plate
//! says, and the firmware it last reported.
//!
//! `*IDN?` cannot identify a unit (the serial is always 0, and a DL1640 can
//! report a model code its manual does not list), so profiles are keyed by a
//! name the user picks. The recorded `*IDN?`/`*OPT?` replies only serve to
//! notice a firmware or option change.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result, Scope};

/// One scope as the user describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Device {
    /// Serial port, e.g. `/dev/ttyUSB0`.
    pub port: String,
    /// Baud rate set in the scope's Remote Cntl menu.
    pub baud: u32,
    /// Model number from the rating plate, e.g. `701610`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Suffix code from the rating plate, e.g. `-AC-F-J1/Z`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    /// Serial number from the rating plate (`*IDN?` always reports 0).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Model code `*IDN?` last reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idn_model: Option<String>,
    /// Firmware `*IDN?` last reported, e.g. `F1.12`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
    /// `*OPT?` reply last seen, e.g. `CH100kW,FLOPPY`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<String>,
}

impl Device {
    pub fn new(port: impl Into<String>, baud: u32) -> Device {
        Device {
            port: port.into(),
            baud,
            ..Device::default()
        }
    }

    /// Product name for the rating-plate model, or the reported one.
    pub fn product(&self) -> Option<&'static str> {
        self.model
            .as_deref()
            .or(self.idn_model.as_deref())
            .and_then(product)
    }
}

/// Product name for a model code, from the communication manual's `*IDN?`
/// description.
pub fn product(model: &str) -> Option<&'static str> {
    match model {
        "701605" => Some("DL1620"),
        "701610" => Some("DL1640"),
        "701620" => Some("DL1640L"),
        _ => None,
    }
}

/// A difference between what a profile recorded and what the scope reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    /// `idn_model`, `firmware` or `options`.
    pub field: &'static str,
    pub recorded: Option<String>,
    pub reported: String,
}

/// What the scope reports about itself, in profile terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    pub idn_model: String,
    pub firmware: String,
    pub options: String,
}

impl Reported {
    /// Fields that differ from the profile. A field the profile never
    /// recorded counts as drift too, so `--record` fills it in.
    pub fn drift(&self, device: &Device) -> Vec<Drift> {
        [
            ("idn_model", &device.idn_model, &self.idn_model),
            ("firmware", &device.firmware, &self.firmware),
            ("options", &device.options, &self.options),
        ]
        .into_iter()
        .filter(|(_, recorded, reported)| recorded.as_deref() != Some(reported.as_str()))
        .map(|(field, recorded, reported)| Drift {
            field,
            recorded: recorded.clone(),
            reported: reported.clone(),
        })
        .collect()
    }

    /// Copies the reported fields into the profile.
    pub fn record(&self, device: &mut Device) {
        device.idn_model = Some(self.idn_model.clone());
        device.firmware = Some(self.firmware.clone());
        device.options = Some(self.options.clone());
    }
}

impl<T: Read + Write> Scope<T> {
    /// `*IDN?` and `*OPT?`, for comparing against a [`Device`].
    pub fn reported(&mut self) -> Result<Reported> {
        let id = self.identify()?;
        Ok(Reported {
            idn_model: id.model,
            firmware: id.firmware,
            options: self.query("*OPT?")?,
        })
    }
}

/// The profile file: `[devices.<name>]` tables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Devices {
    #[serde(default)]
    pub devices: BTreeMap<String, Device>,
}

impl Devices {
    /// `$XDG_CONFIG_HOME/yokogawa-dl/devices.toml`, else
    /// `~/.config/yokogawa-dl/devices.toml`. `DL_DEVICES` overrides both.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("DL_DEVICES") {
            return Some(path.into());
        }
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))?;
        Some(config.join("yokogawa-dl").join("devices.toml"))
    }

    /// Reads the file; a missing file is an empty set.
    pub fn load(path: &Path) -> Result<Devices> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|e| Error::Argument(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Devices::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)
            .map_err(|e| Error::Argument(format!("cannot write profiles: {e}")))?;
        std::fs::write(path, text)?;
        Ok(())
    }

    pub fn get(&self, name: &str) -> Result<&Device> {
        self.devices.get(name).ok_or_else(|| self.unknown(name))
    }

    pub fn get_mut(&mut self, name: &str) -> Result<&mut Device> {
        if !self.devices.contains_key(name) {
            return Err(self.unknown(name));
        }
        Ok(self.devices.get_mut(name).expect("checked above"))
    }

    fn unknown(&self, name: &str) -> Error {
        let known: Vec<&str> = self.devices.keys().map(String::as_str).collect();
        Error::Argument(format!(
            "no device profile {name:?} (known: {})",
            if known.is_empty() {
                "none".into()
            } else {
                known.join(", ")
            }
        ))
    }
}
