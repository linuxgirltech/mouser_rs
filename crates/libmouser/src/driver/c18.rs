//! Ported from libratbag PR #1877 (driver-c18.c), MIT, © 2026 Padre Adamo.
//!
//! Macros aren't ported; their constants are here for when they are.

use std::time::Duration;

use crate::descriptor::ReportDescriptor;
use crate::device::{Button, Device, Led, Profile, Resolution};
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;
use crate::hid_usage;
use crate::types::{ButtonAction, ColorDepth, Dpi, ModelId, SpecialAction};
use crate::{ActionType, LedMode};

// ------------------------------------------------------------ capabilities ---

pub const NUM_PROFILES: usize = 2;
pub const NUM_BUTTONS: usize = 11;

pub const NUM_RESOLUTIONS: usize = 5;
pub const NUM_LEDS: usize = 1;

pub const MAX_MACRO_KEYS: usize = 96;

pub const MACRO_ID_BASE: u8 = 0x10;

pub const REPORT_RATES: [u32; 4] = [125, 250, 500, 1000];

// -------------------------------------------------------------------- wire ---

pub const COMMAND_LEN: usize = 8;

pub const PAYLOAD_LEN: usize = 64;

/// Always sent as 01 88 00 00 00 00 00 76.
pub const OP_BEGIN: u8 = 0x01;

/// Selects the profile and applies everything since begin. Not a handshake.
pub const OP_SELECT_COMMIT: u8 = 0x02;

pub const OP_SET_POLLING: u8 = 0x03;

pub const OP_SET_DPI_STAGE: u8 = 0x04;

/// The config table: DPI stages and LED in one payload.
pub const OP_PREPARE_TABLE: u8 = 0x0c;

pub const OP_PREPARE_BUTTON_TABLE: u8 = 0x0d;

/// b1 is the macro ID here, not a profile.
pub const OP_PREPARE_EXT_DATA: u8 = 0x0f;

/// Always 0x88. Meaning unknown.
pub const BEGIN_ARG: u8 = 0x88;

pub const PREPARE_ARG: u8 = 0x80;

/// The device drops commands sent faster than this.
pub const PACKET_DELAY: Duration = Duration::from_millis(20);

/// Macro payloads take longer to land than tables.
pub const MACRO_SETTLE: Duration = Duration::from_millis(200);

// --------------------------------------------------------------------- dpi ---

pub const DPI_MIN: u32 = 200;
pub const DPI_MAX: u32 = 10_000;
pub const DPI_STEP: u32 = 100;

/// Captured from the vendor software. Not linear, so interpolate between points.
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

/// Decoded: LED mode 7-9, DPI 20-24 and 28-32, LED tail 40-63. Copy the rest, don't rebuild it.
pub const DPI_DEFAULT: [[u8; PAYLOAD_LEN]; NUM_PROFILES] = [
    [
        0x0f, 0x00, 0x1e, 0x0a, 0x19, 0x19, 0x05, 0x04, 0x06, 0x10, 0x64, 0x64, 0x01, 0xc0, 0xf0,
        0x03, 0x01, 0x01, 0x19, 0x19, 0x22, 0x39, 0x5c, 0xd0, 0xf3, 0x5c, 0x73, 0x00, 0x22, 0x39,
        0x5c, 0xd0, 0xf3, 0x5c, 0x73, 0x00, 0x1f, 0xff, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00, 0x31,
        0x00, 0x00, 0x00, 0x31, 0x31, 0x31, 0x00, 0x31, 0x00, 0x31, 0x00, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31,
    ],
    [
        0x0f, 0x00, 0x1e, 0x0a, 0x19, 0x19, 0x05, 0x01, 0x01, 0x03, 0x64, 0x64, 0x01, 0xc0, 0xf0,
        0x03, 0x01, 0x01, 0x19, 0x19, 0x22, 0x39, 0x5c, 0xd0, 0xf3, 0x5c, 0x73, 0x00, 0x22, 0x39,
        0x5c, 0xd0, 0xf3, 0x5c, 0x73, 0x00, 0x1f, 0xff, 0x00, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00,
        0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00, 0x31, 0x00, 0x00,
        0x31, 0x00, 0x00, 0x31,
    ],
];

