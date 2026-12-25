//! Value types shared by the device model, drivers and D-Bus layer.
//! Discriminants are D-Bus wire values; see `docs/dbus-api.md`.

use std::fmt;
use std::str::FromStr;

use crate::error::{Error, Result};

/// Transport a device is attached over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BusType {
    Usb,
    Bluetooth,
    Unknown,
}

impl BusType {
    /// The token used in `DeviceMatch=` lines and in `Device.Model` strings.
    pub fn from_token(token: &str) -> Self {
        match token {
            "usb" => BusType::Usb,
            "bluetooth" => BusType::Bluetooth,
            _ => BusType::Unknown,
        }
    }

    pub fn as_token(self) -> &'static str {
        match self {
            BusType::Usb => "usb",
            BusType::Bluetooth => "bluetooth",
            BusType::Unknown => "unknown",
        }
    }

    /// From `hidraw_devinfo.bustype`: `BUS_USB` 0x03, `BUS_BLUETOOTH` 0x05.
    pub fn from_hid_bus(bustype: u32) -> Self {
        match bustype {
            0x03 => BusType::Usb,
            0x05 => BusType::Bluetooth,
            _ => BusType::Unknown,
        }
    }
}

/// `Device.Model`, e.g. `usb:046d:c08b:0`, or `unknown`. IDs of 0 are legal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelId {
    pub bus: BusType,
    pub vendor: u16,
    pub product: u16,
    /// Bump when a vendor reuses IDs; a different version is a different device.
    pub version: u32,
}

impl ModelId {
    pub const fn new(bus: BusType, vendor: u16, product: u16) -> Self {
        Self {
            bus,
            vendor,
            product,
            version: 0,
        }
    }

    pub const fn unknown() -> Self {
        Self {
            bus: BusType::Unknown,
            vendor: 0,
            product: 0,
            version: 0,
        }
    }
}

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `unknown`, or bus:vendor:product:version (hex, hex, decimal)
        if self.bus == BusType::Unknown {
            return f.write_str("unknown");
        }
        write!(
            f,
            "{}:{:04x}:{:04x}:{}",
            self.bus.as_token(),
            self.vendor,
            self.product,
            self.version
        )
    }
}

/// `DeviceType=` in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceType {
    Other = 1,
    #[default]
    Mouse = 2,
    Keyboard = 3,
}

impl FromStr for DeviceType {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "mouse" => Ok(DeviceType::Mouse),
            "keyboard" => Ok(DeviceType::Keyboard),
            "other" => Ok(DeviceType::Other),
            other => Err(Error::invalid("DeviceType", format!("unknown `{other}`"))),
        }
    }
}

/// Bits of `Resolution.Capabilities`, exported as an `au` of the set bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResolutionCaps {
    /// X and Y dpi can be set independently.
    pub separate_xy: bool,
    /// Resolutions can be disabled in general; a given one (say the active one) may still refuse.
    pub disable: bool,
}

impl ResolutionCaps {
    pub const SEPARATE_XY: u32 = 1;
    pub const DISABLE: u32 = 2;

    /// Render as the `au` array `Resolution.Capabilities` exports.
    pub fn to_wire(self) -> Vec<u32> {
        let mut vals = Vec::new();

        if self.separate_xy {
            vals.push(Self::SEPARATE_XY);
        }

        if self.disable {
            vals.push(Self::DISABLE);
        }

        vals
    }
}

/// `Resolution.Resolution`: `Single` is `u`, `Separate` is `(uu)`. Clients can't switch shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dpi {
    Single(u32),
    Separate { x: u32, y: u32 },
}

impl Dpi {
    pub fn x(self) -> u32 {
        match self {
            Dpi::Single(x) => x,
            Dpi::Separate { x, .. } => x,
        }
    }

    pub fn y(self) -> u32 {
        match self {
            Dpi::Single(y) => y,
            Dpi::Separate { y, .. } => y,
        }
    }

    /// Same variant. [`crate::Resolution::set_dpi`] checks this before a write.
    pub fn same_shape(self, other: Dpi) -> bool {
        matches!(
            (self, other),
            (Dpi::Single(_), Dpi::Single(_)) | (Dpi::Separate { .. }, Dpi::Separate { .. })
        )
    }
}

/// `Button.ActionTypes` wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ActionType {
    None = 0,
    Button = 1,
    Special = 2,
    Key = 3,
    Macro = 4,
    Unknown = 1000,
}

impl ActionType {
    /// Unrecognised values become `Unknown`, as the API requires.
    pub fn from_wire(value: u32) -> Self {
        match value {
            0 => ActionType::None,
            1 => ActionType::Button,
            2 => ActionType::Special,
            3 => ActionType::Key,
            4 => ActionType::Macro,
            _ => ActionType::Unknown,
        }
    }
}

/// Special button functions. All values are based at `1 << 30`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SpecialAction {
    Unknown = 0x4000_0000,
    DoubleClick = 0x4000_0001,
    WheelLeft = 0x4000_0002,
    WheelRight = 0x4000_0003,
    WheelUp = 0x4000_0004,
    WheelDown = 0x4000_0005,
    RatchetModeSwitch = 0x4000_0006,
    ResolutionCycleUp = 0x4000_0007,
    ResolutionCycleDown = 0x4000_0008,
    ResolutionUp = 0x4000_0009,
    ResolutionDown = 0x4000_000a,
    ResolutionAlternate = 0x4000_000b,
    ResolutionDefault = 0x4000_000c,
    ProfileCycleUp = 0x4000_000d,
    ProfileCycleDown = 0x4000_000e,
    ProfileUp = 0x4000_000f,
    ProfileDown = 0x4000_0010,
    SecondMode = 0x4000_0011,
    BatteryLevel = 0x4000_0012,
}

