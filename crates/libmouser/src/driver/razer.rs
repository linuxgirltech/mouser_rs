//! Razer mice. One protocol across the line; what differs between models is
//! what they have, and that comes from `[Driver/razer]` in the `.device` file.
//!
//! Written from captures/razer-deathadder-essential, razer-basilisk-v3 and
//! razer-pro-click-v2-vertical. openrazer (GPL-2.0) is reference only: facts,
//! not code.
//!
//! ## Wire format
//!
//! One 90-byte Feature report each way, no report ID, so hidraw sees 91 with
//! a leading 0x00. SET_FEATURE the request, then GET_FEATURE the answer on
//! the same node.
//!
//! ```text
//! 0      status          00 in a request
//! 1      transaction id  wired mice ignore it; receivers need bit 7 clear
//! 2..3   remaining packets, BE, 0
//! 4      protocol type, 0
//! 5      data size       args used
//! 6      command class
//! 7      command id      bit 7 set = read
//! 8..87  args
//! 88     crc             XOR of 2..87
//! 89     reserved
//! ```
//!
//! ## Config node
//!
//! Page 0xFF00, no report IDs, the 90-byte Feature. Interface 0 on the
//! DeathAdder and the Pro Click (wired and receiver), 3 on the Basilisk,
//! where the first page is 0x0C: don't test the first page. openrazer's "report index" is that interface number, so
//! it's no setting here.
//!
//! ## Found on hardware
//!
//! - A stage write (04/06) moves the live DPI to the active stage's. A live
//!   write (04/05) leaves the table alone, so write stages only.
//! - Stage ids on the wire are ignored and read back 1-based. Write 1-based.
//! - RAM (NOSTORE) and flash (VARSTORE) are separate copies. A flash stage
//!   write updates RAM and the live DPI too.
//! - LED 0x00, the whole matrix: its brightness can't be read, and its effect
//!   read only answers for the one LED on one-LED mice. Read LEDs one by one.
//! - Through the Pro Click's receiver every read is busy a few times first,
//!   and a busy answer can carry the final answer's CRC: check the status
//!   before the CRC.

use std::fs;
use std::ops::BitXor;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use crate::SpecialAction::{DoubleClick, ResolutionCycleUp, WheelDown, WheelUp};
use crate::db::DeviceEntry;
use crate::descriptor::ReportDescriptor;
use crate::device::{Device, Profile};
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult, Unlisted};
use crate::hid_usage::{
    consumer_from_keycode, keyboard_action, keyboard_from_keycode, keycode_from_consumer,
    modified_key,
};
use crate::{ActionType, Button, ButtonAction};
use crate::{DeviceType, Dpi, Led};
use crate::{ModelId, Resolution};

use crate::error::{Error, Result};
use crate::hid::{HidInfo, HidrawDevice};
use crate::types::{Color, ColorDepth, LedMode};

// -------------------------------------------------------------------- wire ---

pub const VENDOR_RAZER: u16 = 0x1532;

pub const REPORT_LEN: usize = 90;
pub const ARGS_LEN: usize = 80;

/// Wired mice ignore it, the Pro Click receiver refuses bit 7 set.
pub const TRANSACTION_ID: u8 = 0x1f;

pub const NOSTORE: u8 = 0x00;
pub const VARSTORE: u8 = 0x01;

/// Wired answers on the first GET; through the receiver every read is busy
/// 3-5 times first, about 8 ms.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
pub const BUSY_POLL: Duration = Duration::from_millis(1);

const CONFIG_USAGE_PAGE: u16 = 0xff00;

// ---------------------------------------------------------------- commands ---

/// `(class, command)`. Reads have bit 7 set.
pub type Command = (u8, u8);

pub const GET_FIRMWARE: Command = (0x00, 0x81);
pub const GET_POLL_RATE: Command = (0x00, 0x85);
pub const SET_POLL_RATE: Command = (0x00, 0x05);
pub const GET_STAGES: Command = (0x04, 0x86);
pub const SET_STAGES: Command = (0x04, 0x06);
pub const GET_BRIGHTNESS: Command = (0x0f, 0x84);
pub const SET_BRIGHTNESS: Command = (0x0f, 0x04);
pub const GET_EFFECT: Command = (0x0f, 0x82);
pub const SET_EFFECT: Command = (0x0f, 0x02);
pub const GET_BUTTON: Command = (0x02, 0x8c);
pub const SET_BUTTON: Command = (0x02, 0x0c);

/// `storage, active, count`, then this many bytes a stage.
pub const STAGE_LEN: usize = 7;
pub const MAX_STAGES: usize = (STAGES_SIZE as usize - STAGE_HEADER_LEN) / STAGE_LEN;
pub const STAGE_HEADER_LEN: usize = 3;

pub const BUTTON_BLOCK_LEN: usize = 7;

pub const EFFECT_NONE: u8 = 0x00;
pub const EFFECT_STATIC: u8 = 0x01;
pub const EFFECT_BREATHING: u8 = 0x02;
pub const EFFECT_SPECTRUM: u8 = 0x03;

// ------------------------------------------------------------ capabilities ---

pub const REPORT_RATES: [u32; 4] = [125, 250, 500, 1000];