/// Bytes 28-31 and 48-63 are a fixed trailer.
pub const BUTTON_DEFAULT: [u8; PAYLOAD_LEN] = [
    0x01, 0x00, 0xf0, 0x00, 0x01, 0x00, 0xf1, 0x00, 0x01, 0x00, 0xf2, 0x00, 0x01, 0x00, 0xf4, 0x00,
    0x01, 0x00, 0xf3, 0x00, 0x07, 0x00, 0x03, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x1a, 0x00, 0x00, 0x00, 0x16, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x07, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02, 0x00,
];

/// X and Y always get the same value. The sensor can't do per-axis DPI (tested on hardware).
pub const DPI_STAGE_OFFSETS: [(usize, usize); NUM_RESOLUTIONS] =
    [(20, 28), (21, 29), (22, 30), (23, 31), (24, 32)];

pub const LED_EFFECT_TAIL: [u8; 24] = [
    0x31, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00, 0x31, 0x31, 0x31, 0x00, 0x31, 0x00, 0x31, 0x00,
    0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
];

/// Right after the 19 19 05 marker. Upstream searches for it, but it's always at byte 4.
const LED_MODE_AT: usize = 7;

const LED_TAIL_AT: usize = 40;

/// Button 11 sits between 6 and 7.
const BUTTON_SLOT_OFFSETS: [usize; NUM_BUTTONS] = [0, 4, 8, 12, 16, 20, 32, 36, 40, 44, 24];

/// Compare exactly: the keyboard interface's vendor page is 0xff01.
const CONFIG_USAGE_PAGE: u16 = 0xff00;

const SPECIAL_ACTIONS: [(RawAction, SpecialAction); 7] = [
    (
        RawAction {
            kind: 0x0007,
            value: 0x0001,
        },
        SpecialAction::ResolutionUp,
    ),
    (
        RawAction {
            kind: 0x0007,
            value: 0x0002,
        },
        SpecialAction::ResolutionDown,
    ),
    (
        RawAction {
            kind: 0x0007,
            value: 0x0003,
        },
        SpecialAction::ResolutionCycleUp,
    ),
    (
        RawAction {
            kind: 0x0008,
            value: 0x0001,
        },
        SpecialAction::ProfileUp,
    ),
    (
        RawAction {
            kind: 0x0008,
            value: 0x0002,
        },
        SpecialAction::ProfileDown,
    ),
    (
        RawAction {
            kind: 0x0008,
            value: 0x0003,
        },
        SpecialAction::ProfileCycleUp,
    ),
    // Delay 50 ms, twice: the factory double-click.
    (
        RawAction {
            kind: 0xf00a,
            value: 0x0232,
        },
        SpecialAction::DoubleClick,
    ),
];

// ----------------------------------------------------------------- helpers ---

fn checksum(bytes: &[u8; COMMAND_LEN - 1]) -> u8 {
    let sum = bytes.iter().copied().fold(0u8, u8::wrapping_add);
    0xFF - sum
}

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

/// Snaps to the nearest table point. Presentable, not exact.
fn dpi_from_byte(byte: u8) -> u32 {
    DPI_CALIBRATION
        .iter()
        .min_by_key(|(_, b)| b.abs_diff(byte))
        .map(|(dpi, _)| *dpi)
        .expect("DPI_CALIBRATION is never empty")
}

/// The device silently ignores a bad interval, so reject it here.
fn polling_interval(hz: u32) -> Result<u8> {
    let report_rates = self::REPORT_RATES;
    if !report_rates.contains(&hz) {
        return Err(Error::invalid(
            "ReportRate",
            format!("{hz} Hz is not one of {report_rates:?}"),
        ));
    }
    Ok((1000 / hz) as u8)
}

