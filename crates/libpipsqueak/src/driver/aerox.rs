//! Protocol from rivalcfg's devices/aerox5.py (WTFPL).

use std::path::PathBuf;
use std::time::Duration;

use crate::descriptor::ReportDescriptor;
use crate::device::{Button, Device, Led, Profile, Resolution};
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult};
use crate::error::{Error, Result};
use crate::hid::{HidInfo, HidrawDevice};
use crate::hid_usage;
use crate::types::{
    ActionType, ButtonAction, Color, ColorDepth, DeviceType, Dpi, LedMode, ModelId, SpecialAction,
};

// ------------------------------------------------------------ capabilities ---

pub const NUM_RESOLUTIONS: usize = 5;
pub const NUM_BUTTONS: usize = 9;
/// Top, middle, bottom.
pub const NUM_LEDS: usize = 3;

pub const REPORT_RATES: [u32; 4] = [125, 250, 500, 1000];

pub const DPI_MIN: u32 = 100;
pub const DPI_MAX: u32 = 18_000;
pub const DPI_STEP: u32 = 100;

// -------------------------------------------------------------------- wire ---

pub const REPORT_LEN: usize = 64;

/// rivalcfg's default between commands.
pub const PACKET_DELAY: Duration = Duration::from_millis(50);

pub const OP_SAVE: u8 = 0x11;
pub const OP_LED_COLOR: u8 = 0x21;
pub const OP_LED_RAINBOW: u8 = 0x22;
pub const OP_LED_BRIGHTNESS: u8 = 0x23;
pub const OP_BUTTONS: u8 = 0x2a;
pub const OP_POLLING: u8 = 0x2b;
pub const OP_DPI: u8 = 0x2d;

/// First page only: interface 0 declares 0xffc1 too.
const CONFIG_USAGE_PAGE: u16 = 0xffc0;

// ----------------------------------------------------------------- buttons ---

const BUTTON_SLOT_LEN: usize = 5;
/// The nine buttons, then wheel up and down.
const BUTTON_SLOTS: usize = NUM_BUTTONS + 2;
pub const BUTTON_PACKET_LEN: usize = 1 + BUTTON_SLOTS * BUTTON_SLOT_LEN;

const WIRE_DISABLED: u8 = 0x00;
const WIRE_DPI_CYCLE: u8 = 0x30;
const WIRE_WHEEL_UP: u8 = 0x31;
const WIRE_WHEEL_DOWN: u8 = 0x32;
const WIRE_KEYBOARD: u8 = 0x51;
const WIRE_CONSUMER: u8 = 0x61;

/// Buttons 7-9 have id 0, so they can't be a target.
const MAX_TARGET_BUTTON: u32 = 6;

/// rivalcfg's media keys: mute, next, play, prev, vol up, vol down.
const CONSUMER_USAGES: [u8; 6] = [0xe2, 0xb5, 0xcd, 0xb6, 0xe9, 0xea];

/// rivalcfg's defaults: 1-5 click, 6 cycles DPI, 7-9 off.
pub const DEFAULT_BUTTONS: [[u8; 2]; NUM_BUTTONS] = [
    [0x01, 0],
    [0x02, 0],
    [0x03, 0],
    [0x04, 0],
    [0x05, 0],
    [WIRE_DPI_CYCLE, 0],
    [WIRE_DISABLED, 0],
    [WIRE_DISABLED, 0],
    [WIRE_DISABLED, 0],
];

// ---------------------------------------------------------------- defaults ---

pub const DEFAULT_DPIS: [u32; NUM_RESOLUTIONS] = [400, 800, 1200, 2400, 3200];

/// Red, lime, blue. Only shown once a zone leaves rainbow.
pub const DEFAULT_COLORS: [Color; NUM_LEDS] = [
    Color::new(0xff, 0x00, 0x00),
    Color::new(0x00, 0xff, 0x00),
    Color::new(0x00, 0x00, 0xff),
];

// ----------------------------------------------------------------- helpers ---

