//! Logitech HID++ 2.0. Reference: <https://lekensteyn.nl/files/logitech/>
//!
//! `[report_id, device_index, feature_index, function|swid, ..params]`, padded.
//! Short is report `0x10` (7 bytes), long is `0x11` (20 bytes). Bluetooth LE
//! nodes have only the long one; see [`Hidpp20::long_only`].
//!
//! The software ID must be non-zero; zero marks unsolicited notifications.
//! `feature_index` `0xff` in a reply is the device's own error
//! ([`Error::Hidpp`]); `0x8f` is a HID++ 1.0 error from a receiver answering
//! for it ([`Error::Hidpp10`]).
//! `device_index` is `0xff` wired or Bluetooth, `0x01`..`0x06` behind a
//! receiver. A Unifying mouse's own node (hid-logitech-dj) answers from its
//! slot whatever index went out.
//!
//! Features are addressed by per-device index. Ask the root feature (index 0,
//! function 0) for an ID's index; 0 back means unsupported.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use crate::DeviceType::{Keyboard, Mouse, Other};
use crate::descriptor::ReportDescriptor;
use crate::device::{Device, Profile};
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult, Unlisted};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;
use crate::types::DeviceType;
use crate::{
    ActionType, Button, ButtonAction, Color, ColorDepth, Dpi, Led, LedMode, MacroEvent, ModelId,
    Resolution, SpecialAction, hid_usage,
};

pub const REPORT_ID_SHORT: u8 = 0x10;
pub const REPORT_ID_LONG: u8 = 0x11;

pub const SHORT_LEN: usize = 7;
pub const LONG_LEN: usize = 20;

/// Wired USB and Bluetooth; receivers use 0x01 to 0x06. Also what a node
/// with no known slot is pinged at: a dj child answers from its slot, and
/// [`Hidpp20::wake`] keeps that.
pub const DEVICE_INDEX_WIRED: u8 = 0xff;

/// Feature IDs a mouse driver needs first.
pub const FEATURE_ROOT: u16 = 0x0000;
/// `IFeatureSet`: how many features, and which.
pub const FEATURE_FEATURE_SET: u16 = 0x0001;
/// `DeviceInfo`: firmware version strings.
pub const FEATURE_DEVICE_FW_VERSION: u16 = 0x0003;
/// `DeviceName`: what the device calls itself, and what kind it is.
pub const FEATURE_DEVICE_NAME: u16 = 0x0005;
pub const FEATURE_ADJUSTABLE_DPI: u16 = 0x2201;
pub const FEATURE_REPORT_RATE: u16 = 0x8060;
pub const FEATURE_COLOR_LED_EFFECTS: u16 = 0x8070;
/// The G903's LED feature, where the G502 has 0x8070. Only its presence is
/// used: the effects themselves are read from the profile sector.
pub const FEATURE_RGB_EFFECTS: u16 = 0x8071;
pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;
/// Buttons on a mouse without onboard memory: what each control is and
/// whether it's been remapped.
pub const FEATURE_REPROG_CONTROLS_V4: u16 = 0x1b04;

/// The HID++ collection's usage page. Compare exactly.
const CONFIG_USAGE_PAGE: u16 = 0xff00;
/// Bluetooth LE nodes carry HID++ here, long reports only.
const BLE_CONFIG_USAGE_PAGE: u16 = 0xff43;

// --------------------------------------------------- 0x0005 DeviceName ---
//
// The two things a `.device` file says that probing can't otherwise learn.
// The name is ASCII with no terminator, padded with zeros past its length;
// the G502 leaves "Logitech" off. Read-only, so safe on unknown hardware.

/// `[] -> [length]`
pub const NAME_GET_COUNT: u8 = 0x00;
/// `[offset] -> [up to 16 name bytes]`
pub const NAME_GET_NAME: u8 = 0x01;
/// `[] -> [kind]`
pub const NAME_GET_KIND: u8 = 0x02;
pub const NAME_CHUNK_LEN: usize = 16;

/// `getDeviceType` codes, as Solaar names them. Later ones (headset,
/// webcam, ...) aren't anything a mouse driver should touch.
pub const KIND_KEYBOARD: u8 = 0;
pub const KIND_REMOTE_CONTROL: u8 = 1;
pub const KIND_NUMPAD: u8 = 2;
pub const KIND_MOUSE: u8 = 3;
pub const KIND_TRACKPAD: u8 = 4;
pub const KIND_TRACKBALL: u8 = 5;
pub const KIND_PRESENTER: u8 = 6;
pub const KIND_RECEIVER: u8 = 7;

/// Mice, trackpads and trackballs all point, so all are `Mouse`; keyboards
/// and numpads are `Keyboard`; anything else is `Other`.
pub fn device_type_for_kind(kind: u8) -> DeviceType {
    match kind {
        KIND_MOUSE | KIND_TRACKPAD | KIND_TRACKBALL => Mouse,
        KIND_KEYBOARD | KIND_NUMPAD => Keyboard,
        _ => Other,
    }
}

// ------------------------------------------------- 0x2201 AdjustableDpi ---
//
// Every function but the count takes a sensor index; the getters echo it in
// params[0].
// Values are big-endian. Volatile: the device forgets them on a power cycle,
// and in onboard mode the stored profile can override them.

/// `[] -> [count]`
pub const DPI_GET_SENSOR_COUNT: u8 = 0x00;
/// `[sensor] -> [sensor, dpi BE, dpi BE, ..]`, ended by `00 00` or the report.
pub const DPI_GET_SENSOR_DPI_LIST: u8 = 0x01;
/// `[sensor] -> [sensor, current BE, default BE]`
pub const DPI_GET_SENSOR_DPI: u8 = 0x02;
/// `[sensor, dpi BE] -> [sensor, dpi BE]` on the MX Master 3S, all zeros on
/// the G502: don't trust the reply. Works on the G502 in onboard mode too,
/// until the next profile switch or DPI button.
pub const DPI_SET_SENSOR_DPI: u8 = 0x03;

/// A list entry with all three top bits set is a step, not a value:
/// `[100, 0xe032, 25600]` is 100 to 25600 in steps of 50. The low 13 bits are
/// the step.
pub const DPI_STEP_FLAG: u16 = 0xe000;

/// One sensor on every mouse this driver knows. Multi-sensor devices exist.
pub const DEFAULT_SENSOR: u8 = 0;

pub const DPI_STEP_MASK: u16 = 0x1fff;

// ---------------------------------------------------- 0x8060 ReportRate ---
//
// Rates travel as polling intervals in milliseconds; `Profile` wants Hz.

/// `[] -> [flags]`: bit n set means an interval of n + 1 ms is supported.
pub const RATE_GET_LIST: u8 = 0x00;
/// `[] -> [ms]`
pub const RATE_GET: u8 = 0x01;
/// `[ms] -> []`. The G502 refuses it in onboard mode with error 2,
/// `INVALID_ARGUMENT`; it only works in host mode (0x8100).
pub const RATE_SET: u8 = 0x02;

/// Wired answers in about 1 ms. A dozing wireless mouse takes 0.5-1 s over
/// its first request (MX Master 3S on Bolt, MX Vertical on Unifying), which
/// can run past this; [`Hidpp20::wake`] retries rather than this waiting it
/// out. Only matters when no reply is coming.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Root feature function 1, getProtocolVersion: `[0, 0, ping] -> [major,
/// minor, ping]`. Doubles as the ping: cheap, every 2.0 device has it.
pub const ROOT_GET_PROTOCOL_VERSION: u8 = 0x01;

/// Any byte will do; it comes back in `params[2]`.
pub const PING_DATA: u8 = 0x5a;

pub const PING_GET: u8 = 0x00;

/// Runaway guard. [`REQUEST_TIMEOUT`] is the real bound; a 1000 Hz mouse can
/// send hundreds of reports inside it, so keep this well above that.
const MAX_SKIPPED_REPORTS: usize = 1024;

/// Where [`Hidpp20::request`] takes its software IDs from. One for the whole
/// process: a `Hidpp20` is built per call, so a per-instance counter would
/// restart at the same ID and meet its own late replies.
static NEXT_SOFTWARE_ID: AtomicU8 = AtomicU8::new(0);

/// Unanswered pings before [`Hidpp20::wake`] gives up. Three cover a doze of
/// up to 1.5 s.
pub const WAKE_TIMEOUTS: u32 = 3;
/// Receiver error 9s before [`Hidpp20::wake`] gives up on a sleeping mouse.
/// The original MX Master gave four, then woke by itself; this is about
/// double. The MX Vertical in deep sleep gives them until it's moved.
pub const WAKE_UNREACHABLE_PINGS: u32 = 8;

/// Pause after an error 9. It comes back in about 1 ms, so without one every
/// ping is spent before the mouse can wake. The spacing it was measured at.
pub const UNREACHABLE_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// The next software ID from `counter`, rotating through `1..=15` so each
/// value comes round once per 15 calls. A reply that arrives after its
/// request timed out carries the old ID, and so can't answer the next one.
fn next_software_id(counter: &AtomicU8) -> u8 {
    counter.update(Ordering::Relaxed, Ordering::Relaxed, |n| (n + 1) % 15) + 1
}

/// One HID++ message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub report_id: u8,
    pub device_index: u8,
    /// Feature *index* on this device, not the feature ID.
    pub feature_index: u8,
    /// Function in the high nibble, software ID in the low nibble.
    pub function: u8,
    /// Padded to the report's param capacity.
    pub params: Vec<u8>,
}

impl Message {
    /// Stands in until [`Hidpp20::request`] swaps in one from the rotation.
    /// Must be non-zero.
    pub const SOFTWARE_ID: u8 = 0x0a;
    /// The function half of `function`; the low nibble is the software ID
    pub const FUNCTION_MASK: u8 = 0xf0;
    pub const SOFTWARE_ID_MASK: u8 = 0x0f;

    /// Report ID, device index, feature index, function|swid.
    pub const HEADER_LEN: usize = 4;

    /// Pads `params` and packs `function` with [`Message::SOFTWARE_ID`].
    pub fn short(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> Result<Self> {
        Self::new(
            REPORT_ID_SHORT,
            device_index,
            feature_index,
            function,
            params,
        )
    }

    pub fn long(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> Result<Self> {
        Self::new(
            REPORT_ID_LONG,
            device_index,
            feature_index,
            function,
            params,
        )
    }

    fn new(
        report_id: u8,
        device_index: u8,
        feature_index: u8,
        function: u8,
        params: &[u8],
    ) -> Result<Self> {
        let capacity = Self::param_len(report_id)?;
        if params.len() > capacity {
            return Err(Error::invalid(
                "params",
                format!("{} bytes do not fit {capacity}", params.len()),
            ));
        }
        if function > 0x0f {
            return Err(Error::invalid(
                "function",
                format!("{function:#04x} is not valid HID++"),
            ));
        }
        let mut padded = params.to_vec();
        padded.resize(capacity, 0);
        Ok(Self {
            report_id,
            device_index,
            feature_index,
            function: (function << 4) | Self::SOFTWARE_ID,
            params: padded,
        })
    }

    /// Param capacity for a report ID: total length minus the 4-byte header.
    pub fn param_len(report_id: u8) -> Result<usize> {
        match report_id {
            REPORT_ID_SHORT => Ok(SHORT_LEN - Self::HEADER_LEN),
            REPORT_ID_LONG => Ok(LONG_LEN - Self::HEADER_LEN),
            _ => Err(Error::invalid(
                "report id",
                format!("{report_id:#04x} is not HID++"),
            )),
        }
    }

    /// Serialise to the bytes written to the node.
    pub fn to_bytes(&self) -> Vec<u8> {
        debug_assert_eq!(
            Self::param_len(self.report_id).ok(),
            Some(self.params.len()),
            "params do not match the report id = a field was mutated directly"
        );
        let mut bytes = vec![
            self.report_id,
            self.device_index,
            self.feature_index,
            self.function,
        ];
        bytes.extend_from_slice(&self.params);
        bytes
    }

    /// Rejects unknown report IDs and short buffers.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let &[
            report_id,
            device_index,
            feature_index,
            function,
            ref rest @ ..,
        ] = bytes
        else {
            return Err(Error::invalid(
                "report",
                format!("{} bytes is shorter than a HID++ header", bytes.len()),
            ));
        };
        let capacity = Self::param_len(report_id)?;
        if rest.len() < capacity {
            return Err(Error::invalid(
                "report",
                format!(
                    "a {report_id:#04x} report needs {capacity} params, got {}",
                    rest.len()
                ),
            ));
        }
        Ok(Self {
            report_id,
            device_index,
            feature_index,
            function,
            params: rest[..capacity].to_vec(),
        })
    }