impl SpecialAction {
    pub const BASE: u32 = 0x4000_0000;

    /// `None` for a value this build does not know.
    pub fn from_wire(value: u32) -> Option<Self> {
        use SpecialAction::*;
        Some(match value {
            0x4000_0000 => Unknown,
            0x4000_0001 => DoubleClick,
            0x4000_0002 => WheelLeft,
            0x4000_0003 => WheelRight,
            0x4000_0004 => WheelUp,
            0x4000_0005 => WheelDown,
            0x4000_0006 => RatchetModeSwitch,
            0x4000_0007 => ResolutionCycleUp,
            0x4000_0008 => ResolutionCycleDown,
            0x4000_0009 => ResolutionUp,
            0x4000_000a => ResolutionDown,
            0x4000_000b => ResolutionAlternate,
            0x4000_000c => ResolutionDefault,
            0x4000_000d => ProfileCycleUp,
            0x4000_000e => ProfileCycleDown,
            0x4000_000f => ProfileUp,
            0x4000_0010 => ProfileDown,
            0x4000_0011 => SecondMode,
            0x4000_0012 => BatteryLevel,
            _ => return None,
        })
    }
}

/// A press or release. In `Button.Mapping` as `(type, keycode)`: 0 release, 1 press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacroEvent {
    pub pressed: bool,
    /// An evdev `KEY_*` code.
    pub keycode: u32,
}

impl MacroEvent {
    pub fn press(keycode: u32) -> Self {
        Self {
            pressed: true,
            keycode,
        }
    }

    pub fn release(keycode: u32) -> Self {
        Self {
            pressed: false,
            keycode,
        }
    }

    pub fn to_wire(self) -> (u32, u32) {
        (u32::from(self.pressed), self.keycode)
    }

    pub fn from_wire(kind: u32, keycode: u32) -> Self {
        Self {
            pressed: kind == 1,
            keycode,
        }
    }
}

/// The action bound to a button: `Button.Mapping` `(uv)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ButtonAction {
    /// Nothing bound. Variant is `u` of value 0.
    #[default]
    None,
    /// A logical button number. Variant is `u`.
    Button(u32),
    /// A special function. Variant is `u`.
    Special(SpecialAction),
    /// A single evdev keycode. Variant is `u`.
    Key(u32),
    /// A key sequence. Variant is `a(uu)`.
    Macro(Vec<MacroEvent>),
    /// The device reported something undecodable. Variant is `u` of value 0.
    Unknown,
}

impl ButtonAction {
    pub fn action_type(&self) -> ActionType {
        match self {
            ButtonAction::None => ActionType::None,
            ButtonAction::Button(_) => ActionType::Button,
            ButtonAction::Key(_) => ActionType::Key,
            ButtonAction::Macro(_) => ActionType::Macro,
            ButtonAction::Special(_) => ActionType::Special,
            ButtonAction::Unknown => ActionType::Unknown,
        }
    }
}

/// `Led.Modes` wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum LedMode {
    #[default]
    Off = 0,
    /// Constant brightness.
    On = 1,
    /// Cycles through a set of colours. Ignores `Led.Color`.
    Cycle = 2,
    Breathing = 3,
}

impl LedMode {
    pub fn from_wire(value: u32) -> Option<Self> {
        Some(match value {
            0 => LedMode::Off,
            1 => LedMode::On,
            2 => LedMode::Cycle,
            3 => LedMode::Breathing,
            _ => return None,
        })
    }
}

/// `Led.ColorDepth` wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum ColorDepth {
    /// 0 bits per colour: no colour control.
    Monochrome = 0,
    #[default]
    Rgb888 = 1,
    Rgb111 = 2,
}

impl ColorDepth {
    /// Largest value one channel can take at this depth.
    pub fn max_channel(self) -> u32 {
        match self {
            ColorDepth::Monochrome => 0,
            ColorDepth::Rgb888 => 255,
            ColorDepth::Rgb111 => 1,
        }
    }

    pub fn from_wire(value: u32) -> Option<Self> {
        Some(match value {
            0 => ColorDepth::Monochrome,
            1 => ColorDepth::Rgb888,
            2 => ColorDepth::Rgb111,
            _ => return None,
        })
    }
}

/// `Led.Color`, exported as the `(uuu)` RGB triplet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color {
    pub red: u32,
    pub green: u32,
    pub blue: u32,
}

impl Color {
    pub const fn new(red: u32, green: u32, blue: u32) -> Self {
        Self { red, green, blue }
    }

    /// Reject a colour with any channel above `depth.max_channel()`.
    pub fn validate(self, depth: ColorDepth) -> Result<()> {
        let max = depth.max_channel();

        for (name, value) in [
            ("red", self.red),
            ("green", self.green),
            ("blue", self.blue),
        ] {
            if value > max {
                return Err(Error::invalid(
                    "Color",
                    format!("`{name}` channel `{value}` exceeds maximum `{max}`"),
                ));
            }
        }
        Ok(())
    }

    pub fn to_wire(self) -> (u32, u32, u32) {
        (self.red, self.green, self.blue)
    }
}

/// Unit tests live in `tests/unit/`.
#[cfg(test)]
#[path = "../tests/unit/types.rs"]
mod tests;