/// Summed like rivalcfg's float range, so 1600 is 0x11, not 0x12.
pub fn dpi_to_byte(dpi: u32) -> Result<u8> {
    if !(DPI_MIN..=DPI_MAX).contains(&dpi) || !dpi.is_multiple_of(DPI_STEP) {
        return Err(Error::invalid(
            "Resolution",
            format!("{dpi} dpi is not {DPI_MIN}-{DPI_MAX} in steps of {DPI_STEP}"),
        ));
    }
    let mut byte = 0.0_f64;
    for _ in 0..(dpi - DPI_MIN) / DPI_STEP {
        byte += 1.2;
    }
    Ok(byte as u8)
}

pub fn polling_byte(hz: u32) -> Result<u8> {
    match hz {
        1000 => Ok(0x01),
        500 => Ok(0x02),
        250 => Ok(0x03),
        125 => Ok(0x04),
        _ => Err(Error::invalid(
            "ReportRate",
            format!("{hz} Hz is not one of {REPORT_RATES:?}"),
        )),
    }
}

/// 0-255 to the device's 0-100.
pub fn brightness_percent(brightness: u32) -> u8 {
    ((brightness.min(Led::MAX_BRIGHTNESS) * 100 + 127) / 255) as u8
}

fn zone_mask(led: u32) -> u8 {
    1 << led
}

// ----------------------------------------------------------------- actions ---

pub fn encode_action(action: &ButtonAction) -> Result<[u8; 2]> {
    match action {
        ButtonAction::None => Ok([WIRE_DISABLED, 0]),
        ButtonAction::Button(n @ 1..=MAX_TARGET_BUTTON) => Ok([*n as u8, 0]),
        ButtonAction::Button(n) => Err(Error::invalid(
            "Mapping",
            format!("the Aerox 5 can send buttons 1-{MAX_TARGET_BUTTON}, not {n}"),
        )),
        ButtonAction::Special(SpecialAction::ResolutionCycleUp) => Ok([WIRE_DPI_CYCLE, 0]),
        ButtonAction::Special(SpecialAction::WheelUp) => Ok([WIRE_WHEEL_UP, 0]),
        ButtonAction::Special(SpecialAction::WheelDown) => Ok([WIRE_WHEEL_DOWN, 0]),
        ButtonAction::Special(_) => Err(Error::Unsupported("that special action on the Aerox 5")),
        ButtonAction::Key(k) => hid_usage::keyboard_from_keycode(*k)
            .map(|usage| [WIRE_KEYBOARD, usage])
            .or_else(|| {
                hid_usage::consumer_from_keycode(*k)
                    .and_then(|usage| u8::try_from(usage).ok())
                    .filter(|usage| CONSUMER_USAGES.contains(usage))
                    .map(|usage| [WIRE_CONSUMER, usage])
            })
            .ok_or(Error::Unsupported("that key on the Aerox 5")),
        ButtonAction::Macro(_) => Err(Error::Unsupported("macros on the Aerox 5")),
        ButtonAction::Unknown => Err(Error::invalid("Mapping", "cannot write an unknown action")),
    }
}

pub fn decode_action(slot: [u8; 2]) -> ButtonAction {
    match slot {
        [WIRE_DISABLED, _] => ButtonAction::None,
        [n @ 1..=6, _] => ButtonAction::Button(u32::from(n)),
        [WIRE_DPI_CYCLE, _] => ButtonAction::Special(SpecialAction::ResolutionCycleUp),
        [WIRE_WHEEL_UP, _] => ButtonAction::Special(SpecialAction::WheelUp),
        [WIRE_WHEEL_DOWN, _] => ButtonAction::Special(SpecialAction::WheelDown),
        [WIRE_KEYBOARD, usage] => {
            hid_usage::keycode_from_keyboard(usage).map_or(ButtonAction::Unknown, ButtonAction::Key)
        }
        [WIRE_CONSUMER, usage] => hid_usage::keycode_from_consumer(u16::from(usage))
            .map_or(ButtonAction::Unknown, ButtonAction::Key),
        _ => ButtonAction::Unknown,
    }
}