    /// True when the device answered with an error instead of a result.
    pub fn is_error(&self) -> bool {
        matches!(self.feature_index, 0x8f | 0xff)
    }
}

// ----------------------------------------------- 0x8100 OnboardProfiles ---
//
// G-series mice keep their settings in flash, one profile per sector:
// resolutions, report rate, buttons, LEDs. The mouse runs from those unless
// switched to host mode. Profile N lives at sector N; 0x0000 is the profile
// directory, 0x01xx are the read-only factory copies.

/// `[] -> [memory model, profile format, macro format, profile count,
/// factory profile count, button count, sector count, sector size (BE 2),
/// mechanical layout, various info]`
pub const ONBOARD_GET_DESCRIPTION: u8 = 0x00;
/// `[] -> [mode]`, one of the `ONBOARD_MODE_*`.
pub const ONBOARD_GET_MODE: u8 = 0x02;
/// `[] -> [sector (BE 2)]`: where the running profile lives, not its number.
pub const ONBOARD_GET_CURRENT_PROFILE: u8 = 0x04;
/// `[] -> [index]`: the DPI slot the running profile is on now. Moves with
/// the DPI buttons; the profile's stored default doesn't.
pub const ONBOARD_GET_CURRENT_DPI_INDEX: u8 = 0x0b;

// Writes. From libratbag's hidpp20.c, checked on the G903 and G502: a
// rewritten sector reads back byte for byte, and a write to the running
// sector reaches the sensor without a reselect.

/// `[sector (BE 2)] -> []`: run that profile now. RAM only, like the
/// profile button. Reselecting the running sector leaves its DPI slot alone
/// (G502, G903).
pub const ONBOARD_SET_CURRENT_PROFILE: u8 = 0x03;
/// `[sector (BE 2), offset (BE 2), length (BE 2)] -> []`: start a write.
/// Six params, so a long request.
pub const ONBOARD_MEMORY_ADDR_WRITE: u8 = 0x06;
/// `[16 bytes] -> []`: the next chunk of the write started above.
pub const ONBOARD_MEMORY_WRITE: u8 = 0x07;
/// `[] -> []`: end the write; the mouse commits it to flash, and runs it
/// straight away if it's the running sector.
pub const ONBOARD_MEMORY_WRITE_END: u8 = 0x08;
/// `[index] -> []`: move the running profile to that DPI slot. RAM only,
/// like the DPI buttons.
pub const ONBOARD_SET_CURRENT_DPI_INDEX: u8 = 0x0c;
/// Factory copies: profile n's is at `ROM_SECTOR_BASE + n`. Read-only, and
/// stored without a CRC: `ff ff` sits where one would be.
pub const ROM_SECTOR_BASE: u16 = 0x0100;

/// Running from flash. Both G mice here start in it.
pub const ONBOARD_MODE_ONBOARD: u8 = 0x01;
/// Running from what the host last set; 0x8060 and 0x2201 writes stick.
pub const ONBOARD_MODE_HOST: u8 = 0x02;

/// `[sector (BE 2), offset (BE 2)] -> [16 bytes]`. Four params, so a long
/// request. An offset whose 16 bytes would run past the sector is error 2,
/// `INVALID_ARGUMENT`: the G903's 255-byte sectors can't be read at 0xf0.
pub const ONBOARD_MEMORY_READ: u8 = 0x05;
/// What one `memoryRead` returns.
pub const MEMORY_CHUNK_LEN: usize = 16;
/// The profile directory: 4-byte entries, `ff ff` ends the list.
pub const DIRECTORY_SECTOR: u16 = 0x0000;

/// Directory entry: `[sector (BE 2), enabled, unused]`. The last byte is
/// `00` on the G502 and `ff` on the G903; nothing reads it.
pub const DIRECTORY_ENTRY_LEN: usize = 4;
/// A directory entry with this sector ends the list.
pub const DIRECTORY_END: u16 = 0xffff;

// Where things sit in a profile sector. Formats 2 (G502) and 4 (G903) agree
// on every offset here; they differ in what's filled in. Multi-byte values
// in the sector are little-endian, unlike everything on the wire.

/// Polling interval in ms, as 0x8060 sends it.
pub const PROFILE_REPORT_RATE: usize = 0;
/// Index into the DPI slots the profile starts on.
pub const PROFILE_DEFAULT_DPI: usize = 1;
/// Index the DPI-shift (sniper) button holds while pressed.
pub const PROFILE_SWITCHED_DPI: usize = 2;
/// Five DPI slots, each LE u16.
pub const PROFILE_DPI: usize = 3;
pub const PROFILE_DPI_SLOTS: usize = 5;
/// Logo colour, RGB. `ff ff ff` on both mice.
pub const PROFILE_COLOR: usize = 13;
pub const PROFILE_POWER_MODE: usize = 16;
/// `00` off, `01` on; `ff` on the G502, which has no setting for it.
pub const PROFILE_ANGLE_SNAPPING: usize = 17;
/// Seconds, LE u16 each. `ffff` on the corded G502; 60 and 240 on the G903.
pub const PROFILE_POWERSAVE_TIMEOUT: usize = 28;
pub const PROFILE_POWEROFF_TIMEOUT: usize = 30;
/// 16 button bindings, 4 bytes each. Unused slots are `ff ff ff ff`.
pub const PROFILE_BUTTONS: usize = 32;
/// The same 16 again, for while G-shift is held.
pub const PROFILE_SHIFTED_BUTTONS: usize = 96;
pub const PROFILE_BUTTON_SLOTS: usize = 16;
pub const BUTTON_BINDING_LEN: usize = 4;
/// 48 bytes. All `00` on the G502 and all `ff` on the G903: both unnamed.
pub const PROFILE_NAME: usize = 160;
pub const PROFILE_NAME_LEN: usize = 48;
/// Two LEDs, then the same two for G-shift. 11 bytes each: mode, then
/// 10 bytes whose meaning depends on it.
pub const PROFILE_LEDS: usize = 208;
pub const PROFILE_SHIFTED_LEDS: usize = 230;
pub const PROFILE_LED_SLOTS: usize = 2;
pub const LED_LEN: usize = 11;

// Button bindings: 4 bytes, the first says what kind. From libratbag's
// hidpp20.c, checked against the G502 and G903 sectors.

/// `[00, page, 00, offset]`: a macro stored elsewhere in flash. Not read yet.
pub const BINDING_MACRO: u8 = 0x00;
/// `[80, kind, ..]`: send a HID report, one of the `HID_*` kinds.
pub const BINDING_HID: u8 = 0x80;
/// `[90, code, ..]`: a firmware function, see [`special_for_code`].
pub const BINDING_SPECIAL: u8 = 0x90;
/// `ff ff ff ff`: does nothing. Unused slots hold the same.
pub const BINDING_DISABLED: u8 = 0xff;
/// `[80, 00, ..]`: a HID binding that sends nothing.
pub const HID_NONE: u8 = 0x00;
/// `[80, 01, mask (BE 2)]`: bit n is mouse button n + 1.
pub const HID_MOUSE: u8 = 0x01;
/// `[80, 02, modifiers, usage]`: a Keyboard-page key. Modifiers are a boot
/// keyboard's byte: bit n is usage `MODIFIER_USAGE_BASE + n`.
pub const HID_KEYBOARD: u8 = 0x02;
/// `[80, 03, usage (BE 2)]`: a Consumer-page key.
pub const HID_CONSUMER: u8 = 0x03;
/// Left Ctrl, the modifier in bit 0.
pub const MODIFIER_USAGE_BASE: u8 = 0xe0;

/// What any bound button can be set to. `Macro` because a key with a
/// modifier held reads back as one.
pub const BUTTON_ACTION_TYPES: [ActionType; 5] = [
    ActionType::None,
    ActionType::Button,
    ActionType::Key,
    ActionType::Special,
    ActionType::Macro,
];

// LED records: mode, then 10 bytes laid out by mode. Both mice store cycle.

pub const LED_MODE_OFF: u8 = 0x00;
/// `[01, r, g, b, ..]`
pub const LED_MODE_ON: u8 = 0x01;
/// `[03, 5 unused, period ms (BE 2), intensity %, ..]`
pub const LED_MODE_CYCLE: u8 = 0x03;
/// `[0a, r, g, b, period ms (BE 2), waveform, intensity %, ..]`
pub const LED_MODE_BREATHING: u8 = 0x0a;

/// The modes [`decode_led`] reads.
pub const LED_MODES: [LedMode; 4] = [
    LedMode::Off,
    LedMode::On,
    LedMode::Cycle,
    LedMode::Breathing,
];

// ------------------------------------------- 0x1b04 ReprogControlsV4 ---
//
// Each control has a control ID (CID) naming what it physically is. It can
// be remapped to another control's behaviour, or diverted, so it sends HID++
// notifications to software instead. Only the reads here.

/// `[] -> [count]`
pub const REPROG_GET_COUNT: u8 = 0x00;
/// `[index] -> [cid (BE 2), task (BE 2), flags, position, group, group mask,
/// more flags]`
pub const REPROG_GET_CID_INFO: u8 = 0x01;
/// `[cid (BE 2)] -> [cid (BE 2), flags, remapped to (BE 2), ..]`. A remap of
/// 0 means not remapped.
pub const REPROG_GET_CID_REPORTING: u8 = 0x02;

/// Info flag: a software-only control (the MX's 0x00d7, for gestures),
/// not a button.
pub const CID_FLAG_VIRTUAL: u8 = 0x80;
/// Reporting flag: presses go to software as notifications, not to the
/// host as button events.
pub const REPORTING_DIVERTED: u8 = 0x01;

pub const CID_LEFT: u16 = 0x0050;
pub const CID_RIGHT: u16 = 0x0051;
pub const CID_MIDDLE: u16 = 0x0052;
pub const CID_BACK: u16 = 0x0053;
pub const CID_FORWARD: u16 = 0x0056;
/// The MX's thumb button. Its task is gestures, which need software.
pub const CID_GESTURE: u16 = 0x00c3;
/// The button behind the wheel: toggles the ratchet in firmware.
pub const CID_SMART_SHIFT: u16 = 0x00c4;

// ------------------------------------------------------------ decoding ---

/// Expand a `getSensorDpiList` reply into every selectable DPI, ascending.
///
/// `params` is the whole reply, sensor index first. Stops at `00 00` or the
/// end. A step entry needs a value on both sides, and a step of zero is junk.
/// No values at all is an error too: a sensor with no DPI is a bad reply.
pub fn parse_dpi_list(params: &[u8]) -> Result<Vec<u32>> {
    let Some((_sensor, rest)) = params.split_first() else {
        return Err(Error::invalid("dpi list", "empty reply".to_owned()));
    };
    let mut bytes = rest
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .take_while(|&v| v != 0);
    let mut dpi_list = Vec::new();
    while let Some(entry) = bytes.next() {
        if entry & DPI_STEP_FLAG != DPI_STEP_FLAG {
            let value = u32::from(entry);
            if dpi_list.last().is_some_and(|&last| value <= last) {
                return Err(Error::invalid(
                    "dpi list",
                    format!("{entry:#06x} must be greater than previous value"),
                ));
            }
            dpi_list.push(value);
            continue;
        }
        let size = entry & DPI_STEP_MASK;
        if size == 0 {
            return Err(Error::invalid("dpi list", "invalid step"));
        }
        let bottom = dpi_list
            .last()
            .copied()
            .ok_or_else(|| Error::invalid("dpi list", "step with nothing before it"))?;
        let top = bytes
            .next()
            .ok_or_else(|| Error::invalid("dpi list", "step with nothing after it"))?;
        if top & DPI_STEP_FLAG == DPI_STEP_FLAG {
            return Err(Error::invalid(
                "dpi list",
                format!("{top:#06x}: a step can't be the top of a range"),
            ));
        }
        let top = u32::from(top);

        if top <= bottom {
            return Err(Error::invalid("dpi list", "always has to be ascending"));
        }
        dpi_list.extend((bottom + u32::from(size)..=top).step_by(usize::from(size)));
        if dpi_list.last() != Some(&top) {
            dpi_list.push(top);
        }
    }
    if dpi_list.is_empty() {
        return Err(Error::invalid("dpi list", "no values"));
    }
    Ok(dpi_list)
}