/// 1-based on the wire. The device doesn't bounds-check; profile 3 corrupts something.
fn wire_profile(index: u32) -> Result<u8> {
    let profiles = self::NUM_PROFILES as u32;
    if index >= profiles {
        return Err(Error::NoSuchIndex {
            kind: "profile",
            index,
        });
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

fn effect_speed(ms: u32, fast: u8, mid: u8, slow: u8) -> u8 {
    match ms {
        1..400 => fast,
        0 | 400..800 => mid,
        _ => slow,
    }
}

fn fill_tail(config: &mut [u8; PAYLOAD_LEN], rgb: [u8; 3]) {
    for triplet in config[LED_TAIL_AT..].as_chunks_mut::<3>().0 {
        triplet.copy_from_slice(&rgb);
    }
}

fn patched_led(config: &mut [u8; PAYLOAD_LEN], led: &Led) {
    let (tier, on) = brightness_tier(led.brightness);
    // Each channel is on or off; the device has one level per tier
    let rgb = [led.color.red, led.color.green, led.color.blue]
        .map(|color| if color > 0 { on } else { 0 });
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
            [
                0x02,
                effect_speed(led.effect_duration, 0x04, 0x08, 0x0c),
                0x0a,
            ]
        }
        LedMode::Cycle => {
            config[LED_TAIL_AT..].copy_from_slice(&LED_EFFECT_TAIL);
            [
                0x06,
                effect_speed(led.effect_duration, 0x3c, 0x5f, 0x78),
                0x0a,
            ]
        }
    };
    config[LED_MODE_AT..LED_MODE_AT + 3].copy_from_slice(&mode_bytes);
}

//--------------------------------------------------------------- raw action --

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
        (0x0000, v) => u8::try_from(v)
            .ok()
            .and_then(hid_usage::keycode_from_keyboard)
            .map(ButtonAction::Key)
            .unwrap_or(ButtonAction::Unknown),
        (0x0003, v) => hid_usage::keycode_from_consumer(v)
            .map(ButtonAction::Key)
            .unwrap_or(ButtonAction::Unknown),
        (0x0001, v @ 0x00f0..=0x00f4) => ButtonAction::Button(u32::from(v - 0x00ef)),
        _ => SPECIAL_ACTIONS
            .iter()
            .find(|(r, _)| *r == raw)
            .map_or(ButtonAction::Unknown, |&(_, special)| {
                ButtonAction::Special(special)
            }),
    }
}

fn encode_action(action: &ButtonAction) -> Result<RawAction> {
    match action {
        ButtonAction::None => Ok(RawAction { kind: 0, value: 0 }),
        ButtonAction::Button(n @ 1..=5) => Ok(RawAction {
            kind: 0x0001,
            value: 0x00ef + *n as u16,
        }),
        ButtonAction::Button(n) => Err(Error::invalid(
            "Mapping",
            format!("the C18 has native clicks for buttons 1-5, not {n}"),
        )),
        ButtonAction::Special(special) => SPECIAL_ACTIONS
            .iter()
            .find(|(_, s)| s == special)
            .map(|&(raw, _)| raw)
            .ok_or(Error::Unsupported("that special action on the C18")),
        ButtonAction::Key(k) => hid_usage::keyboard_from_keycode(*k)
            .map(|usage| RawAction {
                kind: 0x0000,
                value: u16::from(usage),
            })
            .or_else(|| {
                hid_usage::consumer_from_keycode(*k).map(|usage| RawAction {
                    kind: 0x0003,
                    value: usage,
                })
            })
            .ok_or(Error::Unsupported("that key on the C18")),
        ButtonAction::Macro(_) => Err(Error::Unsupported("C18 macro bindings (not ported yet)")),
        ButtonAction::Unknown => Err(Error::invalid("Mapping", "cannot write an unknown action")),
    }
}