// ----------------------------------------------------------------- packets ---

/// Disabled resolutions are left out; the device only takes a count.
pub fn dpi_packet(resolutions: &[Resolution]) -> Result<Vec<u8>> {
    let enabled: Vec<&Resolution> = resolutions.iter().filter(|r| !r.is_disabled).collect();
    if enabled.is_empty() {
        return Err(Error::invalid(
            "Resolution",
            "at least one must stay enabled",
        ));
    }
    let selected = enabled
        .iter()
        .position(|r| r.is_active)
        .ok_or_else(|| Error::invalid("Resolution", "the active resolution is disabled"))?;

    let mut packet = vec![OP_DPI, enabled.len() as u8, selected as u8];
    for res in enabled {
        packet.push(dpi_to_byte(res.dpi.x())?);
    }
    Ok(packet)
}

pub fn button_packet(buttons: &[Button]) -> Result<[u8; BUTTON_PACKET_LEN]> {
    let mut packet = [0u8; BUTTON_PACKET_LEN];
    packet[0] = OP_BUTTONS;
    let slots = packet[1..].as_chunks_mut::<BUTTON_SLOT_LEN>().0;
    for button in buttons {
        let i = button.index as usize;
        if i >= NUM_BUTTONS {
            return Err(Error::NoSuchIndex {
                kind: "button",
                index: button.index,
            });
        }
        slots[i][..2].copy_from_slice(&encode_action(&button.action)?);
    }
    slots[NUM_BUTTONS][0] = WIRE_WHEEL_UP;
    slots[NUM_BUTTONS + 1][0] = WIRE_WHEEL_DOWN;
    Ok(packet)
}

/// `21 <mask>`, then 3 bytes per zone up to this one.
pub fn color_packet(led: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut packet = vec![OP_LED_COLOR, zone_mask(led)];
    packet.resize(2 + 3 * led as usize, 0);
    packet.extend_from_slice(&rgb);
    packet
}

/// Brightness is global, so LED 0's wins.
pub fn led_packets(leds: &[Led]) -> Vec<Vec<u8>> {
    let brightness = leds.first().map_or(0, |led| led.brightness);
    let mut packets = vec![vec![OP_LED_BRIGHTNESS, brightness_percent(brightness)]];

    let rainbow = leds
        .iter()
        .filter(|led| led.mode == LedMode::Cycle)
        .fold(0, |mask, led| mask | zone_mask(led.index));
    if rainbow != 0 {
        packets.push(vec![OP_LED_RAINBOW, rainbow]);
    }

    for led in leds.iter().filter(|led| led.mode != LedMode::Cycle) {
        let rgb = match led.mode {
            LedMode::On => [led.color.red, led.color.green, led.color.blue].map(|c| c as u8),
            _ => [0; 3],
        };
        packets.push(color_packet(led.index, rgb));
    }
    packets
}

/// Built in full before anything is sent.
pub fn commit_packets(profile: &Profile) -> Result<Vec<Vec<u8>>> {
    let mut packets = Vec::new();
    if profile.is_dirty || profile.resolutions.iter().any(|r| r.is_dirty) {
        packets.push(dpi_packet(&profile.resolutions)?);
    }
    if profile.is_dirty {
        packets.push(vec![OP_POLLING, polling_byte(profile.report_rate)?]);
    }
    if profile.buttons.iter().any(|b| b.is_dirty) {
        packets.push(button_packet(&profile.buttons)?.to_vec());
    }
    if profile.leds.iter().any(|l| l.is_dirty) {
        packets.extend(led_packets(&profile.leds));
    }
    packets.push(vec![OP_SAVE, 0x00]);
    Ok(packets)
}

// ------------------------------------------------------------ conversation ---

pub struct Aerox<'a> {
    pub hidraw: &'a mut HidrawDevice,
    pub delay: Duration,
}