/// A `getSensorDpi` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorDpi {
    pub sensor: u8,
    pub current: u16,
    /// What the sensor resets to. Some firmware sends 0 here.
    pub default: u16,
}

impl SensorDpi {
    /// `params` is the whole reply, sensor index first.
    pub fn parse(params: &[u8]) -> Result<Self> {
        let &[sensor, cur_hi, cur_lo, def_hi, def_lo, ..] = params else {
            return Err(Error::invalid(
                "sensor dpi",
                format!("{} bytes, need 5", params.len()),
            ));
        };
        let current = u16::from_be_bytes([cur_hi, cur_lo]);
        let default = u16::from_be_bytes([def_hi, def_lo]);
        Ok(Self {
            sensor,
            current,
            default,
        })
    }
}

/// A `getProfilesDescription` reply: how the mouse lays out its flash.
/// The G502 and G903 differ in format (2, 4) and sector size (256, 255),
/// so later slices must take these from here, not assume them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardInfo {
    pub memory_model: u8,
    pub profile_format: u8,
    pub macro_format: u8,
    /// Writable profiles, at sectors 1..=profile_count.
    pub profile_count: u8,
    /// Factory profiles, at 0x0101 onward. Read-only.
    pub factory_profile_count: u8,
    pub button_count: u8,
    pub sector_count: u8,
    /// Bytes, CRC included.
    pub sector_size: u16,
    pub mechanical_layout: u8,
    pub various_info: u8,
}

impl OnboardInfo {
    /// `params` is the whole reply. Fewer than 11 bytes is an error.
    pub fn parse(params: &[u8]) -> Result<Self> {
        let &[
            memory_model,
            profile_format,
            macro_format,
            profile_count,
            factory_profile_count,
            button_count,
            sector_count,
            size_hi,
            size_lo,
            mechanical_layout,
            various_info,
            ..,
        ] = params
        else {
            return Err(Error::invalid(
                "onboard description",
                format!("{} bytes, need 11", params.len()),
            ));
        };
        let sector_size = u16::from_be_bytes([size_hi, size_lo]);
        Ok(Self {
            memory_model,
            profile_format,
            macro_format,
            profile_count,
            factory_profile_count,
            button_count,
            sector_count,
            sector_size,
            mechanical_layout,
            various_info,
        })
    }
}

/// `getMode`. Anything else the mouse says is an error, not a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardMode {
    Onboard,
    Host,
}

impl OnboardMode {
    /// `None` for anything but [`ONBOARD_MODE_ONBOARD`] or [`ONBOARD_MODE_HOST`].
    pub fn from_wire(value: u8) -> Option<Self> {
        Some(match value {
            1 => OnboardMode::Onboard,
            2 => OnboardMode::Host,
            _ => return None,
        })
    }
}

/// CRC-16/CCITT-FALSE: polynomial 0x1021, starting at 0xffff, MSB first,
/// no final XOR. Every sector ends in this, over the bytes before it.
/// Checked against all four captured sectors.
pub fn crc_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let top = crc & 0x8000 != 0;
            crc <<= 1;
            if top {
                crc ^= 0x1021;
            }
        }
    }
    crc
}

/// `sector` is the whole sector as read, its last two bytes the CRC (BE)
/// of the rest. An error if it doesn't match, or there's no room for one.
pub fn verify_sector(sector: &[u8]) -> Result<()> {
    let Some((data, crc)) = sector.split_last_chunk::<2>() else {
        return Err(Error::invalid(
            "sector",
            format!("{} bytes, need at least 2 for the crc", sector.len()),
        ));
    };
    let stored = u16::from_be_bytes(*crc);
    let computed = crc_ccitt(data);
    if stored == computed {
        Ok(())
    } else {
        Err(Error::invalid(
            "sector",
            format!("crc {stored:#06x}, computed {computed:#06x}"),
        ))
    }
}

/// One entry of the profile directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub sector: u16,
    pub enabled: bool,
}

/// The entries of sector [`DIRECTORY_SECTOR`], in order, up to the first
/// [`DIRECTORY_END`]. `sector` is the whole sector as read; its CRC is not an
/// entry. Any nonzero enabled byte counts as enabled.
pub fn parse_directory(sector: &[u8]) -> Vec<DirectoryEntry> {
    let Some((data, _)) = sector.split_last_chunk::<2>() else {
        return Vec::new();
    };
    let (entries, _) = data.as_chunks::<DIRECTORY_ENTRY_LEN>();
    entries
        .iter()
        .map(|&[hi, lo, enabled, _]| DirectoryEntry {
            sector: u16::from_be_bytes([hi, lo]),
            enabled: enabled != 0,
        })
        .take_while(|entry| entry.sector != DIRECTORY_END)
        .collect()
}

/// What a profile sector holds besides buttons, LEDs and its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileHeader {
    /// Hz, from the stored interval.
    pub report_rate: u32,
    /// Indexes into `dpis`.
    pub default_dpi: u8,
    pub switched_dpi: u8,
    /// As stored. 0 is an unused slot: the G502's factory profiles leave
    /// four of five at 0.
    pub dpis: [u16; PROFILE_DPI_SLOTS],
    /// `None` when the byte is neither `00` nor `01`.
    pub angle_snapping: Option<bool>,
}

impl ProfileHeader {
    /// `sector` is a profile sector as read. Too short to reach
    /// [`PROFILE_ANGLE_SNAPPING`], or a report rate of 0 ms, is an error.
    pub fn parse(sector: &[u8]) -> Result<Self> {
        let Some(head) = sector.get(..=PROFILE_ANGLE_SNAPPING) else {
            return Err(Error::invalid(
                "profile sector",
                format!(
                    "{} bytes, need {}",
                    sector.len(),
                    PROFILE_ANGLE_SNAPPING + 1
                ),
            ));
        };
        let slots = &head[PROFILE_DPI..PROFILE_DPI + 2 * PROFILE_DPI_SLOTS];
        let mut dpis = [0u16; PROFILE_DPI_SLOTS];
        for (dpi, bytes) in dpis.iter_mut().zip(slots.as_chunks::<2>().0) {
            *dpi = u16::from_le_bytes(*bytes);
        }
        let angle_snapping = match head[PROFILE_ANGLE_SNAPPING] {
            0x00 => Some(false),
            0x01 => Some(true),
            _ => None,
        };
        Ok(Self {
            report_rate: interval_to_hz(head[PROFILE_REPORT_RATE])?,
            default_dpi: head[PROFILE_DEFAULT_DPI],
            switched_dpi: head[PROFILE_SWITCHED_DPI],
            dpis,
            angle_snapping,
        })
    }
}

/// What a `90 xx` binding does. libratbag's table. The G502 and G903 store
/// codes that fit their buttons where the shape makes it plain: 01/02 on the
/// wheel tilt, 03/04 on the G903's DPI pair, 07 on the G502's sniper
/// button, 0a on the G903's profile button. 05/06/08/09/0b/0c are unseen.
pub fn special_for_code(code: u8) -> Option<SpecialAction> {
    use SpecialAction::*;
    Some(match code {
        0x01 => WheelLeft,
        0x02 => WheelRight,
        0x03 => ResolutionUp,
        0x04 => ResolutionDown,
        0x05 => ResolutionCycleUp,
        0x06 => ResolutionDefault,
        0x07 => ResolutionAlternate,
        0x08 => ProfileUp,
        0x09 => ProfileDown,
        0x0a => ProfileCycleUp,
        0x0b => SecondMode,
        0x0c => BatteryLevel,
        _ => return None,
    })
}

/// One 4-byte binding as an action. Macros live elsewhere in flash and
/// aren't read yet, so they come back `Unknown`, as does anything else this
/// doesn't recognise.
pub fn decode_binding(binding: [u8; BUTTON_BINDING_LEN]) -> ButtonAction {
    match binding {
        [BINDING_DISABLED, ..] | [BINDING_HID, HID_NONE, ..] => ButtonAction::None,
        [BINDING_HID, HID_MOUSE, hi, lo] => {
            let mask = u16::from_be_bytes([hi, lo]);
            match mask.count_ones() {
                0 => ButtonAction::None,
                1 => ButtonAction::Button(mask.trailing_zeros() + 1),
                // Several buttons at once has no `ButtonAction`.
                _ => ButtonAction::Unknown,
            }
        }
        [BINDING_HID, HID_KEYBOARD, modifiers, usage] => keyboard_action(modifiers, usage),
        [BINDING_HID, HID_CONSUMER, hi, lo] => {
            hid_usage::keycode_from_consumer(u16::from_be_bytes([hi, lo]))
                .map_or(ButtonAction::Unknown, ButtonAction::Key)
        }
        [BINDING_SPECIAL, code, ..] => {
            special_for_code(code).map_or(ButtonAction::Unknown, ButtonAction::Special)
        }
        _ => ButtonAction::Unknown,
    }
}

/// A key alone is `Key`. With modifiers it's what pressing them would send:
/// modifiers down in bit order, the key down and up, modifiers up in reverse.
fn keyboard_action(modifiers: u8, usage: u8) -> ButtonAction {
    let Some(key) = hid_usage::keycode_from_keyboard(usage) else {
        return ButtonAction::Unknown;
    };
    if modifiers == 0 {
        return ButtonAction::Key(key);
    }
    let held: Vec<u32> = (0..8u8)
        .filter(|bit| modifiers & (1 << bit) != 0)
        .filter_map(|bit| hid_usage::keycode_from_keyboard(MODIFIER_USAGE_BASE + bit))
        .collect();
    let mut events: Vec<MacroEvent> = held.iter().map(|&k| MacroEvent::press(k)).collect();
    events.push(MacroEvent::press(key));
    events.push(MacroEvent::release(key));
    events.extend(held.iter().rev().map(|&k| MacroEvent::release(k)));
    ButtonAction::Macro(events)
}

/// An 11-byte LED record as a [`Led`]. A mode not in [`LED_MODES`] (colour
/// wave, starlight, ripple, custom) is left `Off`: there's no `LedMode`
/// for it, and a guess would be written back as that guess.
pub fn decode_led(index: u32, record: &[u8; LED_LEN]) -> Led {
    let modes = LED_MODES.map(|m| m as u32).to_vec();
    let mut led = Led::new(index, modes, ColorDepth::Rgb888);
    match *record {
        [LED_MODE_OFF, ..] => {}
        [LED_MODE_ON, r, g, b, ..] => {
            led.mode = LedMode::On;
            led.color = Color::new(r.into(), g.into(), b.into());
            led.brightness = Led::MAX_BRIGHTNESS;
        }
        [LED_MODE_CYCLE, _, _, _, _, _, hi, lo, intensity, ..] => {
            led.mode = LedMode::Cycle;
            led.effect_duration = period_ms(hi, lo);
            led.brightness = intensity_to_brightness(intensity);
        }
        [
            LED_MODE_BREATHING,
            r,
            g,
            b,
            hi,
            lo,
            _waveform,
            intensity,
            ..,
        ] => {
            led.mode = LedMode::Breathing;
            led.color = Color::new(r.into(), g.into(), b.into());
            led.effect_duration = period_ms(hi, lo);
            led.brightness = intensity_to_brightness(intensity);
        }
        [mode, ..] => tracing::debug!(mode, index, "LED effect not decoded"),
    }
    led
}

fn period_ms(hi: u8, lo: u8) -> u32 {
    u32::from(u16::from_be_bytes([hi, lo])).min(Led::MAX_EFFECT_DURATION)
}

