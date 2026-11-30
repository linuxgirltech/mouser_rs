//! SOAI C18 — the vertical mouse libratbag never shipped a driver for.
//!
//! Sold as the Zelotes C-18, and as a Steren in Latin America. `12c9:2003`.
//!
//! ## Provenance
//!
//! The protocol was reverse engineered by Padre Adamo from USBPcap captures
//! of the vendor software, and implemented for libratbag in a pull request
//! that is still unmerged. Everything below is ported from there, not
//! rediscovered:
//!
//! * <https://github.com/libratbag/libratbag/pull/1877> — `driver-c18.c`,
//!   MIT licensed, © 2026 Padre Adamo. This is the source to port from.
//! * <https://github.com/PadreAdamo/c18_reverseengineer> — `PROTOCOL.md`.
//!   Documentation only: that repository carries no licence, so read it and
//!   port from the MIT pull request above.
//! * <https://github.com/libratbag/libratbag/issues/1526> — the support
//!   request, closed in 2023 for want of a volunteer.
//!
//! ## Wire format
//!
//! Two channels, on interface 2 (usage page `0xFF00`, no report IDs):
//!
//! * **8-byte control commands** — `[opcode, b1, b2, 0, 0, 0, 0, checksum]`,
//!   sent as a **Feature report**. The checksum makes all eight bytes sum to
//!   `0xFF`.
//! * **64-byte payloads** — LED, DPI and button tables, sent as an **Output
//!   report**.
//!
//! Those two paths need *opposite* handling of the leading byte, which is the
//! single most expensive thing to get wrong here. See [`C18::send_command`]
//! and [`C18::write_payload`].
//!
//! ## Transactions
//!
//! Every change is wrapped:
//!
//! ```text
//! 0x01 begin  →  the command or payload  →  0x02 select/commit
//! ```
//!
//! The trailing `0x02` is not a handshake — it selects the active profile and
//! doubles as the apply signal. Profile numbers on the wire are **1-based**,
//! so a `Profile` at index 0 is `0x01`.
//!
//! ## No readback
//!
//! Nothing can be queried. There is no "get" for DPI, buttons, LEDs or
//! anything else, so [`Driver::probe`] cannot discover the current state and
//! must assume the factory defaults. That makes libmouser the authority on
//! this device's configuration, which is exactly the case
//! [`DeviceBackend::reload`]'s no-op default is written for.

use std::time::Duration;


use crate::{ActionType, LedMode};
use crate::device::{Device, Profile, Resolution, Button, Led};
use crate::types::{ButtonAction, ColorDepth, ModelId, Dpi, SpecialAction};
use crate::descriptor::ReportDescriptor;
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult};
use crate::error::{Result, Error};
use crate::hid::HidrawDevice;

// ------------------------------------------------------------ capabilities ---

pub const NUM_PROFILES: usize = 2;
pub const NUM_BUTTONS: usize = 11;
/// DPI stages, called resolutions in the D-Bus API.
pub const NUM_RESOLUTIONS: usize = 5;
pub const NUM_LEDS: usize = 1;

/// Longest macro the device will store, in key events.
pub const MAX_MACRO_KEYS: usize = 96;
/// Macro slots are numbered from here.
pub const MACRO_ID_BASE: u8 = 0x10;

/// Report rates in Hz, ascending, as `Profile::report_rates` wants them.
pub const REPORT_RATES: [u32; 4] = [125, 250, 500, 1000];

// -------------------------------------------------------------------- wire ---

/// An 8-byte control command, checksum included.
pub const COMMAND_LEN: usize = 8;
/// A 64-byte table payload.
pub const PAYLOAD_LEN: usize = 64;

