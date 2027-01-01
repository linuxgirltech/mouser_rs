//! Corsair's newer mouse protocol, Bragi. `1b1c:1b80` is the Dark Core RGB
//! Pro over its cable.
//!
//! Sources, reference only: ckb-next (GPL-2.0) and the iCUE captures in
//! Electro707/Ironclaw_Wireless_Reverse_Engineering. Checked against reads of
//! fw 5.0.41 (2026-12-29).
//!
//! One node, interface 1, no report IDs.
//!
//! ```text
//! request           reply
//! 0      08         0      00
//! 1      command    1      command
//! 2..63  arguments  2      status, 0 is ok
//!                   3..63  data, junk if the status isn't 0
//! ```
//!
//! A reply doesn't say which property, handle or file it is for.
//!
//! Live settings are properties. Profiles are files, and only open in
//! software mode.

use std::time::{Duration, Instant};

use crate::device::Device;
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult, le_u16};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;
use crate::types::Color;
use crate::{Dpi, ModelId, Profile, Resolution};

// ------------------------------------------------------------ capabilities ---

pub const NUM_PROFILES: usize = 3;
pub const NUM_STAGES: u8 = 3;

// -------------------------------------------------------------------- wire ---

/// Interface 2 has it too.
pub const CONFIG_USAGE_PAGE: u16 = 0xff42;

pub const REPORT_LEN: usize = 64;
/// Before a reply's data.
pub const HEADER_LEN: usize = 3;
pub const DATA_LEN: usize = REPORT_LEN - HEADER_LEN;

pub const MAGIC: u8 = 0x08;

pub const CMD_SET: u8 = 0x01;
pub const CMD_GET: u8 = 0x02;
pub const CMD_CLOSE: u8 = 0x05;
pub const CMD_READ: u8 = 0x08;
pub const CMD_STAT: u8 = 0x09;
pub const CMD_OPEN: u8 = 0x0d;

pub const STATUS_OK: u8 = 0x00;
/// On open: the handle is in use, or the file can't be opened.
pub const STATUS_NOT_OPENED: u8 = 0x03;
pub const STATUS_NOT_SUPPORTED: u8 = 0x05;

/// 0 is for lighting.
pub const HANDLE_FILES: u8 = 0x01;

/// The largest seen is under 3 KiB.
pub const MAX_FILE_LEN: usize = 64 * 1024;

pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Little-endian values. The settings file uses the same numbers.
pub mod property {
    /// 1 is 125 Hz, and each step doubles it.
    pub const REPORT_RATE: u16 = 0x01;
    pub const MODE: u16 = 0x03;
    pub const ANGLE_SNAP: u16 = 0x07;
    /// Three bytes: major, minor, patch.
    pub const FIRMWARE: u16 = 0x13;
    /// From 0 on the Ironclaw. Not checked here.
    pub const ACTIVE_STAGE: u16 = 0x1e;
    pub const DPI_X: u16 = 0x21;
    pub const DPI_Y: u16 = 0x22;

    // Refused as live reads, so settings file only.

    /// Bit n is stage n. Bit 31 is always set, reason unknown.
    pub const STAGE_MASK: u16 = 0x1f;
    /// Plus twice the stage. Y is the next one up.
    pub const STAGE_X: u16 = 0x23;
    /// Plus the stage. `0x00RRGGBB`.
    pub const STAGE_COLOR: u16 = 0x2f;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    Hardware = 1,
    Software = 2,
}

impl Mode {
    pub fn from_wire(value: u8) -> Result<Self> {
        match value {
            0x01 => Ok(Mode::Hardware),
            0x02 => Ok(Mode::Software),
            _ => Err(Error::invalid("mode", format!("{value} is not 1 or 2"))),
        }
    }
}

/// In Hz.
pub fn report_rate(code: u8) -> Result<u32> {
    match code {
        1..=5 => Ok(125 << (code - 1)),
        _ => Err(Error::invalid(
            "report rate",
            format!("code {code} is not 1 to 5"),
        )),
    }
}

// ----------------------------------------------------------------- packets ---

pub type Report = [u8; REPORT_LEN];

