//! Corsair's older mouse protocol, which ckb-next calls NXP. `1b1c:1b3e` is
//! the Scimitar Pro RGB. Newer Corsair mice speak Bragi, which is unrelated.
//!
//! Sources: ckb-next (GPL-2.0) and ckb-next/corsair-protocol (CC BY-SA 4.0),
//! both reference only, checked against a read-only probe of fw 3.14
//! (2026-12-27).
//!
//! Two nodes. Commands go to interface 1; replies come back on interface 0 as
//! input report `0x0e`, in among the mouse movement. Both have usage page
//! `0xffc2`; only interface 1 has no report IDs.
//!
//! ```text
//! 0      command   0e get, 07 set
//! 1      field
//! 2..3   arguments
//! 4..63  data
//! ```
//!
//! A reply echoes bytes 0..3. A set gets no reply.
//!
//! Live bank only. The saved bank's DPI reads back mangled, and this model
//! keeps its profile in files under field `17`.
//!
//! Corsair's older mouse protocol, which ckb-next calls NXP, probably after
//! the chip maker. `1b1c:1b3e` is the Scimitar Pro RGB. Newer Corsair mice
//! speak Bragi, which is unrelated.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::descriptor::ReportDescriptor;
use crate::device::Device;
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult, le_u16};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;
use crate::types::Color;
use crate::types::Dpi;
use crate::{ModelId, Profile, Resolution};

// ------------------------------------------------------------ capabilities ---

/// As the mouse numbers them. 0 is probably the sniper stage.
pub const NUM_STAGES: u8 = 6;
/// The stage behind resolution 0.
pub const FIRST_STAGE: u8 = 1;

/// Stage 0 isn't exposed
pub const NUM_RESOLUTIONS: u8 = NUM_STAGES - FIRST_STAGE;

pub const REPORT_RATES: [u32; 4] = [125, 250, 500, 1000];

// -------------------------------------------------------------------- wire ---

pub const CONFIG_USAGE_PAGE: u16 = 0xffc2;

pub const REPORT_LEN: usize = 64;
/// Bytes a reply echoes; data starts here.
pub const HEADER_LEN: usize = 4;

/// Also the input report ID replies arrive under.
pub const CMD_GET: u8 = 0x0e;
pub const CMD_SET: u8 = 0x07;

pub const FIELD_IDENT: u8 = 0x01;
pub const FIELD_POLLING: u8 = 0x0a;
pub const FIELD_MOUSE: u8 = 0x13;

/// Offsets into a whole reply, header included
const IDENT_FIRMWARE: usize = 8;
const IDENT_VENDOR: usize = 12;
const IDENT_PRODUCT: usize = 14;
const IDENT_POLL_MS: usize = 16;

const STAGE_X: usize = 5;
const STAGE_Y: usize = 7;
const STAGE_RGB: usize = 9;

pub const DPI_MIN: u16 = 100;
pub const DPI_MAX: u16 = 16000;

/// Subcommands of [`FIELD_MOUSE`].
pub const MOUSE_ACTIVE_STAGE: u8 = 0x02;
pub const MOUSE_ANGLE_SNAP: u8 = 0x04;
pub const MOUSE_STAGE_MASK: u8 = 0x05;
/// Plus the stage number.
pub const MOUSE_STAGE: u8 = 0xd0;

pub const BANK_LIVE: u8 = 0x00;

pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
/// Between a set and the next packet.
pub const PACKET_DELAY: Duration = Duration::from_millis(10);
// ----------------------------------------------------------------- packets ---

pub type Report = [u8; REPORT_LEN];

/// `0e <field> <args>`, zero-padded.
pub fn get(field: u8, args: [u8; 2]) -> Report {
    let mut bytes = [0u8; REPORT_LEN];
    bytes[0] = CMD_GET;
    bytes[1] = field;
    bytes[2..(2 + args.len())].copy_from_slice(&args);
    bytes
}

fn set_mouse(sub: u8, data: &[u8]) -> Report {
    let mut bytes = [0u8; REPORT_LEN];
    bytes[0] = CMD_SET;
    bytes[1] = FIELD_MOUSE;
    bytes[2] = sub;
    bytes[3] = BANK_LIVE;
    bytes[HEADER_LEN..HEADER_LEN + data.len()].copy_from_slice(data);
    bytes
}