/// Begin a transaction. Always `01 88 00 00 00 00 00 76`.
pub const OP_BEGIN: u8 = 0x01;
/// Select the active profile, and commit whatever preceded it.
pub const OP_SELECT_COMMIT: u8 = 0x02;
/// `03 <profile> <interval_ms>`.
pub const OP_SET_POLLING: u8 = 0x03;
/// `04 <profile> <stage 1..=5>`.
pub const OP_SET_DPI_STAGE: u8 = 0x04;
/// Prepare a DPI or LED table write. Shared by both.
pub const OP_PREPARE_TABLE: u8 = 0x0c;
/// Prepare a button table write.
pub const OP_PREPARE_BUTTON_TABLE: u8 = 0x0d;
/// Prepare a macro content upload. `b1` is the macro ID, not a profile.
pub const OP_PREPARE_EXT_DATA: u8 = 0x0f;

/// `b1` of [`OP_BEGIN`] — fixed, meaning unknown.
pub const BEGIN_ARG: u8 = 0x88;
/// `b2` of every `OP_PREPARE_*` command.
pub const PREPARE_ARG: u8 = 0x80;

/// Between consecutive packets. The device drops commands sent faster.
pub const PACKET_DELAY: Duration = Duration::from_millis(20);
/// After a macro payload, which takes longer to land than a table write.
pub const MACRO_SETTLE: Duration = Duration::from_millis(200);

// --------------------------------------------------------------------- dpi ---

pub const DPI_MIN: u32 = 200;
pub const DPI_MAX: u32 = 10_000;
/// The vendor software's slider granularity.
pub const DPI_STEP: u32 = 100;

/// Sensor calibration: dpi against the byte written to the DPI table.
///
/// Not a formula — the ratio drifts from 50 dpi per unit at the bottom to
/// about 32 at 6400 — so values between these points are linearly
/// interpolated and anything outside is clamped. Captured from the vendor
/// software; the only source of truth.
pub const DPI_CALIBRATION: [(u32, u8); 16] = [
    (200, 0x04),
    (300, 0x06),
    (400, 0x08),
    (600, 0x0d),
    (800, 0x12),
    (1200, 0x1b),
    (1600, 0x24),
    (2000, 0x2e),
    (2300, 0x34),
    (2400, 0x37),
    (2600, 0x3b),
    (3200, 0x49),
    (4800, 0x6f),
    (6400, 0xc9),
    (6600, 0xcc),
    (10000, 0xf3),
];

/// Factory-default DPI table per profile, from a "Restore Defaults" capture.
///
/// Ported from `c18_dpi_default` in libratbag PR #1877 (`driver-c18.c`,
/// MIT, © 2026 Padre Adamo). Only the stage bytes ([`DPI_STAGE_OFFSETS`])
/// are understood; bytes 7–9 and 40–63 are undecoded per-profile constants.
/// Copy them, never reconstruct them.
pub const DPI_DEFAULT: [[u8; PAYLOAD_LEN]; NUM_PROFILES] = [
    [
        0x0f, 0x00, 0x1e, 0x0a, 0x19, 0x19, 0x05, 0x04, 0x06, 0x10, 0x64, 0x64, 0x01, 0xc0, 0xf0, 0x03,
        0x01, 0x01, 0x19, 0x19, 0x22, 0x39, 0x5c, 0xd0, 0xf3, 0x5c, 0x73, 0x00, 0x22, 0x39, 0x5c, 0xd0,
        0xf3, 0x5c, 0x73, 0x00, 0x1f, 0xff, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00,
        0x31, 0x31, 0x31, 0x00, 0x31, 0x00, 0x31, 0x00, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
    ],
    [
        0x0f, 0x00, 0x1e, 0x0a, 0x19, 0x19, 0x05, 0x01, 0x01, 0x03, 0x64, 0x64, 0x01, 0xc0, 0xf0, 0x03,
        0x01, 0x01, 0x19, 0x19, 0x22, 0x39, 0x5c, 0xd0, 0xf3, 0x5c, 0x73, 0x00, 0x22, 0x39, 0x5c, 0xd0,
        0xf3, 0x5c, 0x73, 0x00, 0x1f, 0xff, 0x00, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00,
        0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31,
    ],
];