impl<'a> Aerox<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice, delay: Duration) -> Self {
        Self { hidraw, delay }
    }

    pub fn is_config_node(descriptor: &ReportDescriptor) -> bool {
        descriptor.usage_pages().first() == Some(&CONFIG_USAGE_PAGE) && descriptor.is_unnumbered()
    }

    /// Padded to 64 behind a dummy 0x00. rivalcfg sends them short.
    pub fn send(&mut self, command: &[u8]) -> Result<()> {
        if command.is_empty() || command.len() > REPORT_LEN {
            return Err(Error::Commit(format!(
                "a {}-byte command doesn't fit a {REPORT_LEN}-byte report",
                command.len()
            )));
        }
        let mut report = [0u8; REPORT_LEN + 1];
        report[1..=command.len()].copy_from_slice(command);
        let written = self.hidraw.write_output_report(&report)?;
        if written != report.len() {
            return Err(Error::Commit(format!(
                "opcode {:#04x}: wrote {written} of {} bytes",
                command[0],
                report.len()
            )));
        }
        std::thread::sleep(self.delay);
        Ok(())
    }
}

// ------------------------------------------------------------------ driver ---

pub struct AeroxDriver;

impl Driver for AeroxDriver {
    fn id(&self) -> &'static str {
        "aerox"
    }

    /// Starts from rivalcfg's defaults.
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        let descriptor = ReportDescriptor::parse(&ctx.hidraw.report_descriptor()?)?;
        if !Aerox::is_config_node(&descriptor) {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        }
        let device = factory_device(
            &ctx.entry.name,
            ctx.entry.device_type,
            ctx.hidraw.info(),
            ctx.hidraw.path().to_path_buf(),
        );
        Ok(ProbeResult {
            device,
            backend: Box::new(AeroxBackend::default()),
        })
    }
}

pub fn factory_device(
    name: &str,
    device_type: DeviceType,
    info: &HidInfo,
    devnode: PathBuf,
) -> Device {
    let mut device = Device::new(
        ModelId::new(info.bus, info.vendor, info.product),
        name,
        "aerox",
    );
    device.device_type = device_type;
    device.devnode = Some(devnode);

    let mut profile = Profile::new(0);
    profile.is_active = true;
    profile.report_rate = 1000;
    profile.report_rates = REPORT_RATES.to_vec();

    let dpis: Vec<u32> = (DPI_MIN..=DPI_MAX).step_by(DPI_STEP as usize).collect();
    for (i, &dpi) in DEFAULT_DPIS.iter().enumerate() {
        let mut res = Resolution::new(i as u32, Dpi::Single(dpi), dpis.clone());
        res.caps.disable = true;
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
    for (i, &slot) in DEFAULT_BUTTONS.iter().enumerate() {
        let mut button = Button::new(i as u32, action_types.clone());
        button.action = decode_action(slot);
        profile.buttons.push(button);
    }

    let modes = [LedMode::Off, LedMode::On, LedMode::Cycle]
        .map(|m| m as u32)
        .to_vec();
    for (i, &color) in DEFAULT_COLORS.iter().enumerate() {
        let mut led = Led::new(i as u32, modes.clone(), ColorDepth::Rgb888);
        led.mode = LedMode::Cycle;
        led.color = color;
        led.brightness = Led::MAX_BRIGHTNESS;
        profile.leds.push(led);
    }

    device.profiles.push(profile);
    device
}

/// No readback, so the `Device` is the only record.
pub struct AeroxBackend {
    pub delay: Duration,
}

impl Default for AeroxBackend {
    fn default() -> Self {
        Self {
            delay: PACKET_DELAY,
        }
    }
}

impl DeviceBackend for AeroxBackend {
    fn commit(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        let Some(profile) = device.profiles.first() else {
            return Ok(());
        };
        if !profile.has_changes() {
            return Ok(());
        }
        let packets = commit_packets(profile)?;
        let mut aerox = Aerox::new(hidraw, self.delay);
        for packet in &packets {
            aerox.send(packet)?;
        }
        device.clear_dirty();
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/aerox.rs"]
mod tests;