pub fn set_stage(stage: u8, settings: &Stage) -> Result<Report> {
    if stage >= NUM_STAGES {
        return Err(Error::InvalidValue {
            field: "stages",
            message: format!("{stage:04x} out of bounds, {}", NUM_STAGES),
        });
    }
    let mouse_stage = MOUSE_STAGE + stage;
    for dpi in [settings.x, settings.y] {
        if !(DPI_MIN..=DPI_MAX).contains(&dpi) {
            return Err(Error::invalid(
                "dpi",
                format!("{dpi} is outside {DPI_MIN}..={DPI_MAX}"),
            ));
        }
    }
    let channel = |value: u32| {
        u8::try_from(value).map_err(|_| Error::invalid("Color", format!("{value} past 255")))
    };
    let [r, g, b] = [
        channel(settings.color.red)?,
        channel(settings.color.green)?,
        channel(settings.color.blue)?,
    ];
    let split = u8::from(settings.x != settings.y);
    let [xl, xh] = settings.x.to_le_bytes();
    let [yl, yh] = settings.y.to_le_bytes();
    Ok(set_mouse(mouse_stage, &[split, xl, xh, yl, yh, r, g, b]))
}

pub fn set_active_stage(stage: u8) -> Result<Report> {
    if stage >= NUM_STAGES {
        return Err(Error::NoSuchIndex {
            kind: "stage",
            index: u32::from(stage),
        });
    }
    Ok(set_mouse(MOUSE_ACTIVE_STAGE, &[stage]))
}

/// Bit n is stage n
pub fn set_stage_mask(mask: u8) -> Result<Report> {
    if mask == 0 {
        return Err(Error::invalid(
            "stage mask",
            "at least one stage must stay enabled",
        ));
    }
    if mask >> NUM_STAGES != 0 {
        return Err(Error::invalid(
            "stage mask",
            format!("{mask:08b} has bits past stage {}", NUM_STAGES - 1),
        ));
    }
    Ok(set_mouse(MOUSE_STAGE_MASK, &[mask]))
}

/// Compares the echoed header.
pub fn is_reply_to(reply: &[u8], request: &Report) -> bool {
    reply.get(..HEADER_LEN) == Some(&request[..HEADER_LEN])
}

/// Reply to [`FIELD_IDENT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ident {
    /// BCD: `0x0314` is 3.14.
    pub firmware: u16,
    pub vendor: u16,
    pub product: u16,
    pub poll_ms: u8,
}

impl Ident {
    pub fn parse(reply: &[u8]) -> Result<Self> {
        if reply.len() < IDENT_POLL_MS + 1 {
            return Err(Error::invalid(
                "Ident",
                format!("{} bytes, need {}", reply.len(), IDENT_POLL_MS + 1),
            ));
        }
        let firmware = le_u16(reply, IDENT_FIRMWARE);
        let vendor = le_u16(reply, IDENT_VENDOR);
        let product = le_u16(reply, IDENT_PRODUCT);
        let poll_ms = reply[IDENT_POLL_MS];

        Ok(Self {
            firmware,
            vendor,
            product,
            poll_ms,
        })
    }

    pub fn report_rate(&self) -> Result<u32> {
        match self.poll_ms {
            0x01 => Ok(1000),
            0x02 => Ok(500),
            0x04 => Ok(250),
            0x08 => Ok(125),
            ms => Err(Error::invalid(
                "polling interval",
                format!("{ms} ms is not 1, 2, 4, or 8"),
            )),
        }
    }
}

/// Reply to [`MOUSE_STAGE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    pub x: u16,
    pub y: u16,
    /// The DPI light while this stage is active.
    pub color: Color,
}

impl Stage {
    pub fn parse(reply: &[u8]) -> Result<Self> {
        if reply.len() < STAGE_RGB + 3 {
            return Err(Error::invalid(
                "Stage",
                format!("{} bytes, need {}", reply.len(), STAGE_RGB + 3),
            ));
        }

        let x = le_u16(reply, STAGE_X);
        let y = le_u16(reply, STAGE_Y);
        let red = u32::from(reply[STAGE_RGB]);
        let green = u32::from(reply[STAGE_RGB + 1]);
        let blue = u32::from(reply[STAGE_RGB + 2]);
        let color = Color::new(red, green, blue);

        Ok(Self { x, y, color })
    }
}