/// Factory-default button table, shared by both profiles.
///
/// Ported from `c18_button_default_table`, same source. Button 11 sits
/// between slots 6 and 7; bytes 28–31 and 48–63 are a fixed trailer.
pub const BUTTON_DEFAULT: [u8; PAYLOAD_LEN] = [
    0x01, 0x00, 0xf0, 0x00, 0x01, 0x00, 0xf1, 0x00, 0x01, 0x00, 0xf2, 0x00, 0x01, 0x00, 0xf4, 0x00,
    0x01, 0x00, 0xf3, 0x00, 0x07, 0x00, 0x03, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x1a, 0x00, 0x00, 0x00, 0x16, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x07, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02, 0x00,
];

/// Where each DPI stage's x and y bytes sit in the 64-byte DPI table.
///
/// X and Y are written separately but the sensor cannot actually run them
/// apart — per-axis DPI is unsupported, tested on real hardware — so both
/// offsets always take the same value. [`crate::types::ResolutionCaps`] must
/// therefore leave `separate_xy` unset.
pub const DPI_STAGE_OFFSETS: [(usize, usize); NUM_RESOLUTIONS] =
    [(20, 28), (21, 29), (22, 30), (23, 31), (24, 32)];

/// The fixed 8-colour palette every multi-colour effect capture used.
///
/// Ported from `c18_effect_tail_default` in libratbag PR #1877
/// (`driver-c18.c`, MIT, © 2026 Padre Adamo).
pub const LED_EFFECT_TAIL: [u8; 24] = [
    0x31, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00, 0x31, 0x31, 0x31, 0x00,
    0x31, 0x00, 0x31, 0x00, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
];

/// LED mode, tier/speed and flag bytes in the config packet. Upstream finds
/// these by searching for the `19 19 05` marker before them, but that marker
/// is always at byte 4 of every config packet we send, so a constant suffices.
const LED_MODE_AT: usize = 7;
/// Start of the 8 RGB triplets.
const LED_TAIL_AT: usize = 40;

/// Byte offset of each button's 4-byte slot, by 0-based button index.
/// Button 11 (index 10) sits out of order, between 6 and 7.
const BUTTON_SLOT_OFFSETS: [usize; NUM_BUTTONS] = [0, 4, 8, 12, 16, 20, 32, 36, 40, 44, 24];

/// Interface 2's usage page. Vendor-defined pages are 0xFF00..=0xFFFF; this
/// device uses the first. Its keyboard interface uses 0xFF01, so compare
/// exactly rather than testing the range.
const CONFIG_USAGE_PAGE: u16 = 0xff00;

/// Special actions with a native encoding. Ported from `c18_special_actions`
/// (`driver-c18.c`, MIT, © 2026 Padre Adamo).
const SPECIAL_ACTIONS: [(RawAction, SpecialAction); 7] = [
    (RawAction { kind: 0x0007, value: 0x0001 }, SpecialAction::ResolutionUp),
    (RawAction { kind: 0x0007, value: 0x0002 }, SpecialAction::ResolutionDown),
    (RawAction { kind: 0x0007, value: 0x0003 }, SpecialAction::ResolutionCycleUp),
    (RawAction { kind: 0x0008, value: 0x0001 }, SpecialAction::ProfileUp),
    (RawAction { kind: 0x0008, value: 0x0002 }, SpecialAction::ProfileDown),
    (RawAction { kind: 0x0008, value: 0x0003 }, SpecialAction::ProfileCycleUp),
    // Delay 50 ms, twice: the factory double-click.
    (RawAction { kind: 0xf00a, value: 0x0232 }, SpecialAction::DoubleClick),
];

// ----------------------------------------------------------------- helpers ---

