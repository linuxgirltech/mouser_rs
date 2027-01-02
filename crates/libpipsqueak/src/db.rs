//! The device database: `.device` files, same format as libratbag.
//!
//! ```ini
//! [Device]
//! Name=ASUS ROG Chakram
//! DeviceMatch=usb:0b05:18e3;usb:0b05:18e5
//! DeviceType=mouse
//! Driver=asus
//!
//! [Driver/asus]
//! Profiles=3
//! DpiRange=100:16000@100
//! ```
//!
//! `[Device]` is required. `[Driver/<name>]` sections belong to the driver and
//! are kept as strings; they can nest (`[Driver/sinowealth/devices/V102]`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::driver::Unlisted;
use crate::error::Result;
use crate::types::{BusType, DeviceType};

/// Where shipped `.device` files live unless overridden.
pub const DEFAULT_DATA_DIR: &str = "/usr/share/libpipsqueak";

/// One `DeviceMatch=` token, e.g. `usb:046d:c08b`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceMatch {
    pub bus: BusType,
    pub vendor: u16,
    pub product: u16,
}

impl DeviceMatch {
    /// `usb:046d:c08b`, lowercase hex, no `0x`. `None` if malformed.
    pub fn parse(token: &str) -> Option<Self> {
        let mut parts = token.split(':');
        let bus = BusType::from_token(parts.next()?);
        let vendor = u16::from_str_radix(parts.next()?, 16).ok()?;
        let product = u16::from_str_radix(parts.next()?, 16).ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            bus,
            vendor,
            product,
        })
    }
}

/// A span of dpi values the sensor accepts, from `DpiRange=min:max@step`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DpiRange {
    pub min: u32,
    pub max: u32,
    pub step: u32,
}

impl DpiRange {
    /// Parse `100:16000@100`. Reject `step == 0` and `min > max`.
    pub fn parse(s: &str) -> Option<Self> {
        let (span, step) = s.split_once('@')?;
        let (min, max) = span.split_once(':')?;
        let range = Self {
            min: min.trim().parse().ok()?,
            max: max.trim().parse().ok()?,
            step: step.trim().parse().ok()?,
        };
        (range.step > 0 && range.min <= range.max).then_some(range)
    }

    /// Expand to every value in the range, for `Resolution.Resolutions`.
    pub fn values(&self) -> Vec<u32> {
        (self.min..=self.max).step_by(self.step as usize).collect()
    }
}

/// A parsed `.device` file.
#[derive(Debug, Clone)]
pub struct DeviceEntry {
    /// Which file this came from, for diagnostics.
    pub path: PathBuf,
    pub name: String,
    pub device_type: DeviceType,
    pub driver: String,
    pub matches: Vec<DeviceMatch>,
    /// Section name minus `Driver/`, then key, then value.
    pub driver_sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl DeviceEntry {
    /// For hardware with no `.device` file: named and typed by the hardware
    /// itself, with no driver sections. `product` is the wireless PID for a
    /// device behind a receiver, whose node carries the receiver's.
    pub fn unlisted(
        bus: BusType,
        vendor: u16,
        product: u16,
        found: Unlisted,
        driver: &str,
    ) -> Self {
        Self {
            path: PathBuf::new(),
            name: found.name,
            device_type: found.device_type,
            driver: driver.to_owned(),
            matches: vec![DeviceMatch {
                bus,
                vendor,
                product,
            }],
            driver_sections: BTreeMap::new(),
        }
    }

    /// The `[Driver/<driver>]` section for this entry's own driver.
    pub fn driver_section(&self) -> Option<&BTreeMap<String, String>> {
        self.driver_sections.get(&self.driver)
    }

    /// Look a key up in this entry's own driver section.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.driver_section()?.get(key).map(String::as_str)
    }

    /// Look a key up in a named section, for nested sub-sections.
    pub fn get_in(&self, section: &str, key: &str) -> Option<&str> {
        self.driver_sections
            .get(section)?
            .get(key)
            .map(String::as_str)
    }

    pub fn get_u32(&self, key: &str) -> Option<u32> {
        self.get(key)?.trim().parse().ok()
    }

