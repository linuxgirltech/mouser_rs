//! A fake device shared by the interface tests, compiled into `dbus` via
//! `#[path]`. Each interface's own tests call its property methods directly:
//! no bus, so they test the bodies, not zbus.

use std::sync::Arc;

use libpipsqueak::test_support::managed_device;
use libpipsqueak::{
    BusType, Button, ButtonAction, ColorDepth, Device, Dpi, Led, LedMode, ModelId, Profile,
    Resolution, ResolutionCaps,
};
use tokio::sync::RwLock;
use zbus::fdo;

use crate::state::SharedDevice;

/// Two profiles. Profile 0: active, unnamed, no angle snapping, three
/// resolutions (a plain one, one that can be disabled, a per-axis one) and
/// two LEDs (one 8-bit, one 1-bit) and two buttons (one takes every action
/// type with macros up to four events, one takes `Button` only). Profile 1:
/// named, angle snapping off.
pub fn device() -> Device {
    let mut device = Device::new(ModelId::new(BusType::Usb, 0x046d, 0xc08b), "fake", "none");
    device.firmware_version = "1.2".to_owned();

    let mut first = Profile::new(0);
    first.is_active = true;
    first.angle_snapping = -1;
    first.report_rate = 1000;
    first.report_rates = vec![500, 1000];

    let mut plain = Resolution::new(0, Dpi::Single(800), vec![400, 800, 1600]);
    plain.is_active = true;
    plain.is_default = true;
    let mut can_disable = Resolution::new(1, Dpi::Single(1600), vec![400, 800, 1600]);
    can_disable.caps = ResolutionCaps {
        separate_xy: false,
        disable: true,
    };
    let mut per_axis = Resolution::new(2, Dpi::Separate { x: 800, y: 400 }, vec![400, 800]);
    per_axis.caps = ResolutionCaps {
        separate_xy: true,
        disable: false,
    };
    first.resolutions = vec![plain, can_disable, per_axis];

    let mut rgb = Led::new(0, vec![0, 1, 3], ColorDepth::Rgb888);
    rgb.mode = LedMode::On;
    rgb.color = libpipsqueak::Color::new(255, 0, 128);
    rgb.brightness = 200;
    rgb.effect_duration = 1000;
    let one_bit = Led::new(1, vec![0, 1], ColorDepth::Rgb111);
    first.leds = vec![rgb, one_bit];

    let mut any = Button::new(0, vec![0, 1, 2, 3, 4]);
    any.action = ButtonAction::Button(1);
    any.macro_length = 4;
    let mut clicks_only = Button::new(1, vec![1]);
    clicks_only.action = ButtonAction::Button(2);
    first.buttons = vec![any, clicks_only];

    let mut second = Profile::new(1);
    second.name = "Work".to_owned();
    second.angle_snapping = 0;
    second.report_rate = 500;
    second.report_rates = vec![500, 1000];

    device.profiles = vec![first, second];
    device
}

pub fn shared() -> SharedDevice {
    Arc::new(RwLock::new(managed_device(device(), None)))
}

pub fn invalid_args<T: std::fmt::Debug>(result: fdo::Result<T>) -> bool {
    matches!(result, Err(fdo::Error::InvalidArgs(_)))
}

pub fn not_supported<T: std::fmt::Debug>(result: fdo::Result<T>) -> bool {
    matches!(result, Err(fdo::Error::NotSupported(_)))
}