/// The checksum byte closing an 8-byte command.
///
/// `0xFF - sum(bytes)`, so that all eight bytes of the finished command sum
/// to `0xFF` — which is the cheaper way to check one by eye in a hex dump.
fn checksum(bytes: &[u8; COMMAND_LEN - 1]) -> u8 {
    let sum = bytes.iter().copied().fold(0u8, u8::wrapping_add);
    0xFF - sum
}
/// The byte the DPI table wants for `dpi`.
///
/// Interpolate between the two bracketing [`DPI_CALIBRATION`] entries,
/// clamping to [`DPI_MIN`]/[`DPI_MAX`] outside the table.
fn dpi_to_byte(dpi: u32) -> u8 {
    let dpi = dpi.clamp(DPI_MIN, DPI_MAX);
    for pair in DPI_CALIBRATION.windows(2) {
        let (d0, b0) = pair[0];
        let (d1, b1) = pair[1];
        if (d0..=d1).contains(&dpi) {
            let (b0, b1) = (u32::from(b0), u32::from(b1));
            return (b0 + (dpi - d0) * (b1 - b0) / (d1 - d0)) as u8;
        }
    }
    DPI_CALIBRATION[DPI_CALIBRATION.len() - 1].1
}

/// The dpi a table byte stands for.
///
/// Only an estimate: the device has no readback, so this exists to turn the
/// defaults we wrote into something presentable. Nearest calibration point is
/// enough — do not round-trip it against [`dpi_to_byte`] and expect equality.
fn dpi_from_byte(byte: u8) -> u32 {
    DPI_CALIBRATION
        .iter()
        .min_by_key(|(_, b)| b.abs_diff(byte))
        .map(|(dpi, _)| *dpi)
        .expect("DPI_CALIBRATION is never empty")
}

/// The polling interval in milliseconds for a report rate in Hz.
///
/// `1000 / hz`, giving 1, 2, 4 or 8. [`Error::invalid`] for a rate outside
/// [`REPORT_RATES`] — the device ignores a bad interval silently, so it has
/// to be caught here.
///
/// [`Error::invalid`]: crate::Error::invalid
fn polling_interval(hz: u32) -> Result<u8> {
    let report_rates = self::REPORT_RATES;
    if !report_rates.contains(&hz) {
        return Err(Error::invalid("ReportRate", format!("{hz} Hz is not one of {report_rates:?}")));
    }
    Ok((1000 / hz) as u8)
}

/// A profile index as the wire numbers it: 1-based.
///
/// [`Error::NoSuchIndex`] beyond [`NUM_PROFILES`]; the device has no bounds
/// checking and writing to profile 3 corrupts something unidentified.
///
/// [`Error::NoSuchIndex`]: crate::Error::NoSuchIndex
fn wire_profile(index: u32) -> Result<u8> {
    let profiles = self::NUM_PROFILES as u32;
    if index >= profiles {
        return Err(Error::NoSuchIndex { kind: "profile", index });
    }
    Ok((index + 1) as u8)
}

/// Three brightness tiers: (tier byte, channel-on value)
fn brightness_tier(brightness: u32) -> (u8, u8) {
    match brightness {
        171.. => (0x01, 0x31),
        86..=170 => (0x02, 0x20),
        _ => (0x03, 0x10),
    }
}

/// Effects speed from a duration. 0 means "unset"
fn effect_speed(ms: u32, fast: u8, mid: u8, slow: u8) -> u8 {
    match ms {
        1..400 => fast,
        0 | 400..800 => mid,
        _ => slow,
    }
}

/// Fill all eight color triplets with one color
fn fill_tail(config: &mut [u8; PAYLOAD_LEN], rgb: [u8; 3]) {
    for triplet in config[LED_TAIL_AT..].chunks_exact_mut(3) {
        triplet.copy_from_slice(&rgb);
    }
}