/// Percent to 0..=255. 0 is taken as full: the G502's cycle effect stores 0
/// and is lit, so it reads as "not set" rather than "dark".
fn intensity_to_brightness(percent: u8) -> u32 {
    match percent {
        0 => Led::MAX_BRIGHTNESS,
        p => u32::from(p.min(100)) * Led::MAX_BRIGHTNESS / 100,
    }
}

// --------------------------------------------------------------- encoding ---
//
// The inverse of the decoders above, for writing a profile back. Each takes
// what the sector held (`stored`) as well as what it should hold now: when
// `stored` already decodes to the new value it comes back untouched, so a
// profile nobody changed re-encodes to the exact bytes the mouse wrote,
// unknown bytes and all.

/// The last two bytes of `sector` become the CRC (BE) of the rest, as
/// [`verify_sector`] checks it. Fewer than 2 bytes is an error.
pub fn write_crc(sector: &mut [u8]) -> Result<()> {
    let Some((data, slot)) = sector.split_last_chunk_mut::<2>() else {
        return Err(Error::invalid(
            "sector",
            format!("{} bytes, need at least 2 for the crc", sector.len()),
        ));
    };
    let crc = crc_ccitt(data);
    *slot = crc.to_be_bytes();
    Ok(())
}

/// The code a `90 xx` binding stores for `action`: [`special_for_code`]
/// backwards. `None` for an action the format has no code for.
pub fn special_code(action: SpecialAction) -> Option<u8> {
    use SpecialAction::*;
    Some(match action {
        WheelLeft => 0x01,
        WheelRight => 0x02,
        ResolutionUp => 0x03,
        ResolutionDown => 0x04,
        ResolutionCycleUp => 0x05,
        ResolutionDefault => 0x06,
        ResolutionAlternate => 0x07,
        ProfileUp => 0x08,
        ProfileDown => 0x09,
        ProfileCycleUp => 0x0a,
        SecondMode => 0x0b,
        BatteryLevel => 0x0c,
        DoubleClick | WheelUp | WheelDown | RatchetModeSwitch | ResolutionCycleDown
        | ProfileCycleDown | Unknown => return None,
    })
}

/// `action` as a 4-byte binding. Unchanged `stored` if it already decodes to
/// `action`. Otherwise:
///
/// - `None`: `ff ff ff ff`.
/// - `Button(n)`: `80 01` and a mask with bit n - 1 set; n past 16 is an error.
/// - `Key`: `80 02 00 usage` if the keycode is on the Keyboard page,
///   else `80 03 usage (BE 2)` if it's on the Consumer page, else an error.
///   Some keys are on both (volume up: Keyboard 0x80, Consumer 0xe9); the
///   Keyboard page wins, so the order of the two lookups matters.
/// - `Macro`: only the shape [`decode_binding`] makes from a key with
///   modifiers (modifiers down in bit order, key down, key up, modifiers up
///   in reverse) becomes `80 02 mods usage`. Any other macro is
///   `Unsupported`: real macros live in sectors of their own.
/// - `Special`: `90 code`, keeping `stored`'s last two bytes if it was a
///   special binding too, else `ff ff`, the commonest filler captured.
/// - `Unknown`: an error.
pub fn encode_binding(
    action: &ButtonAction,
    stored: [u8; BUTTON_BINDING_LEN],
) -> Result<[u8; BUTTON_BINDING_LEN]> {
    if decode_binding(stored) == *action {
        return Ok(stored);
    }
    Ok(match action {
        ButtonAction::None => [BINDING_DISABLED; BUTTON_BINDING_LEN],
        ButtonAction::Button(n @ 1..=16) => {
            let [hi, lo] = (1u16 << (n - 1)).to_be_bytes();
            [BINDING_HID, HID_MOUSE, hi, lo]
        }
        ButtonAction::Button(n) => {
            return Err(Error::invalid("button", format!("{n}, need 1 to 16")));
        }
        ButtonAction::Key(code) => {
            if let Some(usage) = hid_usage::keyboard_from_keycode(*code) {
                [BINDING_HID, HID_KEYBOARD, 0, usage]
            } else if let Some(usage) = hid_usage::consumer_from_keycode(*code) {
                let [hi, lo] = usage.to_be_bytes();
                [BINDING_HID, HID_CONSUMER, hi, lo]
            } else {
                return Err(Error::invalid(
                    "key code",
                    format!("{code:#06x} is on neither the keyboard nor the consumer page"),
                ));
            }
        }
        ButtonAction::Macro(events) => encode_modified_key(events, action)?,
        ButtonAction::Special(special) => {
            let Some(code) = special_code(*special) else {
                return Err(Error::invalid(
                    "special action",
                    format!("{special:?} has no code"),
                ));
            };
            let [filler_hi, filler_lo] = match stored {
                [BINDING_SPECIAL, _, hi, lo] => [hi, lo],
                _ => [0xff, 0xff],
            };
            [BINDING_SPECIAL, code, filler_hi, filler_lo]
        }
        ButtonAction::Unknown => {
            return Err(Error::invalid(
                "button action",
                "unknown, nothing to write".to_owned(),
            ));
        }
    })
}

const MACRO_SHAPE: &str = "macros other than a key with modifiers";

/// The one macro shape a binding holds: modifiers pressed, then a key. Build
/// the binding from that and let the decoder judge the rest; if it doesn't
/// give back `action` exactly, the macro was some other shape.
fn encode_modified_key(
    events: &[MacroEvent],
    action: &ButtonAction,
) -> Result<[u8; BUTTON_BINDING_LEN]> {
    let mut modifiers = 0u8;
    let mut key = None;
    for event in events.iter().take_while(|event| event.pressed) {
        let Some(usage) = hid_usage::keyboard_from_keycode(event.keycode) else {
            return Err(Error::Unsupported(MACRO_SHAPE));
        };
        match usage.checked_sub(MODIFIER_USAGE_BASE) {
            Some(bit @ 0..8) => modifiers |= 1 << bit,
            _ => {
                key = Some(usage);
                break;
            }
        }
    }
    let Some(usage) = key else {
        return Err(Error::Unsupported(MACRO_SHAPE));
    };
    let binding = [BINDING_HID, HID_KEYBOARD, modifiers, usage];
    if decode_binding(binding) == *action {
        Ok(binding)
    } else {
        Err(Error::Unsupported(MACRO_SHAPE))
    }
}

/// `led` as an 11-byte record. Unchanged `stored` if [`decode_led`] already
/// reads it as `led`'s mode, colour, duration and brightness. Otherwise the
/// mode's layout, unused bytes 0:
///
/// - `Off`: all zero.
/// - `On`: `01 r g b`.
/// - `Cycle`: `03`, 5 zero bytes, period (BE 2), intensity.
/// - `Breathing`: `0a r g b`, period (BE 2), waveform, intensity. The
///   waveform is `stored`'s if that was breathing too, else 0.
///
/// Intensity is brightness as a percentage, rounded to nearest. 0 is never
/// written: the mouse's 0 means "unset" and reads back as full, so a
/// brightness that rounds to 0 is written as 1.
pub fn encode_led(led: &Led, stored: &[u8; LED_LEN]) -> Result<[u8; LED_LEN]> {
    let was = decode_led(led.index, stored);
    // Not `was == *led`: that would compare is_dirty and the modes list too.
    if was.mode == led.mode
        && was.color == led.color
        && was.effect_duration == led.effect_duration
        && was.brightness == led.brightness
    {
        return Ok(*stored);
    }

    let channel = |value: u32| {
        u8::try_from(value).map_err(|_| Error::invalid("led colour", format!("{value}, past 255")))
    };
    let [r, g, b] = [
        channel(led.color.red)?,
        channel(led.color.green)?,
        channel(led.color.blue)?,
    ];
    let period = led.effect_duration.min(Led::MAX_EFFECT_DURATION) as u16;
    let [period_hi, period_lo] = period.to_be_bytes();
    let intensity = brightness_to_intensity(led.brightness);

    let mut record = [0u8; LED_LEN];
    match led.mode {
        LedMode::Off => {}
        LedMode::On => record[..4].copy_from_slice(&[LED_MODE_ON, r, g, b]),
        LedMode::Cycle => {
            record[0] = LED_MODE_CYCLE;
            record[6..9].copy_from_slice(&[period_hi, period_lo, intensity]);
        }
        LedMode::Breathing => {
            let waveform = match stored {
                [LED_MODE_BREATHING, _, _, _, _, _, waveform, ..] => *waveform,
                _ => 0,
            };
            record[..8].copy_from_slice(&[
                LED_MODE_BREATHING,
                r,
                g,
                b,
                period_hi,
                period_lo,
                waveform,
                intensity,
            ]);
        }
    }
    Ok(record)
}

/// 0..=255 to the nearest percent, never 0: the mouse reads 0 as "unset",
/// which lights it fully, the opposite of what a dim LED asked for.
fn brightness_to_intensity(brightness: u32) -> u8 {
    let max = Led::MAX_BRIGHTNESS;
    let percent = (brightness.min(max) * 100 + max / 2) / max;
    percent.max(1) as u8
}

/// `stored` with `profile`'s settings written over it, CRC recomputed.
/// Only what the API can change is touched: report rate, the DPI slots (a
/// disabled one as 0), which slot is the default, angle snapping (left alone
/// at -1), the first `profile.buttons.len()` bindings and the first
/// `profile.leds.len()` LED records. Everything else, the name, power
/// settings, G-shift bindings and LEDs included, stays as stored. So an
/// unchanged profile gives back exactly `stored`. Which slot is active isn't
/// stored at all: that's [`Hidpp20::set_current_dpi_index`]'s. With no
/// resolution marked default, the stored default stays.
///
/// Errors if `stored` is too short for what's written, or a value doesn't
/// encode: a rate [`hz_to_interval`] refuses, a DPI past `u16`, a
/// `Dpi::Separate` (the format keeps one value per slot), a button or LED
/// its encoder refuses.
pub fn patch_profile(stored: &[u8], profile: &Profile) -> Result<Vec<u8>> {
    let resolutions = profile.resolutions.len();
    let buttons = profile.buttons.len();
    let leds = profile.leds.len();
    // More than the format has slots for would spill into the next field.
    if resolutions > PROFILE_DPI_SLOTS || buttons > PROFILE_BUTTON_SLOTS || leds > PROFILE_LED_SLOTS
    {
        return Err(Error::invalid(
            "profile",
            format!(
                "{resolutions} resolutions, {buttons} buttons, {leds} leds; \
                 the sector holds {PROFILE_DPI_SLOTS}, {PROFILE_BUTTON_SLOTS}, {PROFILE_LED_SLOTS}"
            ),
        ));
    }
    let buttons_end = PROFILE_BUTTONS + BUTTON_BINDING_LEN * buttons;
    let leds_end = PROFILE_LEDS + LED_LEN * leds;
    let mut data_end = PROFILE_ANGLE_SNAPPING + 1;
    if buttons > 0 {
        data_end = data_end.max(buttons_end);
    }
    if leds > 0 {
        data_end = data_end.max(leds_end);
    }
    if stored.len() < data_end + 2 {
        return Err(Error::invalid(
            "profile sector",
            format!("{} bytes, need {}", stored.len(), data_end + 2),
        ));
    }

    let mut sector = stored.to_vec();
    sector[PROFILE_REPORT_RATE] = hz_to_interval(profile.report_rate)?;

    for (slot, resolution) in profile.resolutions.iter().enumerate() {
        let dpi = match resolution.dpi {
            _ if resolution.is_disabled => 0,
            Dpi::Single(dpi) => u16::try_from(dpi)
                .map_err(|_| Error::invalid("dpi", format!("{dpi}, past {}", u16::MAX)))?,
            Dpi::Separate { .. } => {
                return Err(Error::invalid(
                    "dpi",
                    "separate x and y; the sector holds one value per slot".to_owned(),
                ));
            }
        };
        let at = PROFILE_DPI + 2 * slot;
        sector[at..at + 2].copy_from_slice(&dpi.to_le_bytes());
    }
    // The active slot is RAM, set_current_dpi_index's; only the default is stored.
    if let Some(slot) = profile.resolutions.iter().position(|r| r.is_default) {
        sector[PROFILE_DEFAULT_DPI] = slot as u8;
    }
    if let snapping @ (0 | 1) = profile.angle_snapping {
        sector[PROFILE_ANGLE_SNAPPING] = snapping as u8;
    }

    if buttons > 0 {
        let (bindings, _) = sector[PROFILE_BUTTONS..buttons_end].as_chunks_mut();
        for (button, binding) in profile.buttons.iter().zip(bindings) {
            *binding = encode_binding(&button.action, *binding)?;
        }
    }
    if leds > 0 {
        let (records, _) = sector[PROFILE_LEDS..leds_end].as_chunks_mut();
        for (led, record) in profile.leds.iter().zip(records) {
            *record = encode_led(led, record)?;
        }
    }

    write_crc(&mut sector)?;
    Ok(sector)
}