    /// `1`/`true` and `0`/`false`.
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get(key)?.trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        }
    }

    /// Split a `;`-separated list value, dropping empties.
    pub fn get_list(&self, key: &str) -> Vec<&str> {
        self.get(key)
            .map(|value| {
                value
                    .split(';')
                    .map(str::trim)
                    .filter(|str| !str.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn dpi_range(&self) -> Option<DpiRange> {
        DpiRange::parse(self.get("DpiRange")?)
    }

    /// `DpiList=400;800;1600`, sorted and deduped.
    pub fn dpi_list(&self) -> Vec<u32> {
        let mut list: Vec<u32> = self
            .get_list("DpiList")
            .into_iter()
            .filter_map(|val| val.parse().ok())
            .collect();
        list.sort_unstable();
        list.dedup();
        list
    }

    /// `Quirks=A;B`. Some files say `Quirk=`; accept both.
    pub fn quirks(&self) -> Vec<&str> {
        let mut quirks = self.get_list("Quirks");
        quirks.extend(self.get_list("Quirk"));
        quirks
    }

    pub fn get_hex_list(&self, key: &str) -> Option<Result<Vec<u8>, String>> {
        let value = self.get(key)?;
        let mut hex_list: Vec<u8> = Vec::new();
        for item in value.split(';') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let Ok(id) = u8::from_str_radix(item, 16) else {
                return Some(Err(format!("{key}: {item:?} isn't a hex id")));
            };
            if hex_list.contains(&id) {
                return Some(Err(format!("{key}: {id:02x} listed twice")));
            }
            hex_list.push(id);
        }
        Some(Ok(hex_list))
    }
}

/// Every known device.
#[derive(Debug, Default, Clone)]
pub struct DeviceDb {
    entries: Vec<DeviceEntry>,
}

impl DeviceDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read every `*.device` in `dir`. Log and skip a bad file; don't fail.
    pub fn load_dir(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let mut db = Self::new();

        let read = fs::read_dir(dir).map_err(|err| Error::io(dir, err))?;
        for dirent in read {
            let dirent = dirent.map_err(|err| Error::io(dir, err))?;
            let path = dirent.path();
            if path.extension().is_none_or(|event| event != "device") {
                continue;
            }
            match DeviceDb::parse_file(&path) {
                Ok(entry) => db.entries.push(entry),
                Err(err) => tracing::warn!(%err, path = %path.display(), "Skipping, Device file"),
            }
        }

        db.entries.sort_by(|a, b| a.name.cmp(&b.name));
        tracing::info!(count = db.entries.len(), dir = %dir.display(), "Loading Device Db");
        Ok(db)
    }

    /// Parse one `.device` file.
    pub fn parse_file(path: impl AsRef<Path>) -> Result<DeviceEntry> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|err| Error::io(path, err))?;
        parse_entry(path, &text)
    }

    pub fn entries(&self) -> &[DeviceEntry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn push(&mut self, entry: DeviceEntry) {
        self.entries.push(entry);
    }

    /// Exact bus/vid/pid first, then vid/pid on any bus (Bluetooth sometimes reports USB IDs).
    pub fn find(&self, bus: BusType, vendor: u16, product: u16) -> Option<&DeviceEntry> {
        let exact = self.entries.iter().find(|event| {
            event.matches.iter().any(|message| {
                message.bus == bus && message.vendor == vendor && message.product == product
            })
        });
        exact.or_else(|| {
            self.entries.iter().find(|entry| {
                entry
                    .matches
                    .iter()
                    .any(|message| message.vendor == vendor && message.product == product)
            })
        })
    }
}

/// Comments start with `#` or `;`. Anything not a section or `Key=Value` is an
/// error, as is a key before the first section or an unknown section.
fn parse_entry(path: &Path, text: &str) -> Result<DeviceEntry> {
    let mut section = String::new();
    let mut device: BTreeMap<String, String> = BTreeMap::new();
    let mut driver_sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    for (line_num, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        let line_num = line_num + 1;

        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        if let Some(inner) = line.strip_prefix('[') {
            let name = inner.strip_suffix(']').ok_or_else(|| {
                Error::parse(path, line_num, "Section header is missing its closing `]`")
            })?;
            section = name.trim().to_string();
            if section != "Device" && !section.starts_with("Driver/") {
                return Err(Error::parse(
                    path,
                    line_num,
                    format!("Unknown section `{section}`"),
                ));
            }
            continue;
        }

        let (key, value) = line.split_once('=').ok_or_else(|| {
            Error::parse(path, line_num, "Expected `Key=Value` or a Section Header")
        })?;

        let key = key.trim().to_string();
        let value = value.trim().to_string();

        match section.as_str() {
            "" => {
                return Err(Error::parse(
                    path,
                    line_num,
                    "Key before any section header",
                ));
            }
            "Device" => {
                device.insert(key, value);
            }
            other => {
                let name = other.strip_prefix("Driver/").unwrap_or(other);
                driver_sections
                    .entry(name.to_string())
                    .or_default()
                    .insert(key, value);
            }
        }
    }

    let required = |key: &str| -> Result<String> {
        device
            .get(key)
            .cloned()
            .ok_or_else(|| Error::parse(path, 0, format!("`[Device]` is missing `{key}=`")))
    };

    let name = required("Name")?;
    let driver = required("Driver")?;
    let device_type: DeviceType = required("DeviceType")?
        .parse()
        .map_err(|err: Error| Error::parse(path, 0, err.to_string()))?;
    let match_value = required("DeviceMatch")?;
    let mut matches = Vec::new();
    for token in match_value
        .split(';')
        .map(str::trim)
        .filter(|str| !str.is_empty())
    {
        let parsed = DeviceMatch::parse(token).ok_or_else(|| {
            Error::parse(path, 0, format!("Malformed DeviceMatch token `{token}`"))
        })?;
        matches.push(parsed);
    }
    if matches.is_empty() {
        return Err(Error::parse(path, 0, "DeviceMatch= lists no devices"));
    }

    Ok(DeviceEntry {
        path: path.to_path_buf(),
        name,
        device_type,
        driver,
        matches,
        driver_sections,
    })
}

/// Unit tests live in `tests/unit/`.
#[cfg(test)]
#[path = "../tests/unit/db.rs"]
mod tests;