pub const DPI_MIN: u32 = 100;
/// Synapse steps by 50 on some mice. 100 until one is checked.
pub const DPI_STEP: u32 = 100;

pub const FIRMWARE_SIZE: u8 = 0x02;
pub const STAGES_SIZE: u8 = 0x26;
const _: () = assert!(STAGE_HEADER_LEN + MAX_STAGES * STAGE_LEN == STAGES_SIZE as usize);
pub const BRIGHTNESS_SIZE: u8 = 0x03;
pub const POLLING_SIZE: u8 = 0x01;
pub const EFFECT_SIZE: u8 = 0x0c;
/// `SET_EFFECT` with no color (none, spectrum) and with one (static, breathing)
pub const EFFECT_PLAIN_SIZE: u8 = 0x06;
pub const EFFECT_COLOR_SIZE: u8 = 0x09;
pub const BUTTON_SIZE: u8 = 0x0a;

pub const BLOCK_DISABLED: u8 = 0x00;
pub const BLOCK_MOUSE: u8 = 0x01;
pub const BLOCK_KEYBOARD: u8 = 0x02;
pub const BLOCK_DPI: u8 = 0x06;
pub const BLOCK_CONSUMER: u8 = 0x0a;
pub const BLOCK_DOUBLE_CLICK: u8 = 0x0b;

pub const MOUSE_LEFT: u8 = 0x01;
pub const MOUSE_WHEEL_UP: u8 = 0x09;
pub const MOUSE_WHEEL_DOWN: u8 = 0x0a;
pub const DPI_CYCLE_UP: u8 = 0x06;

// ------------------------------------------------------------------ report ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    New,
    Busy,
    Ok,
    Failure,
    Timeout,
    NotSupported,
    Other(u8),
}

impl Status {
    pub fn from_byte(byte: u8) -> Self {
        match byte {
            0x00 => Self::New,
            0x01 => Self::Busy,
            0x02 => Self::Ok,
            0x03 => Self::Failure,
            0x04 => Self::Timeout,
            0x05 => Self::NotSupported,
            _ => Self::Other(byte),
        }
    }

    pub fn to_byte(self) -> u8 {
        match self {
            Self::New => 0x00,
            Self::Busy => 0x01,
            Self::Ok => 0x02,
            Self::Failure => 0x03,
            Self::Timeout => 0x04,
            Self::NotSupported => 0x05,
            Self::Other(byte) => byte,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub status: Status,
    pub class: u8,
    pub command: u8,
    /// `data_size` on the wire is `args.len()`.
    pub args: Vec<u8>,
}

impl Report {
    /// A request: status new, `args` zero-padded to `size`. A read declares
    /// more than it sends (`04/86` is size 0x26 with one arg), and the mice
    /// have only ever seen openrazer's sizes, so they're given, not counted.
    /// `args` longer than `size`, or `size` over `ARGS_LEN`, is an error.
    pub fn request(command: Command, size: u8, args: &[u8]) -> Result<Self> {
        let capacity = usize::from(size);
        if capacity > ARGS_LEN {
            return Err(Error::invalid(
                "data size",
                format!("{size} is over {ARGS_LEN}"),
            ));
        }
        if args.len() > capacity {
            return Err(Error::invalid(
                "args",
                format!("args {} length must not be longer than {size}", args.len()),
            ));
        }
        let mut padded = args.to_vec();
        padded.resize(capacity, 0);
        let (class, command) = command;
        Ok(Self {
            status: Status::New,
            class,
            command,
            args: padded,
        })
    }

    /// The 90 bytes, CRC filled in. No report ID: the transport adds it.
    pub fn to_bytes(&self) -> [u8; REPORT_LEN] {
        assert!(
            self.args.len() <= ARGS_LEN,
            "{} args, over {ARGS_LEN}",
            self.args.len()
        );
        let mut bytes = [0u8; REPORT_LEN];
        bytes[0] = self.status.to_byte();
        bytes[1] = TRANSACTION_ID;
        bytes[5] = self.args.len() as u8;
        bytes[6] = self.class;
        bytes[7] = self.command;
        bytes[8..(8 + self.args.len())].copy_from_slice(&self.args);
        bytes[88] = crc(&bytes);
        bytes
    }

    /// Checks the length, the CRC, and that `data_size` fits.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let bytes: &[u8; REPORT_LEN] = bytes.try_into().map_err(|_| {
            Error::invalid(
                "bytes",
                format!("{} bytes is not {REPORT_LEN}", bytes.len()),
            )
        })?;
        if bytes[88] != crc(bytes) {
            return Err(Error::invalid("crc", "invalid crc".to_string()));
        }
        let size = usize::from(bytes[5]);
        if size > ARGS_LEN {
            return Err(Error::invalid(
                "size",
                format!("{size} is larger than {ARGS_LEN}"),
            ));
        }
        Ok(Self {
            status: Status::from_byte(bytes[0]),
            class: bytes[6],
            command: bytes[7],
            args: bytes[8..(8 + size)].to_vec(),
        })
    }
}