/// `08 <command> <args>`, zero-padded.
fn packet(command: u8, args: &[u8]) -> Report {
    let mut bytes = [0u8; REPORT_LEN];
    bytes[0] = MAGIC;
    bytes[1] = command;
    bytes[2..(2 + args.len())].copy_from_slice(args);
    bytes
}

/// `08 02 <property>`
pub fn get(property: u16) -> Report {
    let [pl, ph] = property.to_le_bytes();
    packet(CMD_GET, &[pl, ph])
}

/// `08 01 <property> 00 <value>`
pub fn set(property: u16, value: u16) -> Report {
    let [pl, ph] = property.to_le_bytes();
    let [vl, vh] = value.to_le_bytes();
    packet(CMD_SET, &[pl, ph, vl, vh])
}

/// `08 0d <handle> <file>`
pub fn open(handle: u8, file: FileId) -> Report {
    let [fl, fh] = file.0.to_le_bytes();
    packet(CMD_OPEN, &[handle, fl, fh])
}

/// `08 09 <handle>`
pub fn stat(handle: u8) -> Report {
    packet(CMD_STAT, &[handle])
}

/// `08 08 <handle>`. Each one returns the next [`DATA_LEN`] bytes.
pub fn read(handle: u8) -> Report {
    packet(CMD_READ, &[handle])
}

/// `08 05 01 <handle>`
pub fn close(handle: u8) -> Report {
    packet(CMD_CLOSE, &[0x01, handle])
}

/// Only compares the command; there's nothing else to go on.
pub fn is_reply_to(reply: &[u8], request: &Report) -> bool {
    reply.get(1) == request.get(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    pub command: u8,
    pub status: u8,
    data: [u8; DATA_LEN],
}

impl Reply {
    pub fn parse(report: &[u8]) -> Result<Self> {
        let report: &Report = report.try_into().map_err(|_| {
            Error::invalid(
                "reply",
                format!("{} bytes, need {REPORT_LEN}", report.len()),
            )
        })?;
        let [_, command, status, data @ ..] = *report;
        Ok(Self {
            command,
            status,
            data,
        })
    }

    /// The data, or an error if the mouse refused.
    pub fn data(&self) -> Result<&[u8; DATA_LEN]> {
        if self.status != STATUS_OK {
            return Err(Error::Other(format!(
                "command {:04x} refused, status {:04x}",
                self.command, self.status
            )));
        }
        Ok(&self.data)
    }
}

// ------------------------------------------------------------------- files ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId(pub u16);

/// Each holds a [`Directory`], or nothing.
pub const SLOTS: [FileId; NUM_PROFILES] = [FileId(0x07), FileId(0x08), FileId(0x09)];

/// One profile: its name and where its files are.
///
/// ```text
/// 0   1e f1
/// 2   unknown, 4 bytes
/// 6   bindings file
/// 8   settings file
/// 10  iCUE's own file, 0 if it never saved here
/// 12  unknown file, 69 6c
/// 14  unknown file, af 0b
/// 30  name length
/// 32  name, then a 0
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directory {
    pub bindings: Option<FileId>,
    pub settings: Option<FileId>,
    pub name: String,
}

impl Directory {
    pub const MAGIC: [u8; 2] = [0x1e, 0xf1];

    const BINDINGS: usize = 6;
    const SETTINGS: usize = 8;
    const NAME_LEN: usize = 30;
    const NAME: usize = 32;

    pub fn parse(file: &[u8]) -> Result<Self> {
        if file.len() < Self::NAME {
            return Err(Error::invalid(
                "directory",
                format!("{} bytes, needed to be at least {}", file.len(), Self::NAME),
            ));
        }
        if file[..2] != Self::MAGIC {
            return Err(Error::invalid(
                "directory",
                format!("starts at {:02x?}, not {:02x?}", &file[..2], Self::MAGIC),
            ));
        }

        // 0 is no file
        let id = |at| Some(le_u16(file, at)).filter(|&id| id != 0).map(FileId);
        let len = usize::from(le_u16(file, Self::NAME_LEN));
        let name = file.get(Self::NAME..Self::NAME + len).ok_or_else(|| {
            Error::invalid(
                "directory",
                format!("{len} byte name doesn't fit in {} bytes", file.len()),
            )
        })?;

        Ok(Self {
            bindings: id(Self::BINDINGS),
            settings: id(Self::SETTINGS),
            name: String::from_utf8_lossy(name).into_owned(),
        })
    }
}

/// `3d d4`, a `u16` count, then a `u16` property and `u32` value for each.
/// Keeps the ones we don't know, and the order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    entries: Vec<(u16, u32)>,
}