/// What turning a profile sector into a [`Profile`] needs that the sector
/// doesn't hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileLayout {
    /// From [`OnboardInfo::button_count`]. Slots past it are ignored.
    pub button_count: u8,
    /// Every DPI the sensor offers, from 0x2201.
    pub dpis: Vec<u32>,
    /// From 0x8060.
    pub report_rates: Vec<u32>,
    /// Whether the mouse has 0x8070 or 0x8071. Without, the LED records are
    /// whatever the format leaves there, not LEDs.
    pub has_leds: bool,
}

/// One profile sector, as stored. Not active, every resolution's `is_active`
/// on the stored default: the caller marks what's running. A sector too short
/// for its buttons or LEDs is an error.
pub fn profile_from_sector(index: u32, sector: &[u8], layout: &ProfileLayout) -> Result<Profile> {
    let header = ProfileHeader::parse(sector)?;
    let mut profile = Profile::new(index);
    profile.report_rate = header.report_rate;
    profile.report_rates = layout.report_rates.clone();
    profile.angle_snapping = header.angle_snapping.map_or(-1, i32::from);

    for (i, &dpi) in header.dpis.iter().enumerate() {
        let mut resolution =
            Resolution::new(i as u32, Dpi::Single(u32::from(dpi)), layout.dpis.clone());
        resolution.is_default = i == usize::from(header.default_dpi);
        resolution.is_active = resolution.is_default;
        // Factory profiles fill unused slots with 0, so the format has a way
        // to turn one off.
        resolution.caps.disable = true;
        resolution.is_disabled = dpi == 0;
        profile.resolutions.push(resolution);
    }

    let count = usize::from(layout.button_count).min(PROFILE_BUTTON_SLOTS);
    let end = PROFILE_BUTTONS + count * BUTTON_BINDING_LEN;
    let bindings = sector.get(PROFILE_BUTTONS..end).ok_or_else(|| {
        Error::invalid(
            "profile sector",
            format!("{} bytes, {count} buttons need {end}", sector.len()),
        )
    })?;
    let action_types = BUTTON_ACTION_TYPES.map(|t| t as u32).to_vec();
    for (i, binding) in bindings
        .as_chunks::<BUTTON_BINDING_LEN>()
        .0
        .iter()
        .enumerate()
    {
        let mut button = Button::new(i as u32, action_types.clone());
        button.action = decode_binding(*binding);
        profile.buttons.push(button);
    }

    if layout.has_leds {
        let end = PROFILE_LEDS + PROFILE_LED_SLOTS * LED_LEN;
        let records = sector.get(PROFILE_LEDS..end).ok_or_else(|| {
            Error::invalid(
                "profile sector",
                format!("{} bytes, LEDs need {end}", sector.len()),
            )
        })?;
        for (i, record) in records.as_chunks::<LED_LEN>().0.iter().enumerate() {
            profile.leds.push(decode_led(i as u32, record));
        }
    }
    Ok(profile)
}

/// A `getCidInfo` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CidInfo {
    pub cid: u16,
    pub task: u16,
    pub flags: u8,
}

impl CidInfo {
    /// `params` is the whole reply. Fewer than 5 bytes is an error.
    pub fn parse(params: &[u8]) -> Result<Self> {
        let &[cid_hi, cid_lo, task_hi, task_lo, flags, ..] = params else {
            return Err(Error::invalid(
                "cid info",
                format!("{} bytes, need 5", params.len()),
            ));
        };
        Ok(Self {
            cid: u16::from_be_bytes([cid_hi, cid_lo]),
            task: u16::from_be_bytes([task_hi, task_lo]),
            flags,
        })
    }

    pub fn is_virtual(&self) -> bool {
        self.flags & CID_FLAG_VIRTUAL != 0
    }
}

/// A `getCidReporting` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CidReporting {
    pub cid: u16,
    pub flags: u8,
    /// `None` when the control does its own thing.
    pub remapped_to: Option<u16>,
}

impl CidReporting {
    /// `params` is the whole reply. Fewer than 5 bytes is an error.
    pub fn parse(params: &[u8]) -> Result<Self> {
        let &[cid_hi, cid_lo, flags, remap_hi, remap_lo, ..] = params else {
            return Err(Error::invalid(
                "cid reporting",
                format!("{} bytes, need 5", params.len()),
            ));
        };
        let cid = u16::from_be_bytes([cid_hi, cid_lo]);
        let remap = u16::from_be_bytes([remap_hi, remap_lo]);
        Ok(Self {
            cid,
            flags,
            remapped_to: (remap != 0 && remap != cid).then_some(remap),
        })
    }
}

/// What a control does when nothing has remapped or diverted it. A CID not
/// listed, the gesture button included, is `Unknown`: what it does depends
/// on software this isn't.
pub fn action_for_cid(cid: u16) -> ButtonAction {
    match cid {
        CID_LEFT => ButtonAction::Button(1),
        CID_RIGHT => ButtonAction::Button(2),
        CID_MIDDLE => ButtonAction::Button(3),
        CID_BACK => ButtonAction::Button(4),
        CID_FORWARD => ButtonAction::Button(5),
        CID_SMART_SHIFT => ButtonAction::Special(SpecialAction::RatchetModeSwitch),
        _ => ButtonAction::Unknown,
    }
}

/// What a control does now: its own action, the action of the control it's
/// remapped to, or `Unknown` if diverted to software.
pub fn control_action(reporting: &CidReporting) -> ButtonAction {
    if reporting.flags & REPORTING_DIVERTED != 0 {
        return ButtonAction::Unknown;
    }
    action_for_cid(reporting.remapped_to.unwrap_or(reporting.cid))
}

/// Supported rates in Hz, ascending, from a `getReportRateList` flags byte.
pub fn parse_report_rate_list(flags: u8) -> Vec<u32> {
    (0u8..8)
        .rev()
        .filter(|n| flags & (1 << n) != 0)
        .map(|n| interval_to_hz(n + 1).expect("n + 1 is never 0"))
        .collect()
}

/// 1 ms is 1000 Hz. Integer division, so 3 ms is 333 Hz. Zero is an error.
pub fn interval_to_hz(ms: u8) -> Result<u32> {
    if ms == 0 {
        return Err(Error::invalid("interval", "cannot be 0 ms"));
    }
    Ok(1000 / (u32::from(ms)))
}

/// The inverse of [`interval_to_hz`]: only rates it can produce are accepted,
/// so 333 is 3 ms and 300 is an error rather than a silent round.
pub fn hz_to_interval(hz: u32) -> Result<u8> {
    if hz == 0 {
        return Err(Error::invalid("report rate", "cannot be 0 Hz".to_owned()));
    }
    let ms = u8::try_from(1000 / hz)
        .map_err(|_| Error::invalid("ms", format!("{hz} Hz is slower than a 255 ms interval")))?;
    if interval_to_hz(ms)? != hz {
        return Err(Error::invalid(
            "report rate",
            format!("no interval gives exactly {hz} Hz"),
        ));
    }
    Ok(ms)
}

// --------------------------------------------------------------- state ---

/// Indices for the features this driver uses, looked up once per probe.
/// `None` means the device lacks it, which is not an error.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    pub adjustable_dpi: Option<u8>,
    pub report_rate: Option<u8>,
    pub onboard_profiles: Option<u8>,
    /// 0x8070 or 0x8071, whichever the mouse has.
    pub leds: Option<u8>,
    pub reprog_controls: Option<u8>,
}

/// What a device without onboard profiles holds right now. Fields stay
/// `None`/empty for a feature the device lacks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostState {
    pub dpi: Option<SensorDpi>,
    pub dpis: Vec<u32>,
    /// Hz.
    pub report_rate: Option<u32>,
    pub report_rates: Vec<u32>,
    /// From 0x1b04, one per physical control, in the mouse's order.
    pub buttons: Vec<ButtonAction>,
}

impl HostState {
    /// The one synthetic profile: index 0, active, one active and default
    /// resolution at the current DPI, the current report rate, and a button
    /// per 0x1b04 control. Remapping isn't written yet, so each button
    /// accepts only the type of action it has. No LEDs: no mouse here
    /// without 0x8100 has any.
    pub fn to_profile(&self) -> Profile {
        let mut profile = Profile::new(0);
        profile.is_active = true;
        profile.report_rate = self.report_rate.unwrap_or(0);
        profile.report_rates = self.report_rates.clone();
        if let Some(sensor) = &self.dpi {
            let mut res =
                Resolution::new(0, Dpi::Single(u32::from(sensor.current)), self.dpis.clone());
            res.is_active = true;
            res.is_default = true;
            profile.resolutions.push(res);
        }
        for (i, action) in self.buttons.iter().enumerate() {
            let mut button = Button::new(i as u32, vec![action.action_type() as u32]);
            button.action = action.clone();
            profile.buttons.push(button);
        }
        profile
    }
}

/// A HID++ conversation with one device.
pub struct Hidpp20<'a> {
    pub hidraw: &'a mut HidrawDevice,
    /// 0xff wired or Bluetooth, the slot behind a Bolt. [`Hidpp20::wake`]
    /// replaces 0xff with the index the reply came from: the slot, on a dj
    /// child.
    pub device_index: u8,
    /// The node has no short report (0x10), only long (0x11): Bluetooth LE.
    /// Short requests then go out long, same header and params, zero-padded.
    /// A short report written there is dropped without an error.
    pub long_only: bool,
}