/// XOR of bytes 2..88.
pub fn crc(report: &[u8; REPORT_LEN]) -> u8 {
    report[2..88].iter().copied().fold(0u8, u8::bitxor)
}

// ---------------------------------------------------------------- requests ---
//
// Sizes are openrazer's, the ones both mice answered to.

/// Size 0x02.
pub fn get_firmware() -> Result<Report> {
    Report::request(GET_FIRMWARE, FIRMWARE_SIZE, &[])
}

/// Size 0x01.
pub fn get_poll_rate() -> Result<Report> {
    Report::request(GET_POLL_RATE, POLLING_SIZE, &[])
}

/// Size 0x01, one byte, no storage byte. Whether it persists is untested.
pub fn set_poll_rate(hz: u32) -> Result<Report> {
    Report::request(SET_POLL_RATE, POLLING_SIZE, &[poll_byte(hz)?])
}

/// Size 0x26, args `storage`.
pub fn get_stages(storage: u8) -> Result<Report> {
    Report::request(GET_STAGES, STAGES_SIZE, &[storage])
}

/// Size 0x26. Ids written 1-based, as they read back. Moves the live DPI too.
pub fn set_stages(storage: u8, stages: &Stages) -> Result<Report> {
    let count = stages.dpis.len();
    if stages.dpis.is_empty() {
        return Err(Error::invalid("Resolution", "at least one stage is needed"));
    }
    if count > MAX_STAGES {
        return Err(Error::invalid(
            "Resolution",
            format!("{count} stages, at most {MAX_STAGES}"),
        ));
    }
    if !(1..=count).contains(&usize::from(stages.active)) {
        return Err(Error::invalid(
            "Resolution",
            format!("active {} is not one of 1..={count}", stages.active),
        ));
    }
    let mut args = Vec::with_capacity(STAGE_HEADER_LEN + count * STAGE_LEN);
    args.push(storage);
    args.push(stages.active);
    args.push(count as u8);
    for (i, &(x, y)) in stages.dpis.iter().enumerate() {
        let [xh, xl] = x.to_be_bytes();
        let [yh, yl] = y.to_be_bytes();
        let id = i as u8 + 1;
        args.extend_from_slice(&[id, xh, xl, yh, yl, 0, 0]);
    }
    Report::request(SET_STAGES, STAGES_SIZE, &args)
}

/// Size 0x03, args `VARSTORE led`.
pub fn get_brightness(led: u8) -> Result<Report> {
    Report::request(GET_BRIGHTNESS, BRIGHTNESS_SIZE, &[VARSTORE, led])
}

/// Size 0x03.
pub fn set_brightness(led: u8, value: u8) -> Result<Report> {
    Report::request(SET_BRIGHTNESS, BRIGHTNESS_SIZE, &[VARSTORE, led, value])
}

/// Size 0x0c, args `VARSTORE led`.
pub fn get_effect(led: u8) -> Result<Report> {
    Report::request(GET_EFFECT, EFFECT_SIZE, &[VARSTORE, led])
}

/// Off none, On static, Breathing breathing (one colour), Cycle spectrum.
/// All four checked on the Pro Click, wired and receiver. A spectrum write
/// zeroes the factory trailing bytes, and it still cycles.
pub fn set_effect(led: u8, mode: LedMode, color: Color) -> Result<Report> {
    let channel = |value: u32| {
        u8::try_from(value).map_err(|_| Error::invalid("Color", format!("{value} past 255")))
    };
    let [r, g, b] = [
        channel(color.red)?,
        channel(color.green)?,
        channel(color.blue)?,
    ];
    let (size, args): (u8, &[u8]) = match mode {
        LedMode::Off => (EFFECT_PLAIN_SIZE, &[VARSTORE, led, EFFECT_NONE]),
        LedMode::Cycle => (EFFECT_PLAIN_SIZE, &[VARSTORE, led, EFFECT_SPECTRUM]),
        LedMode::On => (
            EFFECT_COLOR_SIZE,
            &[VARSTORE, led, EFFECT_STATIC, 0x00, 0x00, 0x01, r, g, b],
        ),
        // 01: one colour. 00 01 as in static.
        LedMode::Breathing => (
            EFFECT_COLOR_SIZE,
            &[VARSTORE, led, EFFECT_BREATHING, 0x01, 0x00, 0x01, r, g, b],
        ),
    };
    Report::request(SET_EFFECT, size, args)
}

pub fn get_button(button: u8) -> Result<Report> {
    Report::request(GET_BUTTON, BUTTON_SIZE, &[VARSTORE, button, 0x00])
}

pub fn set_button(button: u8, block: [u8; BUTTON_BLOCK_LEN]) -> Result<Report> {
    let mut args = vec![VARSTORE, button, 0x00];
    args.extend_from_slice(&block);
    Report::request(SET_BUTTON, BUTTON_SIZE, &args)
}

// ---------------------------------------------------------------- decoding ---

pub fn poll_byte(hz: u32) -> Result<u8> {
    match hz {
        1000 => Ok(0x01),
        500 => Ok(0x02),
        250 => Ok(0x04),
        125 => Ok(0x08),
        _ => Err(Error::invalid(
            "ReportRate",
            format!("{hz} Hz is not one of {REPORT_RATES:?}"),
        )),
    }
}

