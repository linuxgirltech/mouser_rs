//! Logitech HID++ 2.0. Reference: <https://lekensteyn.nl/files/logitech/>
//!
//! `[report_id, device_index, feature_index, function|swid, ..params]`, padded.
//! Short is report `0x10` (7 bytes), long is `0x11` (20 bytes).
//!
//! The software ID must be non-zero; zero marks unsolicited notifications.
//! `feature_index` `0x8f` (1.0) or `0xff` (2.0) in a reply means error.
//! `device_index` is `0xff` wired, `0x01`..`0x06` behind a receiver.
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
use crate::{Dpi, ModelId, Resolution};

pub const REPORT_ID_SHORT: u8 = 0x10;
pub const REPORT_ID_LONG: u8 = 0x11;

pub const SHORT_LEN: usize = 7;
pub const LONG_LEN: usize = 20;

/// Directly wired over USB; receivers use 0x01 to 0x06.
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
pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;

/// The HID++ collection's usage page. Compare exactly.
const CONFIG_USAGE_PAGE: u16 = 0xff00;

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

/// Wired answers in about 1 ms, but a sleeping receiver device can take
/// hundreds. Sized for the slow case; it only matters when no reply is coming.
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
    /// Identifies our traffic in replies. Must be non-zero.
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
// directory, 0x01xx are the read-only factory copies. Only the reads here.

/// `[] -> [memory model, profile format, macro format, profile count,
/// factory profile count, button count, sector count, sector size (BE 2),
/// mechanical layout, various info]`
pub const ONBOARD_GET_DESCRIPTION: u8 = 0x00;
/// `[] -> [mode]`, one of the `ONBOARD_MODE_*`.
pub const ONBOARD_GET_MODE: u8 = 0x02;
/// `[] -> [sector (BE 2)]`: where the running profile lives, not its number.
pub const ONBOARD_GET_CURRENT_PROFILE: u8 = 0x04;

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
    /// As stored. How a mouse marks an unused slot hasn't been seen yet:
    /// both mice here fill all five.
    pub dpis: [u16; PROFILE_DPI_SLOTS],
    /// `None` when the byte is neither `00` nor `01`.
    pub angle_snapping: Option<bool>,
}

impl ProfileHeader {
    /// `sector` is a profile sector as read. Too short to reach
    /// [`PROFILE_ANGLE_SNAPPING`], or a report rate of 0 ms, is an error.
    pub fn parse(sector: &[u8]) -> Result<Self> {
        todo!()
    }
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
}

impl HostState {
    /// The one synthetic profile: index 0, active, one active and default
    /// resolution at the current DPI, and the current report rate. No buttons
    /// or LEDs until `0x8100`/`0x8070`.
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
        profile
    }
}

/// A HID++ conversation with one device.
pub struct Hidpp20<'a> {
    pub hidraw: &'a mut HidrawDevice,
    pub device_index: u8,
}