/// Write `led` into the LED bytes of `config`, leaving everything else
/// DPI stages included, untouched
fn patched_led(config: &mut [u8; PAYLOAD_LEN], led: &Led) {
    let (tier, on) = brightness_tier(led.brightness);
    // Each channel is on or off; the device has one level per tier
    let rgb = [led.color.red, led.color.green, led.color.blue].map(|color| if color > 0 { on } else { 0 });
    let mode_bytes = match led.mode {
        LedMode::Off => {
            fill_tail(config, [0, 0, 0]);
            [0x00, 0x00, 0x00]
        }
        LedMode::On => {
            fill_tail(config, rgb);
            [0x01, tier, 0x03]
        }
        LedMode::Breathing => {
            fill_tail(config, rgb);
            [0x02, effect_speed(led.effect_duration, 0x04, 0x08, 0x0c), 0x0a]
        }
        LedMode::Cycle => {
            config[LED_TAIL_AT..].copy_from_slice(&LED_EFFECT_TAIL);
            [0x06, effect_speed(led.effect_duration, 0x3c, 0x5f, 0x78), 0x0a]
        }
    };
    config[LED_MODE_AT..LED_MODE_AT + 3].copy_from_slice(&mode_bytes);
}

//--------------------------------------------------------------- raw action --
/// One button slot as stored: `[type LE][value LE]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawAction {
    kind: u16,
    value: u16,
}

fn read_slot(table: &[u8; PAYLOAD_LEN], button: usize) -> RawAction {
    let o = BUTTON_SLOT_OFFSETS[button];
    RawAction { 
        kind: u16::from_le_bytes([table[o], table[o + 1]]), 
        value: u16::from_le_bytes([table[o + 2], table[o + 3]]), 
    }
}

fn write_slot(table: &mut [u8; PAYLOAD_LEN], button: usize, raw: RawAction) {
    let o = BUTTON_SLOT_OFFSETS[button];
    table[o..o + 2].copy_from_slice(&raw.kind.to_le_bytes());
    table[o + 2..o + 4].copy_from_slice(&raw.value.to_le_bytes());
}


fn decode_action(raw: RawAction) -> ButtonAction {
    match (raw.kind, raw.value) {
        (0x0000, 0x0000) => ButtonAction::None,
        (0x0001, v @ 0x00f0..=0x00f4) => ButtonAction::Button(u32::from(v - 0x00ef)),
        _ => SPECIAL_ACTIONS
            .iter()
            .find(|(r, _)| *r == raw)
            .map_or(ButtonAction::Unknown, |&(_, special)| ButtonAction::Special(special)),
    }
}

fn encode_action(action: &ButtonAction) -> Result<RawAction> {
    match action {
        ButtonAction::None => Ok(RawAction { kind: 0, value: 0 }),
        ButtonAction::Button(n @ 1..=5) => Ok(RawAction { kind: 0x0001, value: 0x00ef + *n as u16 }),
        ButtonAction::Button(n) => Err(Error::invalid(
            "Mapping",
            format!("the C18 has native clicks for buttons 1-5, not {n}"),
        )),
        ButtonAction::Special(special) => SPECIAL_ACTIONS
            .iter()
            .find(|(_, s)| s == special)
            .map(|&(raw, _)| raw)
            .ok_or(Error::Unsupported("that special action on the C18")),
        ButtonAction::Key(_) | ButtonAction::Macro(_) => {
            Err(Error::Unsupported("C18 key and macro bindings (not ported yet)"))
        }
        ButtonAction::Unknown => Err(Error::invalid("Mapping", "cannot write an unknown action")),
    }
}

// ----------------------------------------------------------------- command ---

/// One 8-byte control command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub opcode: u8,
    pub b1: u8,
    pub b2: u8,
}

impl Command {
    pub const fn new(opcode: u8, b1: u8, b2: u8) -> Self {
        Self { opcode, b1, b2 }
    }

    /// Begin a transaction.
    pub const fn begin() -> Self {
        Self::new(OP_BEGIN, BEGIN_ARG, 0x00)
    }