impl Settings {
    pub const MAGIC: [u8; 2] = [0x3d, 0xd4];

    const HEADER_LEN: usize = 4;
    const ENTRY_LEN: usize = 6;

    /// No checksum, so the length has to match the count exactly.
    pub fn parse(file: &[u8]) -> Result<Self> {
        let &[m0, m1, cl, ch, ref body @ ..] = file else {
            return Err(Error::invalid(
                "settings",
                format!(
                    "{} bytes, need {} for the header",
                    file.len(),
                    Self::HEADER_LEN
                ),
            ));
        };
        if [m0, m1] != Self::MAGIC {
            return Err(Error::invalid(
                "settings",
                format!("marker {m0:02x} {m1:02x}"),
            ));
        }
        let count = usize::from(u16::from_le_bytes([cl, ch]));
        if body.len() != count * Self::ENTRY_LEN {
            return Err(Error::invalid(
                "settings",
                format!(
                    "{count} entries need {} bytes, got {}",
                    count * Self::ENTRY_LEN,
                    body.len()
                ),
            ));
        }
        let entries = body
            .as_chunks::<{ Self::ENTRY_LEN }>()
            .0
            .iter()
            .map(|&[pl, ph, a, b, c, d]| {
                (
                    u16::from_le_bytes([pl, ph]),
                    u32::from_le_bytes([a, b, c, d]),
                )
            })
            .collect();
        Ok(Self { entries })
    }

    pub fn get(&self, property: u16) -> Option<u32> {
        self.entries
            .iter()
            .find(|(id, _)| *id == property)
            .map(|&(_, value)| value)
    }

    /// The first enabled stage with this DPI.
    pub fn stage_at(&self, x: u32, y: u32) -> Option<u8> {
        (0..NUM_STAGES).find(|&n| {
            self.stage(n)
                .is_some_and(|stage| stage.enabled && (stage.x, stage.y) == (x, y))
        })
    }

    /// `None` past the last stage, or if any of its properties is missing.
    pub fn stage(&self, n: u8) -> Option<Stage> {
        if n >= NUM_STAGES {
            return None;
        }
        let i = u16::from(n);
        let x = property::STAGE_X + 2 * i;
        let [_, red, green, blue] = self.get(property::STAGE_COLOR + i)?.to_be_bytes();
        Some(Stage {
            x: self.get(x)?,
            y: self.get(x + 1)?,
            color: Color::new(red.into(), green.into(), blue.into()),
            enabled: self.get(property::STAGE_MASK)? & (1 << n) != 0,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    pub x: u32,
    pub y: u32,
    pub color: Color,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProfile {
    pub name: String,
    pub settings: Settings,
}

// ------------------------------------------------------------ conversation ---

/// What the mouse is doing now, whichever profile it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Live {
    pub stage: u8,
    pub x: u32,
    pub y: u32,
    pub report_rate: u32,
}

pub struct CorsairBragi<'a> {
    pub hidraw: &'a mut HidrawDevice,
}

impl<'a> CorsairBragi<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice) -> Self {
        Self { hidraw }
    }

    /// Takes the raw descriptor: interface 2 differs only in its usage and
    /// having no output report, and `ReportDescriptor` keeps neither.
    pub fn is_config_node(descriptor: &[u8]) -> bool {
        let [lo, hi] = CONFIG_USAGE_PAGE.to_le_bytes();
        descriptor.starts_with(&[0x06, lo, hi, 0x09, 0x01])
    }