impl<'a> Hidpp20<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice, device_index: u8) -> Self {
        Self {
            hidraw,
            device_index,
            long_only: false,
        }
    }

    /// Ping until it answers. Returns the HID++ version as `(major, minor)`.
    /// Pinged at 0xff, it learns the device index from the reply.
    ///
    /// A wireless mouse idle for a few seconds dozes: silence for 0.5-1 s,
    /// then answers, ~15 ms after that (MX Master 3S on Bolt, MX Vertical on
    /// Unifying). Up to [`WAKE_TIMEOUTS`] unanswered pings cover it.
    ///
    /// Asleep longer, a Unifying receiver answers for the mouse at once with
    /// error 9. The original MX Master woke by itself after four of those;
    /// the MX Vertical didn't in 10 s. So error 9 is retried
    /// [`UNREACHABLE_RETRY_INTERVAL`] apart, [`WAKE_UNREACHABLE_PINGS`] in
    /// all, then returned as is: the mouse is paired, just not there.
    ///
    /// Any other error is an answer, not retried. That includes Bolt's
    /// CONNECT_FAIL (4) for a mouse without a link, unmeasured as yet.
    pub fn wake(&mut self) -> Result<(u8, u8)> {
        let learn = self.device_index == DEVICE_INDEX_WIRED;
        let ping = Message::short(
            self.device_index,
            PING_GET,
            ROOT_GET_PROTOCOL_VERSION,
            &[0, 0, PING_DATA],
        )?;
        let mut timeouts = 0;
        let mut unreachable = 0;
        loop {
            match self.exchange(&ping, learn) {
                Ok(reply) if reply.params[2] == PING_DATA => {
                    self.device_index = reply.device_index;
                    return Ok((reply.params[0], reply.params[1]));
                }
                Ok(_) | Err(Error::Timeout { .. }) => {
                    timeouts += 1;
                    if timeouts == WAKE_TIMEOUTS {
                        return Err(Error::Timeout {
                            path: self.hidraw.path().to_path_buf(),
                            waited: REQUEST_TIMEOUT * WAKE_TIMEOUTS,
                        });
                    }
                }
                Err(err @ Error::Hidpp10 { code: 0x09, .. }) => {
                    unreachable += 1;
                    if unreachable == WAKE_UNREACHABLE_PINGS {
                        return Err(err);
                    }
                    std::thread::sleep(UNREACHABLE_RETRY_INTERVAL);
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Skips notifications (wrong device index or function), up to a limit.
    /// Goes out long on a [`Hidpp20::long_only`] node, with a fresh software
    /// ID either way. An `ff` error reply is [`Error::Hidpp`], an `8f` one
    /// [`Error::Hidpp10`].
    pub fn request(&mut self, message: &Message) -> Result<Message> {
        self.exchange(message, false)
    }

    /// [`Hidpp20::request`], but with `any_index` a reply from any device
    /// index will do: for the ping that learns it.
    fn exchange(&mut self, message: &Message, any_index: bool) -> Result<Message> {
        // Send the request
        let mut request = message.clone();
        if self.long_only && request.report_id == REPORT_ID_SHORT {
            request = Message::long(
                request.device_index,
                request.feature_index,
                request.function >> 4,
                &request.params,
            )?;
        }
        request.function =
            (request.function & Message::FUNCTION_MASK) | next_software_id(&NEXT_SOFTWARE_ID);
        self.hidraw.write_output_report(&request.to_bytes())?;
        // One deadline for the whole exchange
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        // Big enough for the largest HID++ report
        let mut buf = [0u8; LONG_LEN];
        // Read reports until we find the reply
        for _ in 0..MAX_SKIPPED_REPORTS {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let n = self.hidraw.read_input_report_timeout(&mut buf, remaining)?;
            // Not a HID++ report at all (e.g. a mouse-movement report): skip it
            let Ok(reply) = Message::from_bytes(&buf[..n]) else {
                continue;
            };
            let matches = if any_index {
                let mut seen = reply.clone();
                seen.device_index = request.device_index;
                Self::is_reply_to(&seen, &request)
            } else {
                Self::is_reply_to(&reply, &request)
            };
            if !matches {
                continue;
            }
            // 8f is the receiver answering for the mouse, not the mouse
            if reply.feature_index == super::receiver::HIDPP10_ERROR {
                return Err(Error::Hidpp10 {
                    sub_id: request.feature_index,
                    register: request.function & Message::FUNCTION_MASK,
                    code: reply.params.get(1).copied().unwrap_or(0),
                });
            }
            if reply.is_error() {
                return Err(Error::Hidpp {
                    feature_index: request.feature_index,
                    function: request.function >> 4,
                    code: reply.params.get(1).copied().unwrap_or(0),
                });
            }
            return Ok(reply);
        }
        // Threw away 1024 reports and none of them was a reply
        Err(Error::Other(format!(
            "no HID++ reply after skipping {MAX_SKIPPED_REPORTS} reports"
        )))
    }

    /// The index a feature ID lives at, or `None` if unsupported.
    pub fn feature_index(&mut self, feature: u16) -> Result<Option<u8>> {
        // The root feature is always index 0, and asking for it would come back
        // as 0, which below means "not supported". Answer it directly here
        if feature == FEATURE_ROOT {
            return Ok(Some(0x00));
        }
        // Root feature, function 0 "getFeature", feature ID as two big-endian bytes
        let request = Message::short(self.device_index, 0x00, 0x00, &feature.to_be_bytes())?;
        let reply = self.request(&request)?;
        // params[0] is the index; 0 means the device doesn't have the feature
        match reply.params[0] {
            0 => Ok(None),
            index => Ok(Some(index)),
        }
    }

    /// Whether a report descriptor declares HID++: usage page 0xff00 with
    /// report 0x10 (USB, receivers), or 0xff43 with 0x11 (Bluetooth LE). Of a
    /// mouse's nodes only one does; the G502's other is its boot mouse.
    pub fn is_hidpp_descriptor(descriptor: &ReportDescriptor) -> bool {
        descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.has_report(REPORT_ID_SHORT)
            || descriptor.has_usage_page(BLE_CONFIG_USAGE_PAGE)
                && descriptor.has_report(REPORT_ID_LONG)
    }

    /// Whether a HID++ node declares the short report, 0x10. Where it
    /// doesn't, set [`Hidpp20::long_only`].
    pub fn has_short_reports(descriptor: &ReportDescriptor) -> bool {
        descriptor.has_report(REPORT_ID_SHORT)
    }

    /// One `feature_index` lookup per field.
    pub fn features(&mut self) -> Result<Features> {
        let adjustable_dpi = self.feature_index(FEATURE_ADJUSTABLE_DPI)?;
        let report_rate = self.feature_index(FEATURE_REPORT_RATE)?;
        let onboard_profiles = self.feature_index(FEATURE_ONBOARD_PROFILES)?;
        let leds = match self.feature_index(FEATURE_COLOR_LED_EFFECTS)? {
            Some(index) => Some(index),
            None => self.feature_index(FEATURE_RGB_EFFECTS)?,
        };
        let reprog_controls = self.feature_index(FEATURE_REPROG_CONTROLS_V4)?;
        Ok(Features {
            adjustable_dpi,
            report_rate,
            onboard_profiles,
            leds,
            reprog_controls,
        })
    }

    /// `feature` is the device's index for [`FEATURE_DEVICE_NAME`].
    pub fn device_kind(&mut self, feature: u8) -> Result<u8> {
        let msg = Message::short(self.device_index, feature, NAME_GET_KIND, &[])?;
        let reply = self.request(&msg)?;
        Ok(reply.params[0])
    }

    /// The whole name: the length, then as many chunks as it takes.
    pub fn device_name(&mut self, feature: u8) -> Result<String> {
        let msg = Message::short(self.device_index, feature, NAME_GET_COUNT, &[])?;
        let reply = self.request(&msg)?;
        let length = usize::from(reply.params[0]);
        let mut name = Vec::with_capacity(length);
        while name.len() < length {
            let offset = name.len() as u8;
            let name_msg = Message::short(self.device_index, feature, NAME_GET_NAME, &[offset])?;
            let name_reply = self.request(&name_msg)?;
            let take = NAME_CHUNK_LEN
                .min(length - name.len())
                .min(name_reply.params.len());
            if take == 0 {
                break;
            }
            name.extend_from_slice(&name_reply.params[..take]);
        }
        Ok(String::from_utf8_lossy(&name).into_owned())
    }

    /// Name and type, as a `.device` file would give them. `None` if the
    /// device lacks [`FEATURE_DEVICE_NAME`]. Doesn't judge the kind; a
    /// keyboard comes back as one.
    pub fn describe(&mut self) -> Result<Option<Unlisted>> {
        let Some(index) = self.feature_index(FEATURE_DEVICE_NAME)? else {
            return Ok(None);
        };
        let name = self.device_name(index)?;
        let kind = self.device_kind(index)?;
        let device_type = device_type_for_kind(kind);
        Ok(Some(Unlisted { name, device_type }))
    }

    /// `feature` is the device's index for [`FEATURE_ADJUSTABLE_DPI`].
    pub fn sensor_count(&mut self, feature: u8) -> Result<u8> {
        let msg = Message::short(self.device_index, feature, DPI_GET_SENSOR_COUNT, &[])?;
        let reply = self.request(&msg)?;
        Ok(reply.params[0])
    }

    pub fn sensor_dpi_list(&mut self, feature: u8, sensor: u8) -> Result<Vec<u32>> {
        let msg = Message::short(
            self.device_index,
            feature,
            DPI_GET_SENSOR_DPI_LIST,
            &[sensor],
        )?;
        let reply = self.request(&msg)?;
        parse_dpi_list(&reply.params)
    }

    pub fn sensor_dpi(&mut self, feature: u8, sensor: u8) -> Result<SensorDpi> {
        let msg = Message::short(self.device_index, feature, DPI_GET_SENSOR_DPI, &[sensor])?;
        let reply = self.request(&msg)?;
        SensorDpi::parse(&reply.params)
    }

    /// The reply carries nothing, so confirm with [`Hidpp20::sensor_dpi`] if
    /// it matters.
    pub fn set_sensor_dpi(&mut self, feature: u8, sensor: u8, dpi: u16) -> Result<()> {
        let [hi, lo] = dpi.to_be_bytes();
        let msg = Message::short(
            self.device_index,
            feature,
            DPI_SET_SENSOR_DPI,
            &[sensor, hi, lo],
        )?;
        self.request(&msg)?;
        Ok(())
    }

    /// `feature` is the device's index for [`FEATURE_REPORT_RATE`]. Hz, ascending.
    pub fn report_rates(&mut self, feature: u8) -> Result<Vec<u32>> {
        let msg = Message::short(self.device_index, feature, RATE_GET_LIST, &[])?;
        let reply = self.request(&msg)?;
        Ok(parse_report_rate_list(reply.params[0]))
    }

    /// `feature` is the device's index for [`FEATURE_ONBOARD_PROFILES`].
    pub fn onboard_info(&mut self, feature: u8) -> Result<OnboardInfo> {
        let msg = Message::short(self.device_index, feature, ONBOARD_GET_DESCRIPTION, &[])?;
        let reply = self.request(&msg)?;
        OnboardInfo::parse(&reply.params)
    }

    /// `feature` is the device's index for [`FEATURE_ONBOARD_PROFILES`].
    pub fn onboard_mode(&mut self, feature: u8) -> Result<OnboardMode> {
        let msg = Message::short(self.device_index, feature, ONBOARD_GET_MODE, &[])?;
        let reply = self.request(&msg)?;
        let mode = reply.params[0];
        OnboardMode::from_wire(mode).ok_or_else(|| {
            Error::invalid(
                "onboard mode",
                format!("{mode:#04x}, expected 1 (onboard) or 2 (host)"),
            )
        })
    }

    /// The sector the running profile lives at. `feature` is the device's
    /// index for [`FEATURE_ONBOARD_PROFILES`].
    pub fn current_profile_sector(&mut self, feature: u8) -> Result<u16> {
        let msg = Message::short(self.device_index, feature, ONBOARD_GET_CURRENT_PROFILE, &[])?;
        let reply = self.request(&msg)?;
        Ok(u16::from_be_bytes([reply.params[0], reply.params[1]]))
    }

    /// The DPI slot the running profile is on. `feature` is the device's
    /// index for [`FEATURE_ONBOARD_PROFILES`].
    pub fn current_dpi_index(&mut self, feature: u8) -> Result<u8> {
        let msg = Message::short(
            self.device_index,
            feature,
            ONBOARD_GET_CURRENT_DPI_INDEX,
            &[],
        )?;
        let reply = self.request(&msg)?;
        Ok(reply.params[0])
    }

    /// One `memoryRead`: the 16 bytes at `offset` in `sector`. `feature` is
    /// the device's index for [`FEATURE_ONBOARD_PROFILES`].
    pub fn read_memory(
        &mut self,
        feature: u8,
        sector: u16,
        offset: u16,
    ) -> Result<[u8; MEMORY_CHUNK_LEN]> {
        let [sector_hi, sector_lo] = sector.to_be_bytes();
        let [offset_hi, offset_lo] = offset.to_be_bytes();
        let msg = Message::long(
            self.device_index,
            feature,
            ONBOARD_MEMORY_READ,
            &[sector_hi, sector_lo, offset_hi, offset_lo],
        )?;
        let reply = self.request(&msg)?;
        let Some(chunk) = reply.params.first_chunk::<MEMORY_CHUNK_LEN>() else {
            return Err(Error::invalid(
                "memory read",
                format!("{} bytes, need {MEMORY_CHUNK_LEN}", reply.params.len()),
            ));
        };
        Ok(*chunk)
    }

    /// The whole of `sector`, `size` bytes (from [`OnboardInfo::sector_size`]),
    /// CRC checked. When `size` isn't a multiple of 16 the last read starts
    /// at `size - 16` and keeps only the bytes not yet read. A `size` under
    /// 16 is an error, before anything is sent.
    pub fn read_sector(&mut self, feature: u8, sector: u16, size: u16) -> Result<Vec<u8>> {
        let bytes = self.read_sector_unchecked(feature, sector, size)?;
        verify_sector(&bytes)?;
        Ok(bytes)
    }

    /// [`Hidpp20::read_sector`] without the CRC check, for the factory copies,
    /// which don't store one.
    pub fn read_sector_unchecked(
        &mut self,
        feature: u8,
        sector: u16,
        size: u16,
    ) -> Result<Vec<u8>> {
        if size < 16 {
            return Err(Error::invalid(
                "sector size",
                format!("{size}, need at least 16"),
            ));
        }
        let mut bytes = Vec::with_capacity(usize::from(size));
        let mut offset: u16 = 0;
        while offset < size {
            let at = offset.min(size - 16);
            let chunk = self.read_memory(feature, sector, at)?;
            bytes.extend_from_slice(&chunk[usize::from(offset - at)..]);
            offset += 16;
        }
        Ok(bytes)
    }

    /// Run the profile at `sector` now. RAM only. `feature` is the device's
    /// index for [`FEATURE_ONBOARD_PROFILES`].
    pub fn set_current_profile(&mut self, feature: u8, sector: u16) -> Result<()> {
        let [hi, lo] = sector.to_be_bytes();
        let msg = Message::short(
            self.device_index,
            feature,
            ONBOARD_SET_CURRENT_PROFILE,
            &[hi, lo],
        )?;
        self.request(&msg)?;
        Ok(())
    }

    /// Move the running profile to DPI slot `index`. RAM only.
    pub fn set_current_dpi_index(&mut self, feature: u8, index: u8) -> Result<()> {
        let msg = Message::short(
            self.device_index,
            feature,
            ONBOARD_SET_CURRENT_DPI_INDEX,
            &[index],
        )?;
        self.request(&msg)?;
        Ok(())
    }

    /// Start writing `length` bytes at `offset` in `sector`.
    pub fn memory_write_start(
        &mut self,
        feature: u8,
        sector: u16,
        offset: u16,
        length: u16,
    ) -> Result<()> {
        let [sector_hi, sector_lo] = sector.to_be_bytes();
        let [offset_hi, offset_lo] = offset.to_be_bytes();
        let [length_hi, length_lo] = length.to_be_bytes();
        // Six params: one more than a short report's three can carry.
        let msg = Message::long(
            self.device_index,
            feature,
            ONBOARD_MEMORY_ADDR_WRITE,
            &[
                sector_hi, sector_lo, offset_hi, offset_lo, length_hi, length_lo,
            ],
        )?;
        self.request(&msg)?;
        Ok(())
    }

    /// The next 16 bytes of the write.
    pub fn memory_write(&mut self, feature: u8, chunk: &[u8; MEMORY_CHUNK_LEN]) -> Result<()> {
        let msg = Message::long(self.device_index, feature, ONBOARD_MEMORY_WRITE, chunk)?;
        self.request(&msg)?;
        Ok(())
    }

    /// End the write; the mouse commits it to flash.
    pub fn memory_write_end(&mut self, feature: u8) -> Result<()> {
        let msg = Message::short(self.device_index, feature, ONBOARD_MEMORY_WRITE_END, &[])?;
        self.request(&msg)?;
        Ok(())
    }

    /// Write all of `bytes` to `sector` from offset 0, then read it back:
    /// a mismatch is an error. `bytes` is the whole sector, CRC included;
    /// its length is the length sent. Written in 16-byte chunks, the last
    /// padded with zeros, as libratbag does.
    /// Fewer than 16 bytes is an error before anything is sent. A refused
    /// chunk stops the write without sending the end. Whether the mouse then
    /// drops what it had is unmeasured; either way the read-back of a later
    /// write, or a reload, says what's really there.
    pub fn write_sector(&mut self, feature: u8, sector: u16, bytes: &[u8]) -> Result<()> {
        let length = match u16::try_from(bytes.len()) {
            Ok(length) if usize::from(length) >= MEMORY_CHUNK_LEN => length,
            _ => {
                return Err(Error::invalid(
                    "sector write",
                    format!("{} bytes, need 16 to {}", bytes.len(), u16::MAX),
                ));
            }
        };
        self.memory_write_start(feature, sector, 0, length)?;
        for piece in bytes.chunks(MEMORY_CHUNK_LEN) {
            let mut chunk = [0u8; MEMORY_CHUNK_LEN];
            chunk[..piece.len()].copy_from_slice(piece);
            // A refusal returns here, before the end: nothing tells the
            // mouse to commit a half-sent sector.
            self.memory_write(feature, &chunk)?;
        }
        self.memory_write_end(feature)?;

        // Accepted isn't the same as stored. Unchecked: every byte is
        // compared, so the CRC check would add nothing.
        let back = self.read_sector_unchecked(feature, sector, length)?;
        match back.iter().zip(bytes).position(|(got, sent)| got != sent) {
            None => Ok(()),
            Some(at) => Err(Error::invalid(
                "sector write",
                format!(
                    "sector {sector:#06x} reads back {:#04x} at byte {at}, wrote {:#04x}",
                    back[at], bytes[at]
                ),
            )),
        }
    }

    /// Every profile the directory lists, in order. The running one is
    /// active, on the DPI slot it's on now. A sector that won't read (never
    /// written: the G502 stores `0000` for its CRC) is replaced by its factory
    /// copy, as libratbag does. A disabled profile that still won't parse
    /// comes back empty rather than failing the rest.
    pub fn read_onboard_profiles(
        &mut self,
        feature: u8,
        state: &HostState,
        has_leds: bool,
    ) -> Result<Vec<Profile>> {
        Ok(self.read_onboard(feature, state, has_leds)?.0)
    }

    /// [`Hidpp20::read_onboard_profiles`], plus what commit needs to write
    /// them back: an [`OnboardState`] holding each profile's sector, its
    /// enabled flag and the bytes its profile was built from, the running
    /// sector and the DPI slot. The bytes are the factory copy's when that's
    /// what was used, and empty for a disabled profile that came back empty.
    /// Once this is written, `read_onboard_profiles` is its first half.
    pub fn read_onboard(
        &mut self,
        feature: u8,
        state: &HostState,
        has_leds: bool,
    ) -> Result<(Vec<Profile>, OnboardState)> {
        let info = self.onboard_info(feature)?;
        let size = info.sector_size;
        let layout = ProfileLayout {
            button_count: info.button_count,
            dpis: state.dpis.clone(),
            report_rates: state.report_rates.clone(),
            has_leds,
        };
        let directory = self.read_sector(feature, DIRECTORY_SECTOR, size)?;
        let running = self.current_profile_sector(feature)?;
        let current_dpi = self.current_dpi_index(feature)?;

        let mut profiles = Vec::new();
        let mut stored = Vec::new();
        for (i, entry) in parse_directory(&directory).iter().enumerate() {
            let index = i as u32;
            // Keep the bytes as well as the profile built from them.
            let read = self
                .read_profile_sector(feature, entry.sector, i, &info)
                .and_then(|bytes| {
                    profile_from_sector(index, &bytes, &layout).map(|profile| (profile, bytes))
                });
            let (mut profile, bytes) = match read {
                Ok(pair) => pair,
                Err(err) if !entry.enabled => {
                    tracing::debug!(%err, sector = entry.sector, "disabled profile unreadable");
                    (Profile::new(index), Vec::new())
                }
                Err(err) => return Err(err),
            };
            profile.disabled = !entry.enabled;
            if entry.sector == running {
                profile.is_active = true;
                for resolution in &mut profile.resolutions {
                    resolution.is_active = resolution.index == u32::from(current_dpi);
                }
            }
            profiles.push(profile);
            stored.push(StoredProfile {
                sector: entry.sector,
                enabled: entry.enabled,
                bytes,
            });
        }
        let onboard = OnboardState {
            feature,
            profiles: stored,
            running,
            dpi_index: current_dpi,
        };
        Ok((profiles, onboard))
    }

    /// `sector`, or the factory copy for directory position `position` if it
    /// won't read.
    fn read_profile_sector(
        &mut self,
        feature: u8,
        sector: u16,
        position: usize,
        info: &OnboardInfo,
    ) -> Result<Vec<u8>> {
        match self.read_sector(feature, sector, info.sector_size) {
            Ok(bytes) => Ok(bytes),
            Err(err) => {
                let copies = u16::from(info.factory_profile_count.max(1));
                let nth = u16::try_from(position + 1).unwrap_or(u16::MAX).min(copies);
                let rom = ROM_SECTOR_BASE + nth;
                tracing::debug!(%err, sector, rom, "using the factory copy");
                self.read_sector_unchecked(feature, rom, info.sector_size)
            }
        }
    }

    /// Hz.
    pub fn report_rate(&mut self, feature: u8) -> Result<u32> {
        let msg = Message::short(self.device_index, feature, RATE_GET, &[])?;
        let reply = self.request(&msg)?;
        interval_to_hz(reply.params[0])
    }

    /// Hz; goes out as an interval via [`hz_to_interval`]. Fails in onboard
    /// mode on the G502; see [`RATE_SET`].
    pub fn set_report_rate(&mut self, feature: u8, hz: u32) -> Result<()> {
        let ms = hz_to_interval(hz)?;
        let msg = Message::short(self.device_index, feature, RATE_SET, &[ms])?;
        self.request(&msg)?;
        Ok(())
    }

    /// Reads each feature in `features` that is present, on [`DEFAULT_SENSOR`].
    pub fn read_state(&mut self, features: &Features) -> Result<HostState> {
        let mut state = HostState::default();
        if let Some(feature) = features.adjustable_dpi {
            state.dpi = Some(self.sensor_dpi(feature, DEFAULT_SENSOR)?);
            state.dpis = self.sensor_dpi_list(feature, DEFAULT_SENSOR)?;
        }
        if let Some(feature) = features.report_rate {
            state.report_rate = Some(self.report_rate(feature)?);
            state.report_rates = self.report_rates(feature)?;
        }
        if let Some(feature) = features.reprog_controls {
            state.buttons = self.read_controls(feature)?;
        }
        Ok(state)
    }

    /// `feature` is the device's index for [`FEATURE_REPROG_CONTROLS_V4`].
    pub fn control_count(&mut self, feature: u8) -> Result<u8> {
        let msg = Message::short(self.device_index, feature, REPROG_GET_COUNT, &[])?;
        Ok(self.request(&msg)?.params[0])
    }

    pub fn cid_info(&mut self, feature: u8, index: u8) -> Result<CidInfo> {
        let msg = Message::short(self.device_index, feature, REPROG_GET_CID_INFO, &[index])?;
        CidInfo::parse(&self.request(&msg)?.params)
    }

    pub fn cid_reporting(&mut self, feature: u8, cid: u16) -> Result<CidReporting> {
        let msg = Message::short(
            self.device_index,
            feature,
            REPROG_GET_CID_REPORTING,
            &cid.to_be_bytes(),
        )?;
        CidReporting::parse(&self.request(&msg)?.params)
    }

    /// What each physical control does now, in the mouse's order. Virtual
    /// controls aren't buttons and are skipped without asking their reporting.
    pub fn read_controls(&mut self, feature: u8) -> Result<Vec<ButtonAction>> {
        let mut actions = Vec::new();
        for index in 0..self.control_count(feature)? {
            let info = self.cid_info(feature, index)?;
            if info.is_virtual() {
                continue;
            }
            let reporting = self.cid_reporting(feature, info.cid)?;
            actions.push(control_action(&reporting));
        }
        Ok(actions)
    }

    fn is_reply_to(reply: &Message, request: &Message) -> bool {
        if reply.device_index != request.device_index {
            return false;
        }
        if reply.is_error() {
            // Error layout: function holds the failed feature index, params[0]
            // the failed function|swid. Verified against a G502 HERO.
            reply.function == request.feature_index
                && reply.params.first() == Some(&request.function)
        } else {
            reply.feature_index == request.feature_index && reply.function == request.function
        }
    }
}

pub struct Hidpp20Driver;

impl Hidpp20Driver {
    /// The body for `claims_unlisted`: the HID++ node only, woken, then
    /// [`Hidpp20::describe`], claimed only if [`device_type_for_kind`] says
    /// it points. Errors, a timeout or a sleeping mouse's receiver error
    /// included, are the caller's to judge.
    pub fn claim(hidraw: &mut HidrawDevice, slot: Option<u8>) -> Result<Option<Unlisted>> {
        let descriptor = ReportDescriptor::parse(&hidraw.report_descriptor()?)?;
        if !Hidpp20::is_hidpp_descriptor(&descriptor) {
            return Ok(None);
        }
        let device_index = slot.unwrap_or(DEVICE_INDEX_WIRED);
        let mut mouse = Hidpp20::new(hidraw, device_index);
        mouse.long_only = !Hidpp20::has_short_reports(&descriptor);
        mouse.wake()?;
        Ok(mouse
            .describe()?
            .filter(|found| found.device_type == DeviceType::Mouse))
    }
}

impl Driver for Hidpp20Driver {
    fn id(&self) -> &'static str {
        "hidpp20"
    }

    fn claims_unlisted(
        &self,
        hidraw: &mut HidrawDevice,
        slot: Option<u8>,
    ) -> Result<Option<Unlisted>> {
        Self::claim(hidraw, slot)
    }

    /// Discover features, then build profiles, resolutions, buttons and LEDs.
    /// A mouse running from onboard memory gets its stored profiles; anything
    /// else gets the one synthetic profile from [`HostState::to_profile`].
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        let descriptor = ReportDescriptor::parse(&ctx.hidraw.report_descriptor()?)?;
        if !Hidpp20::is_hidpp_descriptor(&descriptor) {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        }
        let device_index = ctx.slot.unwrap_or(DEVICE_INDEX_WIRED);
        let mut mouse = Hidpp20::new(ctx.hidraw, device_index);
        mouse.long_only = !Hidpp20::has_short_reports(&descriptor);
        mouse.wake()?;
        let device_index = mouse.device_index;
        let long_only = mouse.long_only;
        let features = mouse.features()?;
        let state = mouse.read_state(&features)?;
        let (profiles, onboard) = match running_onboard(&mut mouse, &features)? {
            Some(feature) => {
                let (profiles, onboard) =
                    mouse.read_onboard(feature, &state, features.leds.is_some())?;
                (profiles, Some(onboard))
            }
            None => (vec![state.to_profile()], None),
        };
        let info = ctx.hidraw.info();
        let mut device = Device::new(
            ModelId::new(info.bus, info.vendor, info.product),
            ctx.entry.name.clone(),
            self.id(),
        );
        device.device_type = ctx.entry.device_type;
        device.devnode = Some(ctx.hidraw.path().to_path_buf());
        device.profiles = profiles;
        let backend = Hidpp20Backend {
            device_index,
            features,
            state,
            onboard,
            long_only,
        };
        Ok(ProbeResult {
            device,
            backend: Box::new(backend),
        })
    }
}

/// Remembers what the device held at the last probe, reload or commit, so
/// `commit` writes only what changed.
pub struct Hidpp20Backend {
    /// As [`Hidpp20::wake`] left it at probe: a dj child's is its slot.
    pub device_index: u8,
    pub features: Features,
    pub state: HostState,
    /// Set when the profiles came from onboard memory. Commit then writes
    /// them back to flash, never through 0x2201/0x8060: a live write there
    /// would be undone by the next DPI button press or profile switch.
    pub onboard: Option<OnboardState>,
    /// [`Hidpp20::long_only`], from the descriptor at probe.
    pub long_only: bool,
}

/// One directory entry as last read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProfile {
    /// Where it lives, and where a save goes.
    pub sector: u16,
    pub enabled: bool,
    /// What its profile was built from: the sector, or its factory copy if
    /// the sector wouldn't read, or empty if neither would.
    pub bytes: Vec<u8>,
}