pub fn poll_hz(byte: u8) -> Option<u32> {
    match byte {
        0x01 => Some(1000),
        0x02 => Some(500),
        0x04 => Some(250),
        0x08 => Some(125),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stages {
    /// 1-based, as on the wire.
    pub active: u8,
    pub dpis: Vec<(u16, u16)>,
}

/// From a `GET_STAGES` answer's args, storage byte included.
pub fn decode_stages(args: &[u8]) -> Result<Stages> {
    let &[_storage, active, count, ..] = args else {
        return Err(Error::invalid(
            "args",
            format!("{} bytes, need 3 for header", args.len()),
        ));
    };
    let count = usize::from(count);
    if !(1..=count).contains(&usize::from(active)) {
        return Err(Error::invalid(
            "stages",
            format!("active {} is not one of 1..={count}", active),
        ));
    }
    let end = STAGE_HEADER_LEN + count * STAGE_LEN;
    let Some(table) = args.get(STAGE_HEADER_LEN..end) else {
        return Err(Error::invalid(
            "stages",
            format!("{count} stages need {end} bytes, got {}", args.len()),
        ));
    };
    let dpis: Vec<(u16, u16)> = table
        .as_chunks::<STAGE_LEN>()
        .0
        .iter()
        .map(|&[_id, xh, xl, yh, yl, _, _]| {
            (u16::from_be_bytes([xh, xl]), u16::from_be_bytes([yh, yl]))
        })
        .collect();
    Ok(Stages { active, dpis })
}

/// From a `GET_EFFECT` answer's args. The DeathAdder's has `00 28` where a
/// static write has `00 00`; not decoded. An effect with no `LedMode`
/// (wave, reactive, ...) reads as Off rather than failing the probe; it's
/// only written back if the LED is changed.
pub fn decode_effect(args: &[u8]) -> Result<(LedMode, Color)> {
    let rgb = |r: u8, g: u8, b: u8| Color::new(r.into(), g.into(), b.into());
    match *args {
        [_, _, EFFECT_NONE, ..] => Ok((LedMode::Off, Color::default())),
        [_, _, EFFECT_SPECTRUM, ..] => Ok((LedMode::Cycle, Color::default())),
        [_, _, EFFECT_STATIC, _, _, _, r, g, b, ..] => Ok((LedMode::On, rgb(r, g, b))),
        [_, _, EFFECT_BREATHING, _, _, _, r, g, b, ..] => Ok((LedMode::Breathing, rgb(r, g, b))),
        [_, led, effect @ (EFFECT_STATIC | EFFECT_BREATHING), ..] => Err(Error::invalid(
            "effect",
            format!(
                "LED {led:#04x} effect {effect:#04x}: {} bytes, need 9",
                args.len()
            ),
        )),
        [_, led, effect, ..] => {
            tracing::debug!(led, effect, "Razer LED effect not decoded");
            Ok((LedMode::Off, Color::default()))
        }
        _ => Err(Error::invalid(
            "effect",
            format!("{} bytes, need 3", args.len()),
        )),
    }
}

pub fn decode_button(block: [u8; BUTTON_BLOCK_LEN]) -> ButtonAction {
    match block {
        [BLOCK_DISABLED, ..] => ButtonAction::None,
        [BLOCK_MOUSE, 0x01, n @ 1..=5, ..] => ButtonAction::Button(u32::from(n)),
        [BLOCK_MOUSE, 0x01, MOUSE_WHEEL_UP, ..] => ButtonAction::Special(WheelUp),
        [BLOCK_MOUSE, 0x01, MOUSE_WHEEL_DOWN, ..] => ButtonAction::Special(WheelDown),
        [BLOCK_KEYBOARD, 0x02, mods, usage, ..] => keyboard_action(mods, usage),
        [BLOCK_CONSUMER, 0x02, hi, lo, ..] => keycode_from_consumer(u16::from_be_bytes([hi, lo]))
            .map_or(ButtonAction::Unknown, ButtonAction::Key),
        [BLOCK_DOUBLE_CLICK, 0x01, MOUSE_LEFT, ..] => ButtonAction::Special(DoubleClick),
        [BLOCK_DPI, 0x01, DPI_CYCLE_UP, ..] => ButtonAction::Special(ResolutionCycleUp),
        _ => ButtonAction::Unknown,
    }
}

pub fn encode_button(action: &ButtonAction) -> Result<[u8; BUTTON_BLOCK_LEN]> {
    let make_block = |head: &[u8]| {
        let mut block = [0u8; BUTTON_BLOCK_LEN];
        block[..head.len()].copy_from_slice(head);
        block
    };
    match action {
        ButtonAction::None => Ok(make_block(&[BLOCK_DISABLED, 0x01, 0x00])),
        ButtonAction::Special(WheelUp) => Ok(make_block(&[BLOCK_MOUSE, 0x01, MOUSE_WHEEL_UP])),
        ButtonAction::Special(WheelDown) => Ok(make_block(&[BLOCK_MOUSE, 0x01, MOUSE_WHEEL_DOWN])),
        ButtonAction::Button(n @ 1..=5) => Ok(make_block(&[BLOCK_MOUSE, 0x01, *n as u8])),
        ButtonAction::Button(n) => Err(Error::invalid(
            "Mapping",
            format!("the Razer driver can only send buttons on 1..=5, not {n}"),
        )),
        ButtonAction::Key(code) => {
            let keyboard =
                keyboard_from_keycode(*code).filter(|usage| !(0x7f..=0x81).contains(usage));
            if let Some(usage) = keyboard {
                Ok(make_block(&[BLOCK_KEYBOARD, 0x02, 0x00, usage]))
            } else if let Some(usage) = consumer_from_keycode(*code) {
                let [hi, lo] = usage.to_be_bytes();
                Ok(make_block(&[BLOCK_CONSUMER, 0x02, hi, lo]))
            } else {
                Err(Error::Unsupported("that key on a Razer mouse"))
            }
        }
        ButtonAction::Macro(events) => {
            let (mods, usage) = modified_key(events)
                .ok_or(Error::Unsupported("macros other than a key with modifiers"))?;
            Ok(make_block(&[BLOCK_KEYBOARD, 0x02, mods, usage]))
        }
        ButtonAction::Special(DoubleClick) => {
            Ok(make_block(&[BLOCK_DOUBLE_CLICK, 0x01, MOUSE_LEFT]))
        }
        ButtonAction::Special(ResolutionCycleUp) => {
            Ok(make_block(&[BLOCK_DPI, 0x01, DPI_CYCLE_UP]))
        }
        ButtonAction::Special(_) => Err(Error::Unsupported("that special action on a Razer mouse")),
        ButtonAction::Unknown => Err(Error::invalid("Mapping", "cannot write an unknown action")),
    }
}

// --------------------------------------------------------------- transport ---

/// What the unit tests fake. A pipe can't answer a feature ioctl, so the
/// C-18's FakeNode doesn't reach this driver.
pub trait Exchange {
    /// Send, wait out busy, then `check_answer`.
    fn exchange(&mut self, request: &Report) -> Result<Report>;
}

/// The answer if it's ok and echoes the request's class and command.
/// Not supported is `Error::Unsupported`, so a caller can tell a missing
/// feature from a failure; failure and timeout are `Error::Commit`.
pub fn check_answer(request: &Report, answer: Report) -> Result<Report> {
    if (request.class, request.command) != (answer.class, answer.command) {
        return Err(Error::Other(format!(
            "expected {}, got {}",
            name(request),
            name(&answer)
        )));
    }
    match answer.status {
        Status::Ok => Ok(answer),
        Status::NotSupported => Err(Error::Unsupported("the Razer command")),
        Status::Failure => Err(Error::Commit(format!(
            "{} answered {:?}",
            name(request),
            answer.status
        ))),
        Status::Timeout => Err(Error::NotLinked(format!(
            "{} got no answer from the mouse",
            name(request)
        ))),
        status @ (Status::New | Status::Busy | Status::Other(_)) => Err(Error::Other(format!(
            "{} answered {status:?}",
            name(request)
        ))),
    }
}

/// GET until the answer isn't busy, or `timeout` passes.
pub fn wait_out_busy(
    path: &Path,
    mut get: impl FnMut() -> Result<Report>,
    timeout: Duration,
    poll: Duration,
) -> Result<Report> {
    let start = Instant::now();
    let deadline = start + timeout;
    loop {
        std::thread::sleep(poll);
        let answer = get()?;
        if answer.status != Status::Busy {
            return Ok(answer);
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout {
                path: path.to_path_buf(),
                waited: start.elapsed(),
            });
        }
    }
}

fn name(report: &Report) -> String {
    format!("{:02x}/{:02x}", report.class, report.command)
}

pub struct Razer<'a> {
    pub hidraw: &'a mut HidrawDevice,
}