    /// Drains first, so a late reply to the last request isn't taken for
    /// this one's. A refusal is still `Ok`; see [`Reply::data`].
    pub fn request(&mut self, request: &Report) -> Result<Reply> {
        let mut old = [0u8; REPORT_LEN];
        loop {
            match self
                .hidraw
                .read_input_report_timeout(&mut old, Duration::ZERO)
            {
                Ok(_) => continue,
                Err(Error::Timeout { .. }) => break,
                Err(err) => return Err(err),
            }
        }

        let mut buf = [0u8; REPORT_LEN + 1];
        buf[1..=request.len()].copy_from_slice(request);
        let written = self.hidraw.write_output_report(&buf)?;

        if written < buf.len() {
            return Err(Error::Other(format!(
                "command {:#04x}: wrote {written} of {} bytes",
                request[1],
                buf.len()
            )));
        }

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining == Duration::ZERO {
                return Err(Error::Timeout {
                    path: self.hidraw.path().to_path_buf(),
                    waited: REQUEST_TIMEOUT,
                });
            }
            let mut reply = [0u8; REPORT_LEN];
            let n = match self.hidraw.read_input_report_timeout(&mut reply, remaining) {
                Ok(n) => n,
                Err(Error::Timeout { .. }) => continue,
                Err(err) => return Err(err),
            };
            if is_reply_to(&reply[..n], request) {
                return Reply::parse(&reply[..n]);
            }
        }
    }

    pub fn property(&mut self, property: u16) -> Result<[u8; DATA_LEN]> {
        Ok(*self.request(&get(property))?.data()?)
    }

    /// `major.minor.patch`
    pub fn firmware(&mut self) -> Result<String> {
        let [major, minor, patch, ..] = self.property(property::FIRMWARE)?;
        Ok(format!("{major}.{minor}.{patch}"))
    }

    pub fn live(&mut self) -> Result<Live> {
        let stage = self.property(property::ACTIVE_STAGE)?[0];
        let x = u32::from(le_u16(&self.property(property::DPI_X)?, 0));
        let y = u32::from(le_u16(&self.property(property::DPI_Y)?, 0));
        let report_rate = report_rate(self.property(property::REPORT_RATE)?[0])?;
        Ok(Live {
            stage,
            x,
            y,
            report_rate,
        })
    }

    pub fn mode(&mut self) -> Result<Mode> {
        Mode::from_wire(self.property(property::MODE)?[0])
    }

    /// Reads it back.
    pub fn set_mode(&mut self, mode: Mode) -> Result<()> {
        self.request(&set(property::MODE, mode as u16))?.data()?;
        match self.mode()? {
            now if now == mode => Ok(()),
            now => Err(Error::Other(format!(
                "asked for {mode:?}, still in {now:?}"
            ))),
        }
    }

    /// Runs `f` in software mode, then puts back the mode it found, also when
    /// `f` fails. If both fail, returns `f`'s error.
    pub fn in_software_mode<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let before = self.mode()?;
        let result = self.set_mode(Mode::Software).and_then(|()| f(self));
        let restored = self.set_mode(before);
        match result {
            Ok(value) => restored.map(|()| value),
            Err(err) => {
                if let Err(restore) = restored {
                    tracing::warn!("mode not restored: {restore}");
                }
                Err(err)
            }
        }
    }

    /// On [`STATUS_NOT_OPENED`], closes the handle and tries once more.
    fn open_file(&mut self, file: FileId) -> Result<()> {
        let mut reply = self.request(&open(HANDLE_FILES, file))?;
        if reply.status == STATUS_NOT_OPENED {
            self.request(&close(HANDLE_FILES))?;
            reply = self.request(&open(HANDLE_FILES, file))?;
        }
        reply.data()?;
        Ok(())
    }

    /// The rest of [`Self::read_file`], which closes the handle after.
    fn read_open_file(&mut self) -> Result<Vec<u8>> {
        let [_, _, a, b, c, d, ..] = *self.request(&stat(HANDLE_FILES))?.data()?;
        // Size is a u32 at 2
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        if size > MAX_FILE_LEN {
            return Err(Error::invalid(
                "file size",
                format!("{size} bytes, the most is {MAX_FILE_LEN}"),
            ));
        }
        let mut bytes = Vec::with_capacity(size);
        while bytes.len() < size {
            let reply = self.request(&read(HANDLE_FILES))?;
            let take = DATA_LEN.min(size - bytes.len());
            bytes.extend_from_slice(&reply.data()?[..take]);
        }
        Ok(bytes)
    }

    /// Up to [`MAX_FILE_LEN`]. Closes the handle on errors too.
    pub fn read_file(&mut self, file: FileId) -> Result<Vec<u8>> {
        self.open_file(file)?;
        let result = self.read_open_file();
        if let Err(err) = self
            .request(&close(HANDLE_FILES))
            .and_then(|reply| reply.data().map(|_| ()))
        {
            tracing::warn!("file {:#06x} not closed: {err}", file.0);
        }
        result
    }

    /// `None` for an empty slot. Software mode only.
    pub fn stored_profile(&mut self, slot: FileId) -> Result<Option<StoredProfile>> {
        let file = self.read_file(slot)?;
        if file.is_empty() {
            return Ok(None);
        }
        let directory = Directory::parse(&file)?;
        let Some(id) = directory.settings else {
            return Err(Error::invalid("directory", "no settings file"));
        };
        let settings = Settings::parse(&self.read_file(id)?)?;
        Ok(Some(StoredProfile {
            name: directory.name,
            settings,
        }))
    }

    /// Fills in the profiles and the firmware version. Shared by probe and
    /// reload.
    pub fn read_into(&mut self, device: &mut Device) -> Result<()> {
        let mut profiles = Vec::with_capacity(NUM_PROFILES);
        let firmware = self.firmware()?;
        let live = self.live()?;
        let stored = self.in_software_mode(|mouse| {
            SLOTS
                .iter()
                .map(|&slot| mouse.stored_profile(slot))
                .collect::<Result<Vec<_>>>()
        })?;
        let active = guess_active(&stored, &live).unwrap_or(0);
        for (i, slot) in stored.into_iter().enumerate() {
            let mut profile = Profile::new(i as u32);
            profile.is_active = i == active;
            let Some(StoredProfile { name, settings }) = slot else {
                profile.disabled = true;
                profiles.push(profile);
                continue;
            };
            profile.name = name;
            profile.report_rate = live.report_rate;
            profile.report_rates = vec![live.report_rate];
            let current = settings.stage_at(live.x, live.y).unwrap_or(live.stage);
            for n in 0..NUM_STAGES {
                let stage = settings
                    .stage(n)
                    .ok_or_else(|| Error::invalid("settings", format!("stage {n} is missing")))?;
                let (x, y) = (stage.x, stage.y);
                let dpi = if x == y {
                    Dpi::Single(x)
                } else {
                    Dpi::Separate { x, y }
                };
                let dpis = vec![x];
                let mut res = Resolution::new(n.into(), dpi, dpis);
                res.is_disabled = !stage.enabled;
                res.is_active = n == current;
                res.is_default = res.is_active;
                profile.resolutions.push(res);
            }
            profiles.push(profile);
        }
        device.firmware_version = firmware;
        device.profiles = profiles;
        Ok(())
    }
}