/// What onboard memory held at the last read or write, so commit can patch
/// the bytes the mouse gave rather than build a sector from nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardState {
    /// The device's index for [`FEATURE_ONBOARD_PROFILES`].
    pub feature: u8,
    /// In directory order: `device.profiles[i]` was built from `profiles[i]`.
    pub profiles: Vec<StoredProfile>,
    /// From getCurrentProfile. May be a factory sector, in no entry at all.
    pub running: u16,
    pub dpi_index: u8,
}

/// What a commit will do, decided before anything is sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitPlan {
    /// Directory position and the whole sector to write there, CRC
    /// included, in position order. Only bytes that differ from `bytes`.
    pub writes: Vec<(usize, Vec<u8>)>,
    /// The sector to run afterwards.
    pub select: Option<u16>,
    /// The DPI slot to move the running profile to afterwards.
    pub dpi_index: Option<u8>,
}

impl OnboardState {
    /// What committing `device` takes. No IO, so every refusal happens here
    /// and a refused commit sends nothing.
    ///
    /// - `writes`: [`patch_profile`] over `bytes` for each profile with
    ///   changes ([`Profile::has_changes`]), kept only if the result differs.
    ///   Profiles without changes aren't patched, so one that won't encode
    ///   can't block saving another.
    /// - `select`: the active profile's sector if it isn't `running`, or if
    ///   it's among `writes` (reselected as libratbag does; the G502 and G903
    ///   run a write to their running sector without it, and keep their DPI
    ///   slot through it, so it's harmless). `None` with no active profile.
    /// - `dpi_index`: the active profile's active slot, if `select` is set or
    ///   it differs from `dpi_index`. Selecting a profile puts the mouse on a
    ///   slot of its choosing, so after a select it's always sent.
    ///
    /// Errors: a profile count that doesn't match `profiles`; a profile whose
    /// `disabled` doesn't match its entry (that's a directory write:
    /// `Unsupported`); making a disabled profile active; a changed profile
    /// with no `bytes` to patch; whatever `patch_profile` refuses.
    pub fn plan(&self, device: &Device) -> Result<CommitPlan> {
        if device.profiles.len() != self.profiles.len() {
            return Err(Error::invalid(
                "profiles",
                format!(
                    "device has {}, onboard memory has {}",
                    device.profiles.len(),
                    self.profiles.len()
                ),
            ));
        }
        let mut writes: Vec<(usize, Vec<u8>)> = Vec::new();
        for (idx, (profile, stored)) in device.profiles.iter().zip(&self.profiles).enumerate() {
            if profile.disabled == stored.enabled {
                return Err(Error::Unsupported("Enabling or disabling a profile"));
            }
            if !profile.has_changes() {
                continue;
            }
            if stored.bytes.is_empty() {
                return Err(Error::invalid(
                    "profile",
                    format!(
                        "profile {} has staged changes, only the active profile can be written; switch to it first",
                        profile.index
                    ),
                ));
            }
            let patched = patch_profile(&stored.bytes, profile)?;
            if stored.bytes != patched {
                writes.push((idx, patched));
            }
        }
        let Some(active) = device.profiles.iter().position(|p| p.is_active) else {
            return Ok(CommitPlan {
                writes,
                ..Default::default()
            });
        };
        if device.profiles[active].disabled {
            return Err(Error::invalid("active profile", "profile must be active"));
        }
        let sector = self.profiles[active].sector;
        let rewritten = writes.iter().any(|(pos, _)| *pos == active);
        let select = (sector != self.running || rewritten).then_some(sector);
        let slot = device.profiles[active]
            .resolutions
            .iter()
            .position(|p| p.is_active)
            .ok_or_else(|| Error::invalid("dpi slot", "unable to get a dpi from slot"))?;
        let slot = u8::try_from(slot)
            .map_err(|_| Error::invalid("dpi slot", "unable to get dpi from slot"))?;
        let dpi_index = (select.is_some() || slot != self.dpi_index).then_some(slot);
        Ok(CommitPlan {
            writes,
            select,
            dpi_index,
        })
    }