    /// Serialise, filling bytes 3..=6 with zero and appending [`checksum`].
    pub fn to_bytes(&self) -> [u8; COMMAND_LEN] {
        let head = [self.opcode, self.b1, self.b2, 0, 0, 0, 0];
        let mut bytes = [0u8; COMMAND_LEN];
        bytes[..COMMAND_LEN -1].copy_from_slice(&head);
        bytes[COMMAND_LEN -1] = checksum(&head);
        bytes
    }
}

// ------------------------------------------------------------ conversation ---

/// A configuration conversation with one C18.
pub struct C18<'a> {
    pub hidraw: &'a mut HidrawDevice,
}

impl<'a> C18<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice) -> Self {
        Self { hidraw }
    }

    /// Does this node speak the C18 configuration protocol?
    ///
    /// All three of the device's nodes share its bus/vid/pid, so the database
    /// cannot tell them apart and this is the only discriminator. Upstream
    /// tests `usage_page(0) == 0xff00 && !has_report(1)`; writing to the wrong
    /// interface earns an `EPIPE`/stall.
    pub fn speaks_c18(hidraw: &HidrawDevice) -> Result<bool> {
        let descriptor = ReportDescriptor::parse(&hidraw.report_descriptor()?)?;
        Ok(descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.is_unnumbered())
    }

    /// Send an 8-byte control command as a Feature report, then wait
    /// [`PACKET_DELAY`].
    ///
    /// The Feature report is genuinely unnumbered, so **byte 0 is the opcode
    /// and must reach the device unchanged**. Prepending a `0x00`
    /// report-number byte — the usual hidraw convention — gets an immediate
    /// `EPIPE`/stall instead. [`HidrawDevice::set_feature_report`] is already
    /// right for this: it copies the slice verbatim and never rewrites byte 0.
    ///
    /// Contrast [`C18::write_payload`], which needs the opposite.
    pub fn send_command(&mut self, command: Command) -> Result<()> {
        let bytes = command.to_bytes();
        let written = self.hidraw.set_feature_report(&bytes)?;
        if written != COMMAND_LEN {
            return Err(Error::Commit(format!("opcode {:#04x}: write {written} of {COMMAND_LEN} bytes", command.opcode)));
        }
        std::thread::sleep(PACKET_DELAY);
        Ok(())
    }

    /// Write a 64-byte payload as an Output report, then wait
    /// [`PACKET_DELAY`].
    ///
    /// Send **65** bytes: a dummy `0x00`, then the payload. The kernel's
    /// hidraw `write()` path strips byte 0 as a report-number placeholder
    /// *only when it is literally `0x00`*, and passes anything else straight
    /// through. So a payload that genuinely begins with `0x00` — a macro
    /// header, a zero ack — silently loses its first byte unless the dummy is
    /// there to be eaten instead. Payloads starting with a non-zero byte work
    /// either way, which is what made this so slow to find upstream.
    pub fn write_payload(&mut self, payload: &[u8; PAYLOAD_LEN]) -> Result<()> {
        // 65 bytes: a dummy 0x00 for the kernel to strip, then the real payload
        let mut report = [0u8; PAYLOAD_LEN + 1];
        report[1..].copy_from_slice(payload);
        let written = self.hidraw.write_output_report(&report)?;
        if written != report.len() {
            return Err(Error::Commit(format!("payload: wrote {written} of {} bytes ", report.len())));
        }
        std::thread::sleep(PACKET_DELAY);
        Ok(())
    }

    /// `OP_BEGIN`, opening a transaction.
    pub fn begin(&mut self) -> Result<()> {
        self.send_command(Command::begin())
    }

    /// `OP_SELECT_COMMIT`, which both selects `index` and applies everything
    /// since [`C18::begin`].
    pub fn select_and_commit(&mut self, index: u32) -> Result<()> {
        let profile = wire_profile(index)?;
        self.send_command(Command::new(OP_SELECT_COMMIT, profile, 0x00))
    }

    /// Prepare, prime and write a 64-byte table.
    ///
    /// Three packets: the `prepare` command, a 64-byte primer (`ff ff 00..`),
    /// then the real payload. Shared by the DPI and LED tables, which is why
    /// they both use [`OP_PREPARE_TABLE`].
    pub fn write_table(
        &mut self,
        prepare: u8,
        index: u32,
        payload: &[u8; PAYLOAD_LEN],
    ) -> Result<()> {
        // Tell the device which table is coming, and for which profile
        let profile = wire_profile(index)?;
        self.send_command(Command::new(prepare, profile, PREPARE_ARG))?;
        // The primer: ff ff, the zeroes
        let mut primer = [0u8; PAYLOAD_LEN];
        primer[..2].copy_from_slice(&[0xff, 0xff]);
        self.write_payload(&primer)?;
        // The real table
        self.write_payload(payload)
    }
}