impl<'a> Razer<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice) -> Self {
        Self { hidraw }
    }

    pub fn is_config_node(descriptor: &ReportDescriptor) -> bool {
        descriptor.has_usage_page(CONFIG_USAGE_PAGE)
            && descriptor.is_unnumbered()
            && descriptor.feature_len(0) == Some(REPORT_LEN)
    }
}

impl Exchange for Razer<'_> {
    fn exchange(&mut self, request: &Report) -> Result<Report> {
        let mut report = [0u8; REPORT_LEN + 1];
        report[1..].copy_from_slice(&request.to_bytes());
        self.hidraw.set_feature_report(&report)?;
        let path = self.hidraw.path().to_path_buf();
        let get = || {
            let mut buf = [0u8; REPORT_LEN + 1];
            let n = self.hidraw.get_feature_report(&mut buf)?;
            if buf[1] == Status::Busy.to_byte() {
                return Ok(Report {
                    status: Status::Busy,
                    class: request.class,
                    command: request.command,
                    args: Vec::new(),
                });
            }
            let bytes = buf
                .get(1..n)
                .ok_or_else(|| Error::invalid("feature report", format!("{n} bytes back")))?;
            Report::parse(bytes)
        };
        let answer = wait_out_busy(&path, get, REQUEST_TIMEOUT, BUSY_POLL)?;
        check_answer(request, answer)
    }
}