// ----------------------------------------------------------------- command ---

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

    pub const fn begin() -> Self {
        Self::new(OP_BEGIN, BEGIN_ARG, 0x00)
    }

    pub fn to_bytes(&self) -> [u8; COMMAND_LEN] {
        let head = [self.opcode, self.b1, self.b2, 0, 0, 0, 0];
        let mut bytes = [0u8; COMMAND_LEN];
        bytes[..COMMAND_LEN - 1].copy_from_slice(&head);
        bytes[COMMAND_LEN - 1] = checksum(&head);
        bytes
    }
}

// ------------------------------------------------------------ conversation ---

pub struct C18<'a> {
    pub hidraw: &'a mut HidrawDevice,
}

impl<'a> C18<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice) -> Self {
        Self { hidraw }
    }

    /// All three nodes share vid/pid. Writing to the wrong one gets EPIPE.
    pub fn speaks_c18(hidraw: &HidrawDevice) -> Result<bool> {
        let descriptor = ReportDescriptor::parse(&hidraw.report_descriptor()?)?;
        Ok(descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.is_unnumbered())
    }

    /// Feature report, unnumbered: byte 0 is the opcode. A leading 0x00 gets EPIPE.
    pub fn send_command(&mut self, command: Command) -> Result<()> {
        let bytes = command.to_bytes();
        let written = self.hidraw.set_feature_report(&bytes)?;
        if written != COMMAND_LEN {
            return Err(Error::Commit(format!(
                "opcode {:#04x}: write {written} of {COMMAND_LEN} bytes",
                command.opcode
            )));
        }
        std::thread::sleep(PACKET_DELAY);
        Ok(())
    }

    /// hidraw strips byte 0 only if it's 0x00, so without the dummy a payload starting with 0x00 loses a byte.
    pub fn write_payload(&mut self, payload: &[u8; PAYLOAD_LEN]) -> Result<()> {
        // 65 bytes: a dummy 0x00 for the kernel to strip, then the real payload
        let mut report = [0u8; PAYLOAD_LEN + 1];
        report[1..].copy_from_slice(payload);
        let written = self.hidraw.write_output_report(&report)?;
        if written != report.len() {
            return Err(Error::Commit(format!(
                "payload: wrote {written} of {} bytes ",
                report.len()
            )));
        }
        std::thread::sleep(PACKET_DELAY);
        Ok(())
    }

    pub fn begin(&mut self) -> Result<()> {
        self.send_command(Command::begin())
    }

    pub fn select_and_commit(&mut self, index: u32) -> Result<()> {
        let profile = wire_profile(index)?;
        self.send_command(Command::new(OP_SELECT_COMMIT, profile, 0x00))
    }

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

pub struct C18Driver;

impl Driver for C18Driver {
    fn id(&self) -> &'static str {
        "c18"
    }

    /// No readback, so the device is built from the factory tables.
    /// Upstream retries 10 times at 300 ms because the node isn't ready at once. We don't yet.
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        if !C18::speaks_c18(ctx.hidraw)? {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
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

            let action_types = [
                ActionType::None,
                ActionType::Button,
                ActionType::Key,
                ActionType::Special,
            ]
            .map(|t| t as u32)
            .to_vec();
            for i in 0..NUM_BUTTONS {
                let mut button = Button::new(i as u32, action_types.clone());
                button.action = decode_action(read_slot(&backend.button_table[p], i));
                profile.buttons.push(button);
            }
            for i in 0..NUM_LEDS {
                let modes = [
                    LedMode::Off,
                    LedMode::On,
                    LedMode::Breathing,
                    LedMode::Cycle,
                ]
                .map(|m| m as u32)
                .to_vec();
                profile
                    .leds
                    .push(Led::new(i as u32, modes, ColorDepth::Rgb888));
            }

            device.profiles.push(profile);
        }

        Ok(ProbeResult {
            device,
            backend: Box::new(backend),
        })
    }
}

/// The device can't be read back, so these tables are our record of it. Rate, active stage and active profile aren't kept.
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
    /// Only dirty tables, each one is three 20 ms packets. Polling, stage and select go every time.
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
        device.clear_dirty();
        Ok(())
    }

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
}

#[cfg(test)]
#[path = "../../tests/unit/c18.rs"]
mod tests;