// ------------------------------------------------------------------ driver ---

/// Not registered in [`DriverRegistry::with_builtin`] until `probe` works.
///
/// [`DriverRegistry::with_builtin`]: crate::driver::DriverRegistry::with_builtin
pub struct C18Driver;

impl Driver for C18Driver {
    fn id(&self) -> &'static str {
        "c18"
    }

    /// Build the device from the known defaults.
    ///
    /// Unlike a HID++ probe there is nothing to interrogate — see the module
    /// docs on readback. So this reports [`C18::speaks_c18`] failures as
    /// `Error::ProbeFailed`, then synthesises two profiles of
    /// [`NUM_RESOLUTIONS`] resolutions, [`NUM_BUTTONS`] buttons and
    /// [`NUM_LEDS`] LED from the factory tables, and hands the backend the
    /// table bytes to mutate.
    ///
    /// Upstream retries the first exchange ten times at 300 ms. Worth keeping:
    /// the device is not ready the instant its node appears.
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        if !C18::speaks_c18(ctx.hidraw)? {
            return Err(Error::ProbeFailed { driver: self.id().to_owned(), message: "not the configuration interface".to_owned() });
        }

        let backend = C18Backend::factory();
        let info = ctx.hidraw.info();
        let mut device = Device::new(
            ModelId::new(info.bus, info.vendor, info.product),
            ctx.entry.name.clone(),
            self.id(),
        );
        device.device_type = ctx.entry.device_type;
        device.devnode = Some(ctx.hidraw.path().to_path_buf());

        let dpis: Vec<u32> = (DPI_MIN..=DPI_MAX).step_by(DPI_STEP as usize).collect();

        for p in 0..NUM_PROFILES {
            let mut profile = Profile::new(p as u32);
            profile.is_active = p == 0;
            profile.report_rate = 1000;
            profile.report_rates = REPORT_RATES.to_vec();

            for (i, &(x, _)) in DPI_STAGE_OFFSETS.iter().enumerate() {
                let dpi = dpi_from_byte(backend.config_table[p][x]);
                let mut res = Resolution::new(i as u32, Dpi::Single(dpi), dpis.clone());
                res.is_active = i == 0;
                res.is_default = i == 0;
                profile.resolutions.push(res);
            }

            let action_types = [ActionType::None, ActionType::Button, ActionType::Special]
                .map(|t| t as u32)
                .to_vec();
            for i in 0..NUM_BUTTONS {
                let mut button = Button::new(i as u32, action_types.clone());
                button.action = decode_action(read_slot(&backend.button_table[p], i));
                profile.buttons.push(button);
            }
            for i in 0..NUM_LEDS {
                let modes = [LedMode::Off, LedMode::On, LedMode::Breathing, LedMode::Cycle]
                    .map(|m| m as u32)
                    .to_vec();
                profile.leds.push(Led::new(i as u32, modes, ColorDepth::Rgb888));
            }

            device.profiles.push(profile);
        }

        Ok(ProbeResult { device, backend: Box::new(backend) })
    }
}