    /// Carries out `plan`: each write, then the select, then the DPI slot.
    /// Updates `self` as each step succeeds, so after a failure partway it
    /// still says what the mouse holds: a write that went through is in
    /// `bytes`, one that didn't isn't, and nothing after it is sent.
    pub fn apply(&mut self, mouse: &mut Hidpp20, plan: CommitPlan) -> Result<()> {
        for (position, bytes) in plan.writes {
            let stored = &mut self.profiles[position];
            mouse.write_sector(self.feature, stored.sector, &bytes)?;
            stored.bytes = bytes;
        }
        if let Some(sector) = plan.select {
            mouse.set_current_profile(self.feature, sector)?;
            self.running = sector;
        }
        if let Some(index) = plan.dpi_index {
            mouse.set_current_dpi_index(self.feature, index)?;
            self.dpi_index = index;
        }
        Ok(())
    }
}

/// 0x8100's index if the mouse has it and is running from it. In host mode
/// the stored profiles aren't what's in effect, so they're not shown.
fn running_onboard(mouse: &mut Hidpp20, features: &Features) -> Result<Option<u8>> {
    let Some(feature) = features.onboard_profiles else {
        return Ok(None);
    };
    Ok((mouse.onboard_mode(feature)? == OnboardMode::Onboard).then_some(feature))
}

impl DeviceBackend for Hidpp20Backend {
    /// Onboard: plans, then writes the plan. Asked before dirtiness, since
    /// switching profiles marks nothing dirty. An empty plan sends nothing.
    /// Host mode: writes DPI and report rate if they differ from `state`,
    /// then updates it.
    fn commit(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        if let Some(onboard) = &mut self.onboard {
            let plan = onboard.plan(device)?;
            if plan != CommitPlan::default() {
                let mut mouse = Hidpp20::new(hidraw, self.device_index);
                mouse.long_only = self.long_only;
                mouse.wake()?;
                onboard.apply(&mut mouse, plan)?;
            }
            device.clear_dirty();
            return Ok(());
        }
        if !device.is_dirty() {
            return Ok(());
        }
        let staged: Vec<ButtonAction> = device
            .active_profile()
            .map(|p| p.buttons.iter().map(|b| b.action.clone()).collect())
            .unwrap_or_default();
        if staged != self.state.buttons {
            // Before any write, so a refused commit changes nothing.
            return Err(Error::Unsupported("remapping buttons"));
        }
        let mut mouse = Hidpp20::new(hidraw, self.device_index);
        mouse.long_only = self.long_only;
        mouse.wake()?;
        let active_profile = device
            .active_profile()
            .ok_or_else(|| Error::invalid("active profile", "no active profile on device"))?;
        let hz = active_profile.report_rate;
        if let Some(feature) = self.features.adjustable_dpi {
            let resolution = active_profile
                .resolutions
                .iter()
                .find(|r| r.is_active)
                .ok_or_else(|| Error::invalid("resolution", "no valid active resolution"))?;
            let dpi = u16::try_from(resolution.dpi.x())
                .map_err(|_| Error::invalid("dpi", "unable to get dpi"))?;
            if self.state.dpi.map(|s| s.current) != Some(dpi) {
                mouse.set_sensor_dpi(feature, DEFAULT_SENSOR, dpi)?;
                if let Some(s) = &mut self.state.dpi {
                    s.current = dpi;
                }
            }
        }
        if let Some(feature) = self.features.report_rate
            && self.state.report_rate != Some(hz)
        {
            mouse.set_report_rate(feature, hz)?;
            self.state.report_rate = Some(hz);
        }
        device.clear_dirty();
        Ok(())
    }

    /// Re-reads the state and rebuilds the profiles. Drops staged changes.
    fn reload(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        let device_index = self.device_index;
        let mut mouse = Hidpp20::new(hidraw, device_index);
        mouse.long_only = self.long_only;
        mouse.wake()?;
        let state = mouse.read_state(&self.features)?;
        let (profiles, onboard) = match running_onboard(&mut mouse, &self.features)? {
            Some(feature) => {
                let (profiles, onboard) =
                    mouse.read_onboard(feature, &state, self.features.leds.is_some())?;
                (profiles, Some(onboard))
            }
            None => (vec![state.to_profile()], None),
        };
        device.profiles = profiles;
        self.onboard = onboard;
        self.state = state;
        Ok(())
    }
}

/// Unit tests live in `tests/unit/`, two levels up.
#[cfg(test)]
#[path = "../../tests/unit/hidpp20.rs"]
mod tests;