// ------------------------------------------------------------------- model ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedSpec {
    pub id: u8,
    pub name: String,
}

/// What this mouse has, from `[Driver/razer]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub leds: Vec<LedSpec>,
    pub buttons: Vec<u8>,
    pub color_depth: ColorDepth,
    pub dpi_max: u32,
    /// Stage slots to expose; past the mouse's count they're disabled.
    pub stages: usize,
    /// False without a `.device` file: commit refuses.
    pub writable: bool,
}

impl Model {
    /// `Leds=04:logo;01:wheel`, `ColorDepth=rgb|monochrome`, `DpiMax=`,
    /// `Stages=`. No driver section is `Model::unlisted`; a bad key is
    /// `Error::ProbeFailed`, named.
    pub fn from_entry(entry: &DeviceEntry) -> Result<Self> {
        if entry.driver_section().is_none() {
            return Ok(Self::unlisted());
        }
        let dpi_max = Self::key(entry, "DpiMax")?;
        if !(DPI_MIN..=u32::from(u16::MAX)).contains(&dpi_max) {
            return Err(Self::probe_failed(format!(
                "DpiMax={dpi_max}, not {DPI_MIN}..={}",
                u16::MAX
            )));
        }
        let stages = Self::key(entry, "Stages")?;
        if !(1..=MAX_STAGES).contains(&stages) {
            return Err(Self::probe_failed(format!(
                "Stages={stages} is not within 1..={MAX_STAGES}"
            )));
        }
        let color_depth = match Self::raw(entry, "ColorDepth")?.trim() {
            "rgb" => ColorDepth::Rgb888,
            "monochrome" => ColorDepth::Monochrome,
            other => {
                return Err(Self::probe_failed(format!(
                    "ColorDepth={other:?}, expected rgb or monochrome"
                )));
            }
        };
        let mut leds: Vec<LedSpec> = Vec::new();
        for item in Self::raw(entry, "Leds")?.split(';') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (id, name) = item
                .split_once(':')
                .ok_or_else(|| Self::probe_failed(format!("Leds: {item:?} isn't id:name")))?;
            let id = u8::from_str_radix(id.trim(), 16)
                .map_err(|_| Self::probe_failed(format!("Leds: {id:?} isn't a hex id")))?;
            let name = name.trim();
            if name.is_empty() {
                return Err(Self::probe_failed(format!("Leds: {id:02x} has no name")));
            }
            if leds.iter().any(|led| led.id == id) {
                return Err(Self::probe_failed(format!("Leds: {id:02x} listed twice")));
            }
            leds.push(LedSpec {
                id,
                name: name.to_owned(),
            });
        }
        let mut buttons: Vec<u8> = Vec::new();
        for button in Self::raw(entry, "Buttons")?.split(";") {
            let item = button.trim();
            if item.is_empty() {
                continue;
            }
            let id = u8::from_str_radix(item, 16)
                .map_err(|_| Self::probe_failed(format!("Buttons: {item:?} isn't a hex id")))?;
            if buttons.contains(&id) {
                return Err(Self::probe_failed(format!(
                    "Buttons: {id:02x} listed twice"
                )));
            }
            buttons.push(id);
        }
        Ok(Self {
            leds,
            buttons,
            color_depth,
            dpi_max,
            stages,
            writable: true,
        })
    }

    fn probe_failed(message: impl Into<String>) -> Error {
        Error::ProbeFailed {
            driver: "razer".to_owned(),
            message: message.into(),
        }
    }

    fn key<T: FromStr>(entry: &DeviceEntry, name: &'static str) -> Result<T> {
        let raw = Self::raw(entry, name)?;
        raw.trim()
            .parse()
            .map_err(|_| Self::probe_failed(format!("{name}={raw} isn't valid")))
    }

    fn raw<'a>(entry: &'a DeviceEntry, name: &'static str) -> Result<&'a str> {
        entry
            .get(name)
            .ok_or_else(|| Self::probe_failed(format!("{name} missing")))
    }

    /// No LEDs, no stage padding, read-only.
    pub fn unlisted() -> Self {
        Self {
            leds: vec![],
            buttons: vec![],
            color_depth: ColorDepth::Rgb888,
            dpi_max: 0, // 0 for an unlisted mouse: pad to what it reports
            stages: 0,  // 0 for an unlisted mouse: pad to what it reports
            writable: false,
        }
    }
}