/// Per-device state: the table bytes as last written.
///
/// These are the authority, because the device will not read them back. The
/// backend edits them from the [`Device`] and rewrites whole tables.
///
/// [`Device`]: crate::device::Device
pub struct C18Backend {
    pub config_table: [[u8; PAYLOAD_LEN]; NUM_PROFILES],
    pub button_table: [[u8; PAYLOAD_LEN]; NUM_PROFILES],
    pub next_macro_id: [u8; NUM_PROFILES],
}

impl C18Backend {
    pub fn factory() -> Self {
        Self {
            config_table: DPI_DEFAULT,
            button_table: [BUTTON_DEFAULT; NUM_PROFILES],
            next_macro_id: [MACRO_ID_BASE; NUM_PROFILES],
        }
    }
}

impl DeviceBackend for C18Backend {
    /// Rewrite whichever tables changed, each in its own transaction.
    ///
    /// Only dirty profiles, and within them only dirty tables — a full
    /// rewrite is several seconds of 20 ms waits. This is what the per-item
    /// `is_dirty` flags on `Resolution`, `Button` and `Led` are for.
    fn commit(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        let active = device.active_profile().map_or(0, |profile| profile.index);
        let mut c18 = C18::new(hidraw);
        for profile in device.profiles.iter().filter(|p| p.has_changes()) {
            let wire = wire_profile(profile.index)?;
            let interval = polling_interval(profile.report_rate)?;
            let config = &mut self.config_table[profile.index as usize];
            let mut button_tables = self.button_table;
            let mut config_dirty = false;

            for profile in &device.profiles {
                let table = &mut button_tables[profile.index as usize];
                for button in profile.buttons.iter().filter(|b| b.is_dirty) {
                    write_slot(table, button.index as usize, encode_action(&button.action)?);
                }
            }
            
            for (res, &(x, y)) in profile.resolutions.iter().zip(&DPI_STAGE_OFFSETS) {
                if res.is_dirty {
                    let byte = dpi_to_byte(res.dpi.x());
                    config[x] = byte;
                    config[y] = byte;
                    config_dirty = true;
                }
            }

            for led in profile.leds.iter().filter(|led| led.is_dirty) {
                patched_led(config, led);
                config_dirty = true;
            }

            c18.begin()?;
            if config_dirty {
                c18.write_table(OP_PREPARE_TABLE, profile.index, config)?;
            }

            if profile.buttons.iter().any(|b| b.is_dirty) {
                c18.send_command(Command::new(OP_PREPARE_BUTTON_TABLE, wire, PREPARE_ARG))?;
                c18.write_payload(&button_tables[profile.index as usize])?;
            }

            c18.send_command(Command::new(OP_SET_POLLING, wire, interval))?;

            if let Some(stage) = profile.resolutions.iter().position(|r| r.is_active) {
                c18.send_command(Command::new(OP_SET_DPI_STAGE, wire, stage as u8 + 1))?;
            }

            c18.select_and_commit(active)?;
            self.button_table = button_tables;
        }
        Ok(())
    }

    /// Switch profile immediately rather than at commit.
    ///
    /// `OP_SELECT_COMMIT` does exactly this on its own, so there is no reason
    /// to make the caller wait for a commit.
    fn set_active_profile(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
        index: u32,
    ) -> Result<()> {
        // bounds check before touching the hardware
        device.profile(index)?;
        let mut c18 = C18::new(hidraw);
        c18.begin()?;
        c18.select_and_commit(index)?;
        device.set_active_profile(index)

    }

    // `reload` keeps the trait's no-op default: there is nothing to re-read.
}

/// Unit tests live in `tests/unit/`, compiled in as a child module so they
/// can reach the private helpers. Two levels up: this file is in
/// `src/driver/`.
#[cfg(test)]
#[path = "../../tests/unit/c18.rs"]
mod tests;