impl<'a> Hidpp20<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice, device_index: u8) -> Self {
        Self {
            hidraw,
            device_index,
        }
    }

    /// Ping until it answers, three tries at most. Returns the HID++ version
    /// as `(major, minor)`.
    ///
    /// A Bolt mouse idle for about 2 s dozes, and its next request takes
    /// 520-1040 ms (MX Master 3S), past [`REQUEST_TIMEOUT`]; once awake it's
    /// back to ~15 ms. Three tries cover 1.5 s. A device error (CONNECT_FAIL
    /// from a receiver whose mouse is out of range) is an answer, not retried.
    pub fn wake(&mut self) -> Result<(u8, u8)> {
        let ping = Message::short(
            self.device_index,
            PING_GET,
            ROOT_GET_PROTOCOL_VERSION,
            &[0, 0, PING_DATA],
        )?;
        for _ in 0..3 {
            match self.request(&ping) {
                Ok(reply) if reply.params[2] == PING_DATA => {
                    return Ok((reply.params[0], reply.params[1]));
                }
                Ok(_) => continue,
                Err(Error::Timeout { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(Error::Timeout {
            path: self.hidraw.path().to_path_buf(),
            waited: REQUEST_TIMEOUT * 3,
        })
    }

    /// Skips notifications (wrong device index or function), up to a limit.
    pub fn request(&mut self, message: &Message) -> Result<Message> {
        // Send the request
        let mut request = message.clone();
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
            // HID++, but not the answer to *our* request (a notification): skip it
            if !Self::is_reply_to(&reply, &request) {
                continue;
            }
            // Our answer. The device either said "error" or gave us a result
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

    /// The G502 has two nodes with one vid/pid; only one has page `0xff00`
    /// with report `0x10`.
    pub fn speaks_hidpp(hidraw: &HidrawDevice) -> Result<bool> {
        let descriptor = ReportDescriptor::parse(&hidraw.report_descriptor()?)?;
        Ok(Self::is_hidpp_descriptor(&descriptor))
    }

    /// The decision half of [`Hidpp20::speaks_hidpp`], apart from the ioctl
    /// so tests can feed it captured descriptors.
    pub fn is_hidpp_descriptor(descriptor: &ReportDescriptor) -> bool {
        descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.has_report(REPORT_ID_SHORT)
    }

    /// One `feature_index` lookup per field.
    pub fn features(&mut self) -> Result<Features> {
        let adjustable_dpi = self.feature_index(FEATURE_ADJUSTABLE_DPI)?;
        let report_rate = self.feature_index(FEATURE_REPORT_RATE)?;
        Ok(Features {
            adjustable_dpi,
            report_rate,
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
        verify_sector(&bytes)?;
        Ok(bytes)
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
        Ok(state)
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
    /// it points. Errors, a timeout included, are the caller's to judge.
    pub fn claim(hidraw: &mut HidrawDevice, slot: Option<u8>) -> Result<Option<Unlisted>> {
        if !Hidpp20::speaks_hidpp(hidraw)? {
            return Ok(None);
        };
        let device_index = slot.unwrap_or(DEVICE_INDEX_WIRED);
        let mut mouse = Hidpp20::new(hidraw, device_index);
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
    /// `FEATURE_ONBOARD_PROFILES` decides real profiles or one synthetic one.
    /// For now always the synthetic one, from [`HostState::to_profile`].
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        if !Hidpp20::speaks_hidpp(ctx.hidraw)? {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        }
        let device_index = ctx.slot.unwrap_or(DEVICE_INDEX_WIRED);
        let mut mouse = Hidpp20::new(ctx.hidraw, device_index);
        mouse.wake()?;
        let features = mouse.features()?;
        let state = mouse.read_state(&features)?;
        let info = ctx.hidraw.info();
        let mut device = Device::new(
            ModelId::new(info.bus, info.vendor, info.product),
            ctx.entry.name.clone(),
            self.id(),
        );
        device.device_type = ctx.entry.device_type;
        device.devnode = Some(ctx.hidraw.path().to_path_buf());
        device.profiles = vec![state.to_profile()];
        let backend = Hidpp20Backend {
            device_index,
            features,
            state,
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
    pub device_index: u8,
    pub features: Features,
    pub state: HostState,
}

impl DeviceBackend for Hidpp20Backend {
    /// Writes DPI and report rate if they differ from `state`, then updates it.
    fn commit(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        if !device.is_dirty() {
            return Ok(());
        }
        let mut mouse = Hidpp20::new(hidraw, self.device_index);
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

    /// Re-reads the state and rebuilds the profile. Drops staged changes.
    fn reload(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        let device_index = self.device_index;
        let mut mouse = Hidpp20::new(hidraw, device_index);
        mouse.wake()?;
        let state = mouse.read_state(&self.features)?;
        let profiles = vec![state.to_profile()];
        device.profiles = profiles;
        self.state = state;
        Ok(())
    }
}

/// Unit tests live in `tests/unit/`, two levels up.
#[cfg(test)]
#[path = "../../tests/unit/hidpp20.rs"]
mod tests;