/// Everything readable, as a `Device`. Probe and reload both use it.
pub fn read_device(
    io: &mut impl Exchange,
    model: &Model,
    name: &str,
    info: &HidInfo,
    devnode: PathBuf,
) -> Result<Device> {
    let mut device = Device::new(
        ModelId::new(info.bus, info.vendor, info.product),
        name,
        "razer",
    );
    device.devnode = Some(devnode);
    let mut profile = Profile::new(0);
    profile.is_active = true;
    let answer = io.exchange(&get_firmware()?)?;
    let &[major, minor, ..] = answer.args.as_slice() else {
        return Err(Error::invalid(
            "firmware",
            format!("{answer:?} answer is incorrect"),
        ));
    };
    device.firmware_version = format!("{major}.{minor}");
    let answer = io.exchange(&get_poll_rate()?)?;
    let &[byte, ..] = answer.args.as_slice() else {
        return Err(Error::invalid("report rate", "empty answer"));
    };
    let hz = poll_hz(byte);
    profile.report_rate = hz.unwrap_or(0);
    profile.report_rates = match (model.writable, hz) {
        (true, _) => REPORT_RATES.to_vec(),
        (false, Some(hz)) => vec![hz],
        (false, None) => Vec::new(),
    };
    let action_types = [
        ActionType::None,
        ActionType::Button,
        ActionType::Special,
        ActionType::Key,
        ActionType::Macro,
    ]
    .map(|t| t as u32)
    .to_vec();
    for (i, &id) in model.buttons.iter().enumerate() {
        let answer = io.exchange(&get_button(id)?)?;
        let block = answer
            .args
            .get(3..)
            .and_then(|rest| rest.first_chunk::<BUTTON_BLOCK_LEN>())
            .ok_or_else(|| Error::invalid("button", format!("{} bytes", answer.args.len())))?;
        if answer.args[1] != id {
            return Err(Error::invalid(
                "button",
                format!(
                    "asked for {id:02x}, got an answer for {:02x}",
                    answer.args[1]
                ),
            ));
        }
        let mut button = Button::new(i as u32, action_types.clone());
        button.action = decode_button(*block);
        profile.buttons.push(button);
    }
    let stages = decode_stages(&io.exchange(&get_stages(VARSTORE)?)?.args)?;
    let reported = stages.dpis.len();
    let slots = reported.max(model.stages);
    let range: Vec<u32> = (DPI_MIN..=model.dpi_max)
        .step_by(DPI_STEP as usize)
        .collect();
    let current = usize::from(stages.active) - 1;
    for i in 0..slots {
        let dpi = match stages.dpis.get(i) {
            Some(&(x, y)) if x == y => Dpi::Single(u32::from(x)),
            Some(&(x, y)) => Dpi::Separate {
                x: u32::from(x),
                y: u32::from(y),
            },
            None => Dpi::Single(DPI_MIN),
        };
        let dpis = if model.writable {
            range.clone()
        } else {
            vec![dpi.x()]
        };
        let mut res = Resolution::new(i as u32, dpi, dpis);
        res.caps.disable = model.writable;
        res.is_disabled = i >= reported;
        res.is_active = i == current;
        res.is_default = res.is_active;
        profile.resolutions.push(res);
    }
    let modes: Vec<u32> = [
        LedMode::Off,
        LedMode::On,
        LedMode::Cycle,
        LedMode::Breathing,
    ]
    .map(|m| m as u32)
    .to_vec();
    for (i, spec) in model.leds.iter().enumerate() {
        let answer = io.exchange(&get_brightness(spec.id)?)?;
        let &[_, _, value, ..] = answer.args.as_slice() else {
            return Err(Error::invalid(
                "brightness",
                format!("{} bytes", answer.args.len()),
            ));
        };
        let (mode, color) = decode_effect(&io.exchange(&get_effect(spec.id)?)?.args)?;
        let mut led = Led::new(i as u32, modes.clone(), model.color_depth);
        led.mode = mode;
        led.color = color;
        led.brightness = u32::from(value);
        profile.leds.push(led);
    }
    device.profiles.push(profile);
    Ok(device)
}

/// Dirty state to requests, in commit order: poll rate, stages, then per
/// LED effect and brightness. Built in full before anything is sent.
pub fn commit_requests(profile: &Profile, model: &Model) -> Result<Vec<Report>> {
    let mut packets = Vec::new();
    if profile.is_dirty && REPORT_RATES.contains(&profile.report_rate) {
        packets.push(set_poll_rate(profile.report_rate)?);
    }
    if profile.is_dirty || profile.resolutions.iter().any(|r| r.is_dirty) {
        packets.push(set_stages(VARSTORE, &stages_from(&profile.resolutions)?)?);
    }
    for (led, spec) in profile.leds.iter().zip(&model.leds) {
        if led.is_dirty {
            packets.push(set_effect(spec.id, led.mode, led.color)?);
            packets.push(set_brightness(
                spec.id,
                u8::try_from(led.brightness).map_err(|_| {
                    Error::invalid("Brightness", format!("{} past 255", led.brightness))
                })?,
            )?)
        }
    }
    for (button, id) in profile.buttons.iter().zip(&model.buttons) {
        if button.is_dirty {
            packets.push(set_button(*id, encode_button(&button.action)?)?);
        }
    }
    Ok(packets)
}

fn stages_from(resolutions: &[Resolution]) -> Result<Stages> {
    let enabled: Vec<&Resolution> = resolutions.iter().filter(|r| !r.is_disabled).collect();
    if enabled.is_empty() {
        return Err(Error::invalid(
            "Resolutions",
            "at least one must stay active",
        ));
    }
    let selected = enabled
        .iter()
        .position(|r| r.is_active)
        .ok_or_else(|| Error::invalid("Resolution", "the resolution must be active"))?;
    let dpis = enabled
        .iter()
        .map(|r| {
            let wire = |v: u32| {
                u16::try_from(v)
                    .map_err(|_| Error::invalid("Resolution", format!("{v} DPI won't fit")))
            };
            Ok((wire(r.dpi.x())?, wire(r.dpi.y())?))
        })
        .collect::<Result<Vec<(u16, u16)>>>()?;
    Ok(Stages {
        active: selected as u8 + 1,
        dpis,
    })
}