/// Resolution index to the mouse's stage number.
pub fn stage_for(resolution: u32) -> Result<u8> {
    if resolution >= u32::from(NUM_RESOLUTIONS) {
        return Err(Error::NoSuchIndex {
            kind: "resolution",
            index: resolution,
        });
    }

    Ok(resolution as u8 + FIRST_STAGE)
}

/// The reverse. `None` for stage 0, which isn't exposed, and past the end.
pub fn resolution_for(stage: u8) -> Option<u32> {
    stage
        .checked_sub(FIRST_STAGE)
        .filter(|&s| s < NUM_RESOLUTIONS)
        .map(u32::from)
}

// ------------------------------------------------------------------- nodes ---

/// Interface 0's node, given interface 1's. `None` if it isn't there yet.
pub fn reply_node(devnode: &Path) -> Option<PathBuf> {
    let name = devnode.file_name()?;
    let hid = fs::canonicalize(Path::new("/sys/class/hidraw").join(name).join("device")).ok()?;
    reply_node_in(hid.parent()?.parent()?)
}

/// The search half of [`reply_node`], from the USB device's sysfs directory.
pub fn reply_node_in(usb_device: &Path) -> Option<PathBuf> {
    let interface = fs::read_dir(usb_device)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            fs::read_to_string(path.join("bInterfaceNumber")).is_ok_and(|n| n.trim() == "00")
        })?;
    let hidraw = fs::read_dir(interface)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join("hidraw"))
        .find(|path| path.is_dir())?;
    let entry = fs::read_dir(hidraw).ok()?.flatten().next()?;
    Some(Path::new("/dev").join(entry.file_name()))
}

// ------------------------------------------------------------ conversation ---

pub struct CorsairNxp<'a> {
    /// Interface 1.
    pub commands: &'a mut HidrawDevice,
    /// Interface 0.
    pub replies: &'a mut HidrawDevice,
}

impl<'a> CorsairNxp<'a> {
    pub fn new(commands: &'a mut HidrawDevice, replies: &'a mut HidrawDevice) -> Self {
        Self { commands, replies }
    }

    /// The page alone also matches interface 0.
    pub fn is_config_node(descriptor: &ReportDescriptor) -> bool {
        descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.is_unnumbered()
    }