/// No known property names the active slot. This takes the first whose live
/// stage has the live DPI, else the first that isn't empty.
pub fn guess_active(stored: &[Option<StoredProfile>], live: &Live) -> Option<usize> {
    stored
        .iter()
        .position(|slot| {
            slot.as_ref()
                .is_some_and(|profile| profile.settings.stage_at(live.x, live.y).is_some())
        })
        .or_else(|| stored.iter().position(|slot| slot.is_some()))
}

// ------------------------------------------------------------------ driver ---

pub struct CorsairBragiDriver;

impl Driver for CorsairBragiDriver {
    fn id(&self) -> &'static str {
        "corsair_bragi"
    }

    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        if !CorsairBragi::is_config_node(&ctx.hidraw.report_descriptor()?) {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        }
        let info = ctx.hidraw.info();
        let name = &ctx.entry.name;
        let mut device = Device::new(
            ModelId::new(info.bus, info.vendor, info.product),
            name.clone(),
            self.id(),
        );
        device.device_type = ctx.entry.device_type;
        device.devnode = Some(ctx.hidraw.path().to_path_buf());
        let mut mouse = CorsairBragi::new(ctx.hidraw);
        mouse.read_into(&mut device)?;
        Ok(ProbeResult {
            device,
            backend: Box::new(CorsairBragiBackend),
        })
    }
}

pub struct CorsairBragiBackend;

impl DeviceBackend for CorsairBragiBackend {
    fn commit(&mut self, _device: &mut Device, _hidraw: &mut HidrawDevice) -> Result<()> {
        Err(Error::Unsupported("writes on Corsair Bragi mice yet"))
    }

    fn reload(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        CorsairBragi::new(hidraw).read_into(device)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/corsair_bragi.rs"]
mod tests;