// --------------------------------------------------------- unlisted claim ---

/// Gates in order, and nothing is sent before 1 and 2 pass:
/// 1. vendor 0x1532
/// 2. `Razer::is_config_node`
/// 3. a boot-mouse interface on the USB device, and `answers_like_a_mouse`
pub fn claim(hidraw: &mut HidrawDevice) -> Result<Option<Unlisted>> {
    if hidraw.info().vendor != VENDOR_RAZER {
        return Ok(None);
    }
    let descriptor = ReportDescriptor::parse(&hidraw.report_descriptor()?)?;
    if !Razer::is_config_node(&descriptor) {
        return Ok(None);
    }
    let Some(usb) = usb_device_dir(hidraw.path()) else {
        return Ok(None);
    };
    if !has_boot_mouse_interface(&usb) {
        return Ok(None);
    }
    let name = unlisted_name(&hidraw.info().name);
    let mut mouse = Razer::new(hidraw);
    if !answers_like_a_mouse(&mut mouse)? {
        return Ok(None);
    }
    Ok(Some(Unlisted {
        name,
        device_type: DeviceType::Mouse,
    }))
}

fn usb_device_dir(devnode: &Path) -> Option<PathBuf> {
    let name = devnode.file_name()?;
    let hid = fs::canonicalize(Path::new("/sys/class/hidraw").join(name).join("device")).ok()?;
    Some(hid.parent()?.parent()?.to_path_buf())
}

/// `GET_STAGES` answers ok. Keyboards should say not supported; untried.
pub fn answers_like_a_mouse(io: &mut impl Exchange) -> Result<bool> {
    match io.exchange(&get_stages(VARSTORE)?) {
        Ok(_) => Ok(true),
        Err(Error::Unsupported(_)) => Ok(false),
        Err(err) => Err(err),
    }
}

/// Any interface of the USB device at `usb_device` (sysfs) with
/// `bInterfaceProtocol` 2.
pub fn has_boot_mouse_interface(usb_device: &Path) -> bool {
    let Ok(read) = fs::read_dir(usb_device) else {
        return false;
    };
    read.flatten().any(|dirent| {
        fs::read_to_string(dirent.path().join("bInterfaceProtocol")).is_ok_and(|p| p.trim() == "02")
    })
}

/// "Razer Razer X" to "Razer X"; anything else unchanged.
pub fn unlisted_name(hid_name: &str) -> String {
    hid_name
        .strip_prefix("Razer ")
        .filter(|rest| rest.starts_with("Razer "))
        .unwrap_or(hid_name)
        .to_owned()
}

// ------------------------------------------------------------------ driver ---

pub struct RazerDriver;

impl Driver for RazerDriver {
    fn id(&self) -> &'static str {
        "razer"
    }

    /// Config node, then `Model::from_entry`, then `read_device`.
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        let descriptor = ReportDescriptor::parse(&ctx.hidraw.report_descriptor()?)?;
        if !Razer::is_config_node(&descriptor) {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        }
        let model = Model::from_entry(ctx.entry)?;
        let info = ctx.hidraw.info().clone();
        let devnode = ctx.hidraw.path().to_path_buf();
        let mut io = Razer::new(ctx.hidraw);
        let mut device = read_device(&mut io, &model, &ctx.entry.name, &info, devnode)?;
        device.device_type = ctx.entry.device_type;
        Ok(ProbeResult {
            device,
            backend: Box::new(RazerBackend { model }),
        })
    }

    fn claims_unlisted(
        &self,
        hidraw: &mut HidrawDevice,
        slot: Option<u8>,
    ) -> Result<Option<Unlisted>> {
        // No receivers yet, so a slot means it isn't ours.
        if slot.is_some() {
            return Ok(None);
        }
        claim(hidraw)
    }
}

pub struct RazerBackend {
    pub model: Model,
}

impl DeviceBackend for RazerBackend {
    /// `Error::Unsupported` for an unlisted mouse, before anything is sent.
    fn commit(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        let Some(profile) = device.profiles.first() else {
            return Ok(());
        };
        if !profile.has_changes() {
            return Ok(());
        }
        if !self.model.writable {
            return Err(Error::Unsupported("writes without a .device file"));
        }
        let requests = commit_requests(profile, &self.model)?;
        let mut io = Razer::new(hidraw);
        for request in requests {
            io.exchange(&request)?;
        }
        device.clear_dirty();
        Ok(())
    }

    /// `read_device` again; staged changes go.
    fn reload(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        let name = &device.name;
        let info = hidraw.info().clone();
        let devnode = hidraw.path().to_path_buf();
        let mut io = Razer::new(hidraw);
        let fresh = read_device(&mut io, &self.model, name, &info, devnode)?;
        device.profiles = fresh.profiles;
        device.firmware_version = fresh.firmware_version;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/razer.rs"]
mod tests;