    /// Bound this by the deadline, not a count: at 1000 Hz a moving mouse
    /// sends hundreds of reports before [`REQUEST_TIMEOUT`].
    pub fn request(&mut self, request: &Report) -> Result<Report> {
        let mut old = [0u8; REPORT_LEN];
        loop {
            match self
                .replies
                .read_input_report_timeout(&mut old, Duration::ZERO)
            {
                Ok(_) => continue,
                Err(Error::Timeout { .. }) => break,
                Err(err) => return Err(err),
            }
        }

        let mut buf = [0u8; REPORT_LEN + 1];
        buf[1..=request.len()].copy_from_slice(request);
        let written = self.commands.write_output_report(&buf)?;

        if written < buf.len() {
            return Err(Error::Commit(format!(
                "field {:#04x}: wrote {written} of {} bytes",
                request[1],
                buf.len()
            )));
        }

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining == Duration::ZERO {
                return Err(Error::Timeout {
                    path: self.replies.path().to_path_buf(),
                    waited: REQUEST_TIMEOUT,
                });
            }
            let mut reply = [0u8; REPORT_LEN];
            let n = match self
                .replies
                .read_input_report_timeout(&mut reply, remaining)
            {
                Ok(n) => n,
                Err(Error::Timeout { .. }) => continue,
                Err(err) => return Err(err),
            };
            if is_reply_to(&reply[..n], request) {
                return Ok(reply);
            }
        }
    }

    /// Sets get no reply. Read the setting back to check it.
    pub fn send(&mut self, packet: &Report) -> Result<()> {
        let mut report = [0u8; REPORT_LEN + 1];
        report[1..=packet.len()].copy_from_slice(packet);
        let written = self.commands.write_output_report(&report)?;
        if written != report.len() {
            return Err(Error::Commit(format!(
                "opcode {:#04x}: wrote {written} of {} bytes",
                packet[1],
                report.len()
            )));
        }
        std::thread::sleep(PACKET_DELAY);
        Ok(())
    }

    pub fn ident(&mut self) -> Result<Ident> {
        let reply = self.request(&get(FIELD_IDENT, [0x00, 0x00]))?;
        Ident::parse(&reply)
    }

    pub fn active_stage(&mut self) -> Result<u8> {
        let reply = self.request(&get(FIELD_MOUSE, [MOUSE_ACTIVE_STAGE, BANK_LIVE]))?;
        Ok(reply[HEADER_LEN])
    }

    /// Bit n is stage n.
    pub fn stage_mask(&mut self) -> Result<u8> {
        let reply = self.request(&get(FIELD_MOUSE, [MOUSE_STAGE_MASK, BANK_LIVE]))?;
        Ok(reply[HEADER_LEN])
    }

    pub fn stage(&mut self, stage: u8) -> Result<Stage> {
        let mouse_stage = MOUSE_STAGE + stage;
        let reply = self.request(&get(FIELD_MOUSE, [mouse_stage, BANK_LIVE]))?;
        Stage::parse(&reply)
    }

    /// Fills in the one profile and the firmware version. Shared by probe and
    /// reload.
    pub fn read_into(&mut self, device: &mut Device) -> Result<()> {
        let mut profile = Profile::new(0);
        let ident = self.ident()?;
        let active = self.active_stage()?;
        let mask = self.stage_mask()?;
        let rate = ident.report_rate()?;
        profile.is_active = true;
        profile.report_rate = rate;
        profile.report_rates = vec![rate];
        for i in 0..u32::from(NUM_RESOLUTIONS) {
            let n = stage_for(i)?;
            let stage = self.stage(n)?;
            let (x, y) = (u32::from(stage.x), u32::from(stage.y));
            let dpi = if x == y {
                Dpi::Single(x)
            } else {
                Dpi::Separate { x, y }
            };
            let dpis = vec![x];
            let mut res = Resolution::new(i, dpi, dpis);
            res.is_disabled = mask & (1 << n) == 0;
            res.is_active = resolution_for(active) == Some(i);
            res.is_default = res.is_active;
            profile.resolutions.push(res);
        }
        let [major, minor] = ident.firmware.to_be_bytes();
        device.firmware_version = format!("{major:x}.{minor:02x}");
        device.profiles = vec![profile];
        Ok(())
    }
}

// ------------------------------------------------------------------ driver ---

pub struct CorsairNxpDriver;

impl Driver for CorsairNxpDriver {
    fn id(&self) -> &'static str {
        "corsair_nxp"
    }

    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        let descriptor = ReportDescriptor::parse(&ctx.hidraw.report_descriptor()?)?;
        if !CorsairNxp::is_config_node(&descriptor) {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        }
        // NotLinked puts the node on the retry list.
        let path = reply_node(ctx.hidraw.path())
            .ok_or_else(|| Error::NotLinked("interface 0 isn't up yet".to_owned()))?;
        let mut replies = HidrawDevice::open(path)?;
        let info = ctx.hidraw.info();
        let name = &ctx.entry.name;
        let mut device = Device::new(
            ModelId::new(info.bus, info.vendor, info.product),
            name.clone(),
            self.id(),
        );
        device.device_type = ctx.entry.device_type;
        device.devnode = Some(ctx.hidraw.path().to_path_buf());
        let mut mouse = CorsairNxp::new(ctx.hidraw, &mut replies);
        mouse.read_into(&mut device)?;

        Ok(ProbeResult {
            device,
            backend: Box::new(CorsairNxpBackend { replies }),
        })
    }
}

pub struct CorsairNxpBackend {
    /// Interface 0. The daemon only lends interface 1.
    pub replies: HidrawDevice,
}

impl DeviceBackend for CorsairNxpBackend {
    fn commit(&mut self, _device: &mut Device, _hidraw: &mut HidrawDevice) -> Result<()> {
        Err(Error::Unsupported("writes on Corsair NXP mice yet"))
    }

    fn reload(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        CorsairNxp::new(hidraw, &mut self.replies).read_into(device)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/corsair_nxp.rs"]
mod tests;
