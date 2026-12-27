//! Keychron mice. `3434:d048` is the M5 8K, `3434:d028` its Ultra-Link 8K
//! dongle, `3434:d03f` the M6.
//!
//! No prior art. Every value here was captured from real hardware by changing
//! one setting in Keychron's web configurator and diffing the reply: M5 8K fw
//! 1.0.4 wired (2026-11-29, 12-05), M6 (12-07), Ultra-Link fw 1.0.6 (12-09).
//! Their JavaScript is proprietary: extend this from captures, never by
//! translating their code.
//!
//! Five hidraw nodes share one vid/pid. The 8K config node has usage page
//! `0xffc1` and report `0xb3`. Compare the page exactly: other collections sit
//! at `0xff0b`, `0xff02`, `0xff60` (Ultra-Link) and `0x8c`.
//!
//! ```text
//! long    out 0xB3 / in 0xB4    63-byte payload    queries, button maps
//! short   out 0xB5 / in 0xB6    20-byte payload    identity, setters
//! ```
//!
//! Opcode in byte 0, args after, zero-padded. No checksum, no leading-byte trick.
//!
//! Query data comes back on the channel's own in-report. ACKs always come back
//! on `0xB6`, even for long-channel commands. The device answers in order; the
//! configurator only looks a reply behind because it sends the next request
//! before reading. Match on the echoed opcode (and index) anyway: a reply that
//! missed its deadline arrives during the next exchange, and `0xB6` also
//! carries [`NOTIFY_MARKER`] reports nobody asked for.
//!
//! Unlike the C18 this device can be read back, so probe reads real state and
//! `reload` works. The configurator re-reads base info after every write.
//!
//! Only the 8K dialect is implemented. The M6's 1K node is recognised, but
//! every request refuses it until its feature-report transport exists. The 4K
//! and Nordic ones use report 0, 64-byte buffers and a checksum.

use std::time::{Duration, Instant};

use crate::descriptor::ReportDescriptor;
use crate::device::Profile;
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;
use crate::types::ButtonAction;
use crate::{
    ActionType, Button, Device, DeviceEntry, Dpi, ModelId, Resolution, SpecialAction, hid_usage,
};

// ------------------------------------------------------------- identifying ---

/// Exact match only; neighbours sit at `0xff0b`, `0xff02` and `0xff60`.
pub const CONFIG_USAGE_PAGE: u16 = 0xffc1;

// ------------------------------------------------------------------ channel ---

/// Output report carrying 63-byte commands.
pub const REPORT_LONG_OUT: u8 = 0xb3;
/// Input report carrying 63-byte replies.
pub const REPORT_LONG_IN: u8 = 0xb4;
/// Output report carrying 20-byte commands.
pub const REPORT_SHORT_OUT: u8 = 0xb5;
/// Input report carrying 20-byte replies, and every ACK.
pub const REPORT_SHORT_IN: u8 = 0xb6;

/// Payload bytes in a long report, excluding the report ID.
pub const LONG_LEN: usize = 63;
/// Payload bytes in a short report, excluding the report ID.
pub const SHORT_LEN: usize = 20;

/// The two channels take different opcodes; they aren't interchangeable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// 63-byte payloads on `0xB3`/`0xB4`.
    Long,
    /// 20-byte payloads on `0xB5`/`0xB6`.
    Short,
}

impl Channel {
    /// The report ID a command on this channel is written to.
    pub const fn out_report(self) -> u8 {
        match self {
            Channel::Long => REPORT_LONG_OUT,
            Channel::Short => REPORT_SHORT_OUT,
        }
    }

    /// Query replies only. ACKs always arrive on [`REPORT_SHORT_IN`].
    pub const fn in_report(self) -> u8 {
        match self {
            Channel::Long => REPORT_LONG_IN,
            Channel::Short => REPORT_SHORT_IN,
        }
    }

    /// Payload length, excluding the report ID byte.
    pub const fn payload_len(self) -> usize {
        match self {
            Channel::Long => LONG_LEN,
            Channel::Short => SHORT_LEN,
        }
    }
}

// ------------------------------------------------------------------ opcodes ---

/// Firmware version and product name, ASCII: `04 06 "1.0.4" .. <len> "Keychron M5"`.
pub const OP_GET_VERSION: u8 = 0x04;

/// Get the active profile's whole configuration. See [`BaseInfo`]. `06 <n>`
/// gave the same reply for every n (2026-12-08), so other profiles can't be read.
pub const OP_GET_BASE_INFO: u8 = 0x06;

/// Get one button: `62 <index>`. Reply: `62 <index> 00 <kind> <data, up to 3>`.
/// See the `BUTTON_KIND_*` constants.
pub const OP_GET_BUTTON: u8 = 0x62;

/// Set one button's mapping: `52 <index> 00 <kind> <data..>`. Data bytes not
/// written keep their old value: `52 08 00 09` read back as `62 08 00 09 00 fe`.
pub const OP_SET_BUTTON: u8 = 0x52;

/// Sent bare at connect. Answered `61 02 61 01 04 00 00 68 01 10` with two
/// buttons remapped, all zeros after a reset. Possibly a count, then 5-byte
/// records led by `0x60 | index` (`61` = button 1, `68` = button 8). Unconfirmed.
pub const OP_UNKNOWN_61: u8 = 0x61;

/// Get the device descriptor. See [`Descriptor`].
pub const OP_GET_DESCRIPTOR: u8 = 0x02;

/// Seen at connect as `0b 02`, answers `0b 00 09 03`. Unknown.
pub const OP_UNKNOWN_0B: u8 = 0x0b;

/// Seen once as `0a 02`, answers `0a 00 78`. Unknown; see [`INFO_UNDECODED`].
pub const OP_UNKNOWN_0A: u8 = 0x0a;

/// The configurator's Reset button: `0f 00 00 01`, ACKed. Afterwards every
/// button reads kind [`BUTTON_KIND_DEFAULT`] with its data intact. DPI, rate,
/// lift-off and the active stage were untouched.
pub const OP_RESET: u8 = 0x0f;

/// Set the active profile: `0e <index> <count>`.
pub const OP_SET_PROFILE: u8 = 0x0e;

/// Set the whole DPI table: `40 <active> <active> <active> <5×u16le> <count>`.
/// All five slots go out even when `count` is lower; the device then stores
/// the unused ones as copies of the last used level.
pub const OP_SET_DPI: u8 = 0x40;

/// Set the polling rate: `41 <index> <index> 00 01 02 03 04 05 06`. The tail
/// was the same for every index tried (0-5).
pub const OP_SET_POLLING_RATE: u8 = 0x41;

/// `42 <lift-off> <ripple> <angle snap> <motion sync> 00 01 00 <x>`. Lift-off
/// is a [`LIFT_OFF_DISTANCES_UM`] index; toggles are [`SYS_FEATURE_ON`] or
/// [`SYS_FEATURE_OFF`]. `<x>` went `01` then `02` once, unlabelled; bytes 5-7
/// never changed. No base info byte for `<x>` has been found.
pub const OP_SET_SYS_FEATURES: u8 = 0x42;

/// Byte 0 of an acknowledgement, on [`REPORT_SHORT_IN`].
pub const ACK_MARKER: u8 = 0xe4;
/// Only `0x00` has been seen; anything else counts as a failure.
pub const ACK_OK: u8 = 0x00;

/// Byte 0 of a report on [`REPORT_SHORT_IN`] that nobody asked for. Each press
/// of the mouse's DPI button sent `e2 00 00 02 64 <active dpi> 03 05`. `64` may
/// be battery percent; the rest isn't decoded.
pub const NOTIFY_MARKER: u8 = 0xe2;

// -------------------------------------------------- base info field offsets ---
//
// Reference capture (profile 1, 2000 Hz, stage 3 of 5 at 2400, lift-off 2.0 mm):
//   06 00 32 32 02 78 05 08 07 60 09 80 0c 88 13 1e 05 03 78 e3
//
// The reply carries data past byte 20. On 2026-12-05 bytes 43..=49 were
// `00 01 02 03 04 05 06`, the same as the OP_SET_POLLING_RATE tail, and byte
// 50 was `05`. None of it is decoded.

/// Active profile, 0-based.
pub const INFO_ACTIVE_PROFILE: usize = 1;
/// Polling state for the wired transport. High nibble is the rate index. The
/// low nibble has matched the active DPI index in every capture (`32` at
/// index 2, `33` at index 3); a hypothesis, not decoded.
pub const INFO_POLLING_WIRED: usize = 2;
/// Polling state for the 2.4G transport, same encoding.
pub const INFO_POLLING_WIRELESS: usize = 3;
/// Active DPI level, 0-based into the table at [`INFO_DPI_TABLE`].
pub const INFO_ACTIVE_DPI: usize = 4;
/// First byte of [`NUM_RESOLUTIONS`] little-endian `u16` DPI values.
pub const INFO_DPI_TABLE: usize = 5;
/// Bits 0..=1 are the lift-off index; bits 2..=4 are the sensor flags.
pub const INFO_SENSOR: usize = 15;
/// Number of DPI stages: `05`, or `03` after a three-stage write.
pub const INFO_DPI_COUNT: usize = 16;

/// Mask for the lift-off index within [`INFO_SENSOR`].
pub const LIFT_OFF_MASK: u8 = 0b0000_0011;
/// Shift for the sensor flags within [`INFO_SENSOR`].
pub const SENSOR_FLAGS_SHIFT: u32 = 2;

/// Bytes 17-18, `03 78` in every capture. Not decoded. `0a 02` answers
/// `0a 00 78`, which may be the same `78`.
pub const INFO_UNDECODED: [u8; 2] = [0x03, 0x78];
// Byte 19 was `e3` on 2026-11-29, `e4` on 2026-12-05, `64` through the
// Ultra-Link. Battery? Not decoded.

// -------------------------------------------------- descriptor field offsets ---
//
// Reference capture: 02 04 00 34 34 48 d0 04 01 10 04

/// Protocol version, `u16` LE.
pub const DESC_PROTOCOL: usize = 1;
/// USB vendor ID, `u16` LE.
pub const DESC_VENDOR: usize = 3;
/// USB product ID, `u16` LE.
pub const DESC_PRODUCT: usize = 5;
/// High nibble is the minor version, low nibble the patch.
pub const DESC_FW_MINOR_PATCH: usize = 7;
/// Firmware major version.
pub const DESC_FW_MAJOR: usize = 8;

// ------------------------------------------------------------- capabilities ---

/// Profiles, each with its own polling rate, DPI table and lift-off distance.
pub const NUM_PROFILES: usize = 5;

/// The most stages. Fewer go out as a smaller count in [`OP_SET_DPI`]; the
/// stage count reads back at [`INFO_DPI_COUNT`].
pub const NUM_RESOLUTIONS: usize = 5;

/// No lighting on the M5.
pub const NUM_LEDS: usize = 0;

/// Factory default. The data bytes are ignored and survive a reset.
pub const BUTTON_KIND_DEFAULT: u8 = 0x00;
/// Data byte 0 is a HID button bitmask (`02` right, `04` middle, `08` back,
/// `10` forward); bytes 1 and 2 look like wheel and tilt, `02`/`fe`.
pub const BUTTON_KIND_MOUSE: u8 = 0x01;
/// `<modifier> <keyboard usage>`: "keyboard key g" wrote `02 00 0a`.
pub const BUTTON_KIND_KEY: u8 = 0x02;
/// `<usage page> <usage..>`: brightness up wrote `08 0c 6f`. Seen with page
/// `07` as `07 08 19`, which reads as Super+V.
pub const BUTTON_KIND_SHORTCUT: u8 = 0x08;
/// One Consumer-page usage: `e9` volume up, `ea` down. Labelled on the M6.
pub const BUTTON_KIND_CONSUMER: u8 = 0x03;
// Still guesses: 5 (`01`/`02`/`03`; the M6 labels `02` next DPI, `03`
// previous, but not whether they wrap), 9 (no data, disable?).

/// `62 <index> 00 <kind> <data, 3>`
pub const BUTTON_KIND: usize = 3;
pub const BUTTON_DATA: usize = 4;
pub const BUTTON_DATA_LEN: usize = 3;

pub const NUM_BUTTON_SLOTS: u8 = 16;

/// What a slot does at kind 0, from the M5 8K slot map (2026-12-26).
/// Aliases (05/06 = 0a/0b, 08/09 = 0d/0e) and the dead slots (07, 0c, 0f)
/// aren't listed; no `Buttons=` names them.
pub const DEFAULT_ACTIONS: [(u8, ButtonAction); 9] = [
    (0x00, ButtonAction::Button(1)),
    (0x01, ButtonAction::Button(3)),
    (0x02, ButtonAction::Button(2)),
    (0x03, ButtonAction::Button(4)),
    (0x04, ButtonAction::Button(5)),
    (0x0e, ButtonAction::Special(SpecialAction::WheelUp)),
    (0x0d, ButtonAction::Special(SpecialAction::WheelDown)),
    (0x0a, ButtonAction::Special(SpecialAction::WheelLeft)),
    (0x0b, ButtonAction::Special(SpecialAction::WheelRight)),
];

/// M6, kind 0. Slot map and evdev, 2026-12-27. Rear side button is 04 here, 03
/// on the M5. 08/09 tilt; 0a/0b side wheel, up scrolls right.
pub const DEFAULT_ACTIONS_M6: [(u8, ButtonAction); 11] = [
    (0x00, ButtonAction::Button(1)),
    (0x01, ButtonAction::Button(3)),
    (0x02, ButtonAction::Button(2)),
    (0x03, ButtonAction::Button(5)),
    (0x04, ButtonAction::Button(4)),
    (0x0e, ButtonAction::Special(SpecialAction::WheelUp)),
    (0x0d, ButtonAction::Special(SpecialAction::WheelDown)),
    (0x08, ButtonAction::Special(SpecialAction::WheelLeft)),
    (0x09, ButtonAction::Special(SpecialAction::WheelRight)),
    (0x0a, ButtonAction::Special(SpecialAction::WheelRight)),
    (0x0b, ButtonAction::Special(SpecialAction::WheelLeft)),
];

/// DPI actions. Data byte 0: 01 cycle, 02 next, 03 previous.
pub const BUTTON_KIND_DPI: u8 = 0x05;

/// Specials with a known wire form. Wheel bytes are signed, + up/right, as the
/// M5 8K's own wheel slots hold them. DPI: 01 pressed on the M5 8K (stages
/// wrapped 4 -> 0), 02 / 03 labelled next / previous on the M6.
pub const SPECIAL_CODES: [(SpecialAction, RawButton); 7] = [
    (
        SpecialAction::WheelUp,
        RawButton {
            kind: BUTTON_KIND_MOUSE,
            data: [0x00, 0x02, 0x00],
        },
    ),
    (
        SpecialAction::WheelDown,
        RawButton {
            kind: BUTTON_KIND_MOUSE,
            data: [0x00, 0xfe, 0x00],
        },
    ),
    (
        SpecialAction::WheelLeft,
        RawButton {
            kind: BUTTON_KIND_MOUSE,
            data: [0x00, 0x00, 0xfe],
        },
    ),
    (
        SpecialAction::WheelRight,
        RawButton {
            kind: BUTTON_KIND_MOUSE,
            data: [0x00, 0x00, 0x02],
        },
    ),
    (
        SpecialAction::ResolutionCycleUp,
        RawButton {
            kind: BUTTON_KIND_DPI,
            data: [0x01, 0x00, 0x00],
        },
    ),
    (
        SpecialAction::ResolutionUp,
        RawButton {
            kind: BUTTON_KIND_DPI,
            data: [0x02, 0x00, 0x00],
        },
    ),
    (
        SpecialAction::ResolutionDown,
        RawButton {
            kind: BUTTON_KIND_DPI,
            data: [0x03, 0x00, 0x00],
        },
    ),
];

/// Indexed by wire value. Goes to 8000 Hz, so nothing shared should assume 1000
/// is the max. A dialect takes the first [`DialectSpec::rate_count`].
pub const REPORT_RATES: [u32; 6] = [125, 500, 1000, 2000, 4000, 8000];

/// Indexed by wire value, one entry per value [`LIFT_OFF_MASK`] can hold, so
/// a decoded index can't run off the end. Not in size order: 0.7 mm is `3`
/// (2026-12-05). `0` has never been seen.
pub const LIFT_OFF_DISTANCES_UM: [Option<u32>; 4] = [None, Some(1000), Some(2000), Some(700)];

/// Bits of [`BaseInfo::sensor_flags`] (already shifted down). Set means on.
/// In [`OP_SET_SYS_FEATURES`] the same toggles are bytes 2, 3 and 4.
pub const SENSOR_RIPPLE_CONTROL: u8 = 0b001;
pub const SENSOR_ANGLE_SNAP: u8 = 0b010;
pub const SENSOR_MOTION_SYNC: u8 = 0b100;

/// Toggle values in [`OP_SET_SYS_FEATURES`]. Not 0/1.
pub const SYS_FEATURE_ON: u8 = 0x01;
pub const SYS_FEATURE_OFF: u8 = 0x02;

/// From the configurator's slider, not tested against the device.
pub const DPI_MIN: u32 = 50;
pub const DPI_MAX: u32 = 26_000;
pub const DPI_STEP: u32 = 50;

/// Wired replies take a few ms, 2.4G up to ~200 ms after idle, and a setter may
/// write flash first. Only paid when no reply is coming, so err long.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Runaway guard; the deadline is the real bound. The config node carries only
/// B4/B6, and hidraw queues at most 64 reports per open fd, so a backlog of
/// stale replies can't outgrow this.
const MAX_SKIPPED_REPORTS: usize = 64;

// ------------------------------------------------------------------ dialect ---

/// `EightK` and `OneK` have been seen; see [`DialectSpec`] for how they differ.
/// `FourK` and `EightKNordic` use report 0, 64-byte buffers and a checksum, so
/// they aren't near misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Report `0xB3`/`0xB5`, no checksum. The M5 8K, wired or through the
    /// Ultra-Link. The only one supported.
    EightK,
    /// Feature reports `0x51`/`0x52`. The M6 (`3434:d03f`), captured 2026-12-07.
    /// Recognised, not spoken yet.
    OneK,
    FourK,
    EightKNordic,
}

impl Dialect {
    /// `Error::Unsupported` for anything but `EightK`, before any bytes go out.
    pub fn check_supported(self) -> Result<()> {
        match self {
            Dialect::OneK => Err(Error::Unsupported(
                "the 8k dialect this driver implements; it speaks 1K",
            )),
            Dialect::FourK => Err(Error::Unsupported(
                "the 8K dialect this driver implements; it speaks 4K - report id 0, 64-byte buffers, trailing checksum",
            )),
            Dialect::EightKNordic => Err(Error::Unsupported(
                "the 8K dialect this driver implements; it speaks 8K-Nordic - report id 0, 64-byte buffers, trailing checksum",
            )),
            Dialect::EightK => Ok(()),
        }
    }
}

// ------------------------------------------------------------ dialect table ---
//
// What differs between dialects, as data. The commands above (`40 41 42 52 61
// 62`), the base info and descriptor layouts and `62 <index> 00 <kind> <data>`
// are shared. M6 capture: captures/keychron-m6/.

/// The 1K config node's usage page. The M5 8K has a `0x8c` node too (its 2.4G
/// bridge, `B1`/`B2` only), so also require feature report [`REPORT_1K_SHORT`].
pub const CONFIG_USAGE_PAGE_1K: u16 = 0x008c;

/// 1K: 20-byte feature report, both directions.
pub const REPORT_1K_SHORT: u8 = 0x51;
/// 1K: 64-byte feature report, both directions. Button commands.
pub const REPORT_1K_LONG: u8 = 0x52;
/// Payload bytes in [`REPORT_1K_LONG`], excluding the report ID. One more than
/// the 8K's [`LONG_LEN`].
pub const LONG_LEN_1K: usize = 64;
/// Payload bytes in [`REPORT_1K_SHORT`], excluding the report ID.
pub const SHORT_LEN_1K: usize = 20;

/// 1K descriptor: `06 01 00 34 34 3f d0 07 01 00 64 01`. Same layout as the
/// 8K's [`OP_GET_DESCRIPTOR`] reply; protocol 1 where the 8K says 4.
pub const OP_GET_DESCRIPTOR_1K: u8 = 0x06;
/// 1K base info, on the short report. Same layout as [`OP_GET_BASE_INFO`]
/// through byte 16; 20 bytes, so nothing past it.
pub const OP_GET_BASE_INFO_1K: u8 = 0x07;
/// 1K: `36` answers `36 09 03`, the payload the 8K's `0b 02` answers. Unknown.
pub const OP_UNKNOWN_36_1K: u8 = 0x36;
/// 1K factory reset: `43 08`. The configurator then sent `0b aa`, which took
/// ~460 ms to answer, and waited 3 s before reading again.
pub const OP_FACTORY_RESET_1K: u8 = 0x43;

/// How a dialect moves a command and its answer. Which variant decides what
/// `request()` and `send()` do; the fields are what they need to do it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Output report out, input report back, queued on the fd alongside
    /// anything else the device sends. Setters are ACKed on `ack_report`.
    Reports { ack_report: u8 },
    /// SET_FEATURE, then GET_FEATURE on the same report. Answers in the call,
    /// nothing queued. A setter's answer is the report ID alone: no status, so
    /// read back to confirm.
    Feature,
}

/// One channel's report IDs and payload length. Equal IDs on a feature
/// transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelSpec {
    pub out_report: u8,
    pub in_report: u8,
    /// Excluding the report ID.
    pub payload_len: usize,
}

/// Everything that differs between two dialects that share a command set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialectSpec {
    pub transport: Transport,
    pub long: ChannelSpec,
    pub short: ChannelSpec,
    pub get_descriptor: (Channel, u8),
    pub get_base_info: (Channel, u8),
    /// How many leading [`REPORT_RATES`] entries this dialect accepts.
    pub rate_count: usize,
    /// After the two rate indices in [`OP_SET_POLLING_RATE`], as captured.
    /// Looks like the accepted indices, but the 8K's has seven for six rates.
    pub polling_tail: &'static [u8],
    /// After the four sensor bytes in [`OP_SET_SYS_FEATURES`], as captured.
    pub sys_features_tail: &'static [u8],
}

impl DialectSpec {
    pub const fn channel(&self, channel: Channel) -> ChannelSpec {
        match channel {
            Channel::Long => self.long,
            Channel::Short => self.short,
        }
    }
}

/// M5 8K, 2026-11-29 and 2026-12-05. The Ultra-Link's config node is identical.
pub const EIGHT_K: DialectSpec = DialectSpec {
    transport: Transport::Reports {
        ack_report: REPORT_SHORT_IN,
    },
    long: ChannelSpec {
        out_report: REPORT_LONG_OUT,
        in_report: REPORT_LONG_IN,
        payload_len: LONG_LEN,
    },
    short: ChannelSpec {
        out_report: REPORT_SHORT_OUT,
        in_report: REPORT_SHORT_IN,
        payload_len: SHORT_LEN,
    },
    get_descriptor: (Channel::Short, OP_GET_DESCRIPTOR),
    get_base_info: (Channel::Long, OP_GET_BASE_INFO),
    rate_count: 6,
    polling_tail: &[0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
    // `<x>` was `02` in the latest capture, `01` once before.
    sys_features_tail: &[0x00, 0x01, 0x00, 0x02],
};

/// M6, 2026-12-07. Full-speed USB, so 1000 Hz is the ceiling.
pub const ONE_K: DialectSpec = DialectSpec {
    transport: Transport::Feature,
    long: ChannelSpec {
        out_report: REPORT_1K_LONG,
        in_report: REPORT_1K_LONG,
        payload_len: LONG_LEN_1K,
    },
    short: ChannelSpec {
        out_report: REPORT_1K_SHORT,
        in_report: REPORT_1K_SHORT,
        payload_len: SHORT_LEN_1K,
    },
    get_descriptor: (Channel::Short, OP_GET_DESCRIPTOR_1K),
    get_base_info: (Channel::Short, OP_GET_BASE_INFO_1K),
    rate_count: 3,
    polling_tail: &[0x00, 0x01, 0x02],
    sys_features_tail: &[0x00, 0x02],
};

impl Dialect {
    /// `None` for the dialects no capture covers yet.
    pub const fn spec(self) -> Option<&'static DialectSpec> {
        match self {
            Dialect::EightK => Some(&EIGHT_K),
            Dialect::OneK => Some(&ONE_K),
            Dialect::FourK | Dialect::EightKNordic => None,
        }
    }
}

// ------------------------------------------------------------------ request ---

/// One command, before it is serialised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub channel: Channel,
    pub opcode: u8,
    /// Arguments after the opcode, zero-padded by [`Request::to_bytes`].
    pub args: Vec<u8>,
}

impl Request {
    /// Rejects args that don't fit; a truncated command gets accepted and misread.
    pub fn new(channel: Channel, opcode: u8, args: &[u8]) -> Result<Self> {
        let capacity = Channel::payload_len(channel) - 1;
        if args.len() > capacity {
            return Err(Error::invalid(
                "args",
                format!("{} bytes do not fit {capacity} on {channel:?}", args.len()),
            ));
        }
        Ok(Self {
            channel,
            opcode,
            args: args.to_vec(),
        })
    }

    /// `[opcode, ..args]`, zero-padded. The report ID goes separately.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.opcode];
        bytes.extend_from_slice(&self.args);
        bytes.resize(self.channel.payload_len(), 0);
        bytes
    }
}

/// Match the echoed opcode, plus the echoed index for button get/set:
/// button replies arrive interleaved.
pub fn is_reply_to(reply: &[u8], request: &Request) -> bool {
    if reply.first() != Some(&request.opcode) {
        return false;
    }
    if matches!(request.opcode, OP_GET_BUTTON | OP_SET_BUTTON) {
        return reply.get(1) == request.args.first();
    }
    true
}

/// `[ACK_MARKER, ACK_OK, opcode, ..]`. A non-zero status is a failure.
pub fn is_ack_for(reply: &[u8], opcode: u8) -> bool {
    reply.first() == Some(&ACK_MARKER)
        && reply.get(1) == Some(&ACK_OK)
        && reply.get(2) == Some(&opcode)
}

// ---------------------------------------------------------------- base info ---

/// What [`OP_GET_BASE_INFO`] reports about the active profile. The stage count
/// at [`INFO_DPI_COUNT`] isn't kept; [`Keychron::read_profiles`] reads it raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseInfo {
    pub active_profile: u8,
    /// Rate index into [`REPORT_RATES`], wired transport.
    pub polling_wired: u8,
    /// Rate index into [`REPORT_RATES`], 2.4G transport.
    pub polling_wireless: u8,
    pub active_dpi: u8,
    pub dpi: [u16; NUM_RESOLUTIONS],
    /// Index into [`LIFT_OFF_DISTANCES_UM`].
    pub lift_off: u8,
    pub sensor_flags: u8,
}

/// Little-endian `u16` at `o`. Callers check the length first.
fn le_u16(bytes: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([bytes[o], bytes[o + 1]])
}

impl BaseInfo {
    /// Rejects a short buffer instead of reading zeros from the padding.
    /// Polling rate is the high nibble (2000 to 1000 Hz moved `32 32` to `22 22`).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < INFO_SENSOR + 1 {
            return Err(Error::invalid(
                "base info",
                format!("{} bytes, need {}", bytes.len(), INFO_SENSOR + 1),
            ));
        }

        let active_profile = bytes[INFO_ACTIVE_PROFILE];
        let polling_wired = bytes[INFO_POLLING_WIRED] >> 4;
        let polling_wireless = bytes[INFO_POLLING_WIRELESS] >> 4;
        let active_dpi = bytes[INFO_ACTIVE_DPI];
        let sensor = bytes[INFO_SENSOR];
        let lift_off = sensor & LIFT_OFF_MASK;
        let sensor_flags = sensor >> SENSOR_FLAGS_SHIFT;
        let dpi: [u16; NUM_RESOLUTIONS] =
            core::array::from_fn(|i| le_u16(bytes, INFO_DPI_TABLE + 2 * i));

        Ok(Self {
            active_profile,
            polling_wired,
            polling_wireless,
            active_dpi,
            dpi,
            lift_off,
            sensor_flags,
        })
    }
}

/// Reference: `02 04 00 34 34 48 d0 04 01 10 04` (protocol 4, `3434:d048`, fw 1.0.4).
/// Firmware: major = `[8]`, minor = `[7] >> 4`, patch = `[7] & 0x0f`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub protocol: u16,
    pub vendor: u16,
    pub product: u16,
    pub firmware: (u8, u8, u8),
}

impl Descriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < DESC_FW_MAJOR + 1 {
            return Err(Error::invalid(
                "descriptor",
                format!("{} bytes, need {}", bytes.len(), DESC_FW_MAJOR + 1),
            ));
        }

        let protocol = le_u16(bytes, DESC_PROTOCOL);
        let vendor = le_u16(bytes, DESC_VENDOR);
        let product = le_u16(bytes, DESC_PRODUCT);
        let firmware_major = bytes[DESC_FW_MAJOR];
        let firmware_minor = bytes[DESC_FW_MINOR_PATCH] >> 4;
        let firmware_patch = bytes[DESC_FW_MINOR_PATCH] & 0x0f;

        Ok(Self {
            protocol,
            vendor,
            product,
            firmware: (firmware_major, firmware_minor, firmware_patch),
        })
    }
}

// ------------------------------------------------------------ conversation ---

/// One button's code, as `62` returns it and `52` takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawButton {
    pub kind: u8,
    pub data: [u8; BUTTON_DATA_LEN],
}

impl RawButton {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let needed = BUTTON_DATA + BUTTON_DATA_LEN;
        if bytes.len() < needed {
            return Err(Error::invalid(
                "button",
                format!("{} bytes, need {}", bytes.len(), needed),
            ));
        }

        let kind = bytes[BUTTON_KIND];
        let data = core::array::from_fn(|i| bytes[BUTTON_DATA + i]);

        Ok(Self { kind, data })
    }
}

/// What a button code means. Anything not decoded yet is `Unknown`, including
/// kind 0: its data is whatever was last written, not the factory default.
pub fn decode_button(slot: u8, raw: RawButton) -> ButtonAction {
    match (raw.kind, raw.data) {
        (BUTTON_KIND_DEFAULT, _) => DEFAULT_ACTIONS
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, action)| action.clone())
            .unwrap_or(ButtonAction::Unknown),
        (BUTTON_KIND_MOUSE, [mask, _, _]) if mask.count_ones() == 1 => {
            ButtonAction::Button(mask.trailing_zeros() + 1)
        }
        (BUTTON_KIND_MOUSE, [0x00, _, _]) => SPECIAL_CODES
            .iter()
            .find(|(_, code)| code == &raw)
            .map(|(special, _)| ButtonAction::Special(*special))
            .unwrap_or(ButtonAction::Unknown),
        (BUTTON_KIND_DPI, [code, _, _]) => SPECIAL_CODES
            .iter()
            .find(|(_, entry)| entry.kind == BUTTON_KIND_DPI && entry.data[0] == code)
            .map(|(special, _)| ButtonAction::Special(*special))
            .unwrap_or(ButtonAction::Unknown),
        (BUTTON_KIND_KEY, [0x00, usage, _]) => hid_usage::keycode_from_keyboard(usage)
            .map(ButtonAction::Key)
            .unwrap_or(ButtonAction::Unknown),
        (BUTTON_KIND_CONSUMER, [usage, _, _]) => hid_usage::keycode_from_consumer(u16::from(usage))
            .map(ButtonAction::Key)
            .unwrap_or(ButtonAction::Unknown),
        _ => ButtonAction::Unknown,
    }
}

/// The wire form of `action`. `Err` when the device has no code we know for it.
/// Keys: keyboard usages up to `0x65` first, then a one-byte consumer usage,
/// then any keyboard usage.
pub fn encode_button(action: &ButtonAction) -> Result<RawButton> {
    match action {
        ButtonAction::Button(n @ 1..=8) => Ok(RawButton {
            kind: BUTTON_KIND_MOUSE,
            data: [1u8 << (*n - 1), 0x00, 0x00],
        }),
        ButtonAction::Button(n) => Err(Error::invalid(
            "button",
            format!("button {n} has no mask bit, the mouse kind holds buttons 1-8"),
        )),
        ButtonAction::Key(k) => {
            let kb = hid_usage::keyboard_from_keycode(*k);
            let cons = hid_usage::consumer_from_keycode(*k);
            match (kb, cons) {
                (Some(u), _) if u <= 0x65 => Ok(RawButton {
                    kind: BUTTON_KIND_KEY,
                    data: [0x00, u, 0x00],
                }),
                (_, Some(u)) if u8::try_from(u).is_ok() => Ok(RawButton {
                    kind: BUTTON_KIND_CONSUMER,
                    data: [u as u8, 0x00, 0x00],
                }),
                (Some(u), _) => Ok(RawButton {
                    kind: BUTTON_KIND_KEY,
                    data: [0x00, u, 0x00],
                }),
                (None, Some(u)) => Err(Error::invalid(
                    "key",
                    format!("keycode {k}: consumer usage {u:#06x} doesn't fit one byte"),
                )),
                (None, None) => Err(Error::invalid(
                    "key",
                    format!("keycode {k} isn't in either usage table"),
                )),
            }
        }
        ButtonAction::Special(s) => SPECIAL_CODES
            .iter()
            .find(|(special, _)| special == s)
            .map(|(_, raw)| *raw)
            .ok_or_else(|| {
                Error::invalid("button", format!("{s:?} has no wire form on this mouse"))
            }),
        _ => Err(Error::invalid(
            "button",
            format!("{action:?} has no wire form on this mouse"),
        )),
    }
}

fn button_slots(entry: &DeviceEntry) -> Result<Vec<u8>> {
    let failed = |message: String| Error::ProbeFailed {
        driver: "keychron".to_owned(),
        message,
    };
    let parsed = entry
        .get_hex_list("Buttons")
        .ok_or_else(|| failed("Buttons missing".to_owned()))?;
    let slots = parsed.map_err(failed)?;
    if let Some(bad) = slots.iter().find(|&&s| s >= NUM_BUTTON_SLOTS) {
        return Err(failed(format!(
            "Buttons: {bad:02x} isn't a slot (00..={:02x}",
            NUM_BUTTON_SLOTS - 1
        )));
    }
    Ok(slots)
}

/// The five profiles probe and reload expose. Only the active one can be read,
/// so it alone is filled; the other four are disabled and empty until switched
/// to. `buttons` is in [`OBSERVED_BUTTON_INDICES`] order. Pure, so tests can
/// feed captured replies.
pub fn profiles(
    info: &BaseInfo,
    dpi_count: usize,
    buttons: &[(u8, RawButton)],
) -> Result<Vec<Profile>> {
    if usize::from(info.active_profile) >= NUM_PROFILES {
        return Err(Error::invalid(
            "active profile",
            format!("{} is greater than {NUM_PROFILES}", info.active_profile),
        ));
    }
    if usize::from(info.polling_wired) >= REPORT_RATES.len() {
        return Err(Error::invalid(
            "polling wired",
            format!(
                "{} is past the last of {} rates",
                info.polling_wired,
                REPORT_RATES.len()
            ),
        ));
    }
    if dpi_count > NUM_RESOLUTIONS {
        return Err(Error::invalid(
            "dpi count",
            format!("{dpi_count} is not in {NUM_RESOLUTIONS}"),
        ));
    }
    if usize::from(info.active_dpi) >= dpi_count {
        return Err(Error::invalid(
            "active dpi",
            format!("{} is not in {dpi_count}", info.active_dpi),
        ));
    }
    let mut profile = Profile::new(u32::from(info.active_profile));
    profile.is_active = true;
    profile.report_rate = REPORT_RATES[usize::from(info.polling_wired)];
    profile.report_rates = REPORT_RATES.to_vec();
    profile.angle_snapping = if info.sensor_flags & SENSOR_ANGLE_SNAP != 0 {
        1
    } else {
        0
    };
    let mut profiles = Vec::new();
    for p in 0..NUM_PROFILES {
        let mut placeholder = Profile::new(p as u32);
        placeholder.disabled = true;
        profiles.push(placeholder);
    }
    let dpis: Vec<u32> = (DPI_MIN..=DPI_MAX).step_by(DPI_STEP as usize).collect();
    for i in 0..dpi_count {
        let mut res = Resolution::new(i as u32, Dpi::Single(u32::from(info.dpi[i])), dpis.clone());
        res.is_active = i == usize::from(info.active_dpi);
        res.is_default = i == usize::from(info.active_dpi);
        profile.resolutions.push(res);
    }
    let action_types = [ActionType::Button, ActionType::Special, ActionType::Key]
        .map(|t| t as u32)
        .to_vec();
    for (i, &raw) in buttons.iter().enumerate() {
        let mut button = Button::new(i as u32, action_types.clone());
        let (slot, raw) = raw;
        button.action = decode_button(slot, raw);
        profile.buttons.push(button);
    }
    profiles[usize::from(info.active_profile)] = profile;
    Ok(profiles)
}

/// A configuration conversation with one Keychron mouse.
pub struct Keychron<'a> {
    pub hidraw: &'a mut HidrawDevice,
    pub dialect: Dialect,
}

impl<'a> Keychron<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice, dialect: Dialect) -> Self {
        Self { hidraw, dialect }
    }

    /// The dialect this node's config collection speaks, `None` for the other
    /// nodes. See [`Keychron::config_dialect`].
    pub fn speaks_keychron(hidraw: &HidrawDevice) -> Result<Option<Dialect>> {
        let descriptor = ReportDescriptor::parse(&hidraw.report_descriptor()?)?;
        Ok(Self::config_dialect(&descriptor))
    }

    /// 8K only. Probe uses [`Keychron::config_dialect`] now; only tests call this.
    pub fn is_config_descriptor(descriptor: &ReportDescriptor) -> bool {
        descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.has_report(REPORT_LONG_OUT)
    }

    /// Which dialect a node's config collection speaks; `None` for every other
    /// node. Exact page plus a report only that dialect's config node has: the
    /// M6's node and the M5 8K's bridge both carry B1/B2 on 0x8C, only the
    /// M6's has 0x51.
    pub fn config_dialect(descriptor: &ReportDescriptor) -> Option<Dialect> {
        if descriptor.has_usage_page(CONFIG_USAGE_PAGE) && descriptor.has_report(REPORT_LONG_OUT) {
            Some(Dialect::EightK)
        } else if descriptor.has_usage_page(CONFIG_USAGE_PAGE_1K)
            && descriptor.has_report(REPORT_1K_SHORT)
        {
            Some(Dialect::OneK)
        } else {
            None
        }
    }

    /// Skips replies to other requests, with a bound and a deadline: four of the
    /// five nodes accept writes and never answer.
    pub fn request(&mut self, request: &Request) -> Result<Vec<u8>> {
        self.dialect.check_supported()?;
        let mut frame = vec![request.channel.out_report()];
        frame.extend_from_slice(&request.to_bytes());
        let written = self.hidraw.write_output_report(&frame)?;
        if written != frame.len() {
            return Err(Error::Commit(format!(
                "opcode {:#04x}: wrote {written} of {} bytes",
                request.opcode,
                frame.len()
            )));
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut buf = [0u8; LONG_LEN + 1];
        for _ in 0..MAX_SKIPPED_REPORTS {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let n = self.hidraw.read_input_report_timeout(&mut buf, remaining)?;
            let report = &buf[..n];
            let Some((&id, payload)) = report.split_first() else {
                continue;
            };
            if id != request.channel.in_report() {
                continue;
            }
            if !is_reply_to(payload, request) {
                continue;
            };
            return Ok(payload.to_vec());
        }
        Err(Error::Other(format!(
            "no valid reply after skipping {MAX_SKIPPED_REPORTS} reports for opcode {:#04x}",
            request.opcode
        )))
    }

    /// ACKs arrive on [`REPORT_SHORT_IN`] whatever the channel. A non-zero status
    /// becomes `Error::Commit` with the opcode and status.
    pub fn send(&mut self, request: &Request) -> Result<()> {
        self.dialect.check_supported()?;
        let mut frame = vec![request.channel.out_report()];
        frame.extend_from_slice(&request.to_bytes());
        let written = self.hidraw.write_output_report(&frame)?;
        if written != frame.len() {
            return Err(Error::Commit(format!(
                "opcode {:#04x}: wrote {written} of {} bytes",
                request.opcode,
                frame.len()
            )));
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut buf = [0u8; LONG_LEN + 1];
        for _ in 0..MAX_SKIPPED_REPORTS {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let n = self.hidraw.read_input_report_timeout(&mut buf, remaining)?;
            let report = &buf[..n];
            let Some((&id, payload)) = report.split_first() else {
                continue;
            };
            if id != REPORT_SHORT_IN {
                continue;
            }
            let [ACK_MARKER, status, opcode, ..] = payload else {
                continue;
            };
            if *opcode != request.opcode {
                continue;
            } else if *status == ACK_OK {
                return Ok(());
            } else {
                return Err(Error::Commit(format!(
                    "opcode {:#04x} rejected, status {:#04x}",
                    opcode, status
                )));
            }
        }
        Err(Error::Commit(format!(
            "no valid reply after skipping {MAX_SKIPPED_REPORTS} reports for opcode {:#04x}",
            request.opcode
        )))
    }

    pub fn descriptor(&mut self) -> Result<Descriptor> {
        let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[])?;
        let payload = self.request(&request)?;
        Descriptor::parse(&payload)
    }

    /// Sent bare, as the configurator does.
    pub fn base_info(&mut self) -> Result<BaseInfo> {
        let request = Request::new(Channel::Long, OP_GET_BASE_INFO, &[])?;
        let payload = self.request(&request)?;
        BaseInfo::parse(&payload)
    }

    /// No per-level setter, so every level goes out. Callers should re-read first.
    /// Plain `u16` LE, no calibration.
    pub fn set_dpi(&mut self, levels: &[u16], active: u8) -> Result<()> {
        if levels.len() > NUM_RESOLUTIONS {
            return Err(Error::invalid(
                "dpi",
                format!(
                    "levels length {} doesn't line up with {NUM_RESOLUTIONS}",
                    levels.len()
                ),
            ));
        }
        if usize::from(active) >= levels.len() {
            return Err(Error::invalid(
                "active DPI level",
                format!("{active} is past the last of {} levels", levels.len()),
            ));
        };
        for (i, &level) in levels.iter().enumerate() {
            let dpi = u32::from(level);
            if !(DPI_MIN..=DPI_MAX).contains(&dpi) {
                return Err(Error::invalid(
                    "dpi",
                    format!("stage {i}: {dpi} is outside {DPI_MIN}..={DPI_MAX}"),
                ));
            }
            if dpi % DPI_STEP != 0 {
                return Err(Error::invalid(
                    "dpi",
                    format!("stage {i}: {dpi} is not a multiple of {DPI_STEP}"),
                ));
            }
        }
        let mut args = Vec::with_capacity(14);
        args.extend_from_slice(&[active; 3]);
        let last = levels.last().copied().expect("validated non-empty");
        for slot in 0..NUM_RESOLUTIONS {
            let value = levels.get(slot).copied().unwrap_or(last);
            args.extend_from_slice(&value.to_le_bytes());
        }
        args.push(levels.len() as u8);
        let request = Request::new(Channel::Short, OP_SET_DPI, &args)?;
        self.send(&request)
    }

    /// `index` is into [`REPORT_RATES`], not a rate in Hz, and below the
    /// dialect's [`DialectSpec::rate_count`].
    pub fn set_report_rate(&mut self, index: u8) -> Result<()> {
        let spec = self
            .dialect
            .spec()
            .ok_or(Error::Unsupported("unsupported dialect found"))?;
        if usize::from(index) >= spec.rate_count {
            return Err(Error::invalid(
                "report rate",
                format!("{index:#04x}: out of bound of {}", spec.rate_count),
            ));
        }
        let mut args = Vec::with_capacity(9);
        args.extend_from_slice(&[index; 2]);
        args.extend_from_slice(spec.polling_tail);
        let request = Request::new(Channel::Short, OP_SET_POLLING_RATE, &args)?;
        self.send(&request)
    }

    /// Switch profile. The wire carries the count alongside the index.
    pub fn set_active_profile(&mut self, index: u8) -> Result<()> {
        if usize::from(index) >= NUM_PROFILES {
            return Err(Error::invalid(
                "active profile",
                format!("{index:#04x} out of bounds {}", NUM_PROFILES),
            ));
        }
        let count = NUM_PROFILES as u8;
        let args = [index, count];
        let request = Request::new(Channel::Short, OP_SET_PROFILE, &args)?;
        self.send(&request)
    }

    /// One button's code: `62 <index>`.
    pub fn button(&mut self, index: u8) -> Result<RawButton> {
        let request = Request::new(Channel::Long, OP_GET_BUTTON, &[index])?;
        let payload = self.request(&request)?;
        RawButton::parse(&payload)
    }

    /// `52 <index> 00 <kind> <data×3>`, any index below [`NUM_BUTTON_SLOTS`].
    pub fn set_button(&mut self, index: u8, raw: RawButton) -> Result<()> {
        if index >= NUM_BUTTON_SLOTS {
            return Err(Error::invalid(
                "button index",
                format!(
                    "{index:#04x} is past the last slot, {:#04x}",
                    NUM_BUTTON_SLOTS - 1
                ),
            ));
        }

        let args = [index, 0x00, raw.kind, raw.data[0], raw.data[1], raw.data[2]];
        let request = Request::new(Channel::Long, OP_SET_BUTTON, &args)?;
        self.send(&request)
    }

    /// Base info, every observed button, and the profiles built from them.
    /// Probe and reload both start here.
    pub fn read_profiles(&mut self, slots: &[u8]) -> Result<(BaseInfo, Vec<Profile>)> {
        let request = Request::new(Channel::Long, OP_GET_BASE_INFO, &[])?;
        let raw = self.request(&request)?;
        let base_info = BaseInfo::parse(&raw)?;
        let stage_count = usize::from(raw[INFO_DPI_COUNT]);
        let buttons = slots
            .iter()
            .map(|&i| self.button(i).map(|raw| (i, raw)))
            .collect::<Result<Vec<_>>>()?;
        let all_profiles = self::profiles(&base_info, stage_count, &buttons)?;

        Ok((base_info, all_profiles))
    }
}

// ------------------------------------------------------------------- driver ---
pub struct KeychronDriver;

impl Driver for KeychronDriver {
    fn id(&self) -> &'static str {
        "keychron"
    }

    /// Reads real state, unlike c18. Only the active profile can be read, so the
    /// other four come back disabled; see [`profiles`].
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        let slots = button_slots(ctx.entry)?;
        let Some(dialect) = Keychron::speaks_keychron(ctx.hidraw)? else {
            return Err(Error::ProbeFailed {
                driver: self.id().to_owned(),
                message: "not the configuration interface".to_owned(),
            });
        };

        let mut mouse = Keychron::new(ctx.hidraw, dialect);
        let (base_info, profiles) = mouse.read_profiles(&slots)?;

        let info = ctx.hidraw.info();
        let mut device = Device::new(
            ModelId::new(info.bus, info.vendor, info.product),
            ctx.entry.name.clone(),
            self.id(),
        );
        device.device_type = ctx.entry.device_type;
        device.devnode = Some(ctx.hidraw.path().to_path_buf());
        device.profiles = profiles;

        let backend = KeychronBackend {
            dialect,
            base_info,
            buttons: slots,
        };
        Ok(ProbeResult {
            device,
            backend: Box::new(backend),
        })
    }
}

/// Base info as last read or written. Commit diffs against it, and a full
/// `OP_SET_DPI` packet needs every level.
pub struct KeychronBackend {
    pub dialect: Dialect,
    pub base_info: BaseInfo,
    pub buttons: Vec<u8>,
}

impl DeviceBackend for KeychronBackend {
    /// Active profile only; changes staged on another are refused. DPI goes out
    /// whole, then dirty buttons one at a time, then the rate.
    fn commit(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        if !device.is_dirty() {
            return Ok(());
        }
        for profile in device.profiles.iter() {
            if profile.has_changes() && !profile.is_active {
                return Err(Error::invalid(
                    "profile",
                    format!(
                        "profile {} has staged changes, only the active profile can be written; switch to it first",
                        profile.index
                    ),
                ));
            }
        }
        let active = device
            .profiles
            .iter()
            .position(|p| p.is_active)
            .ok_or_else(|| Error::invalid("profile", "no active profile".to_string()))?;
        let profile = &device.profiles[active];
        let active_resolution = profile
            .resolutions
            .iter()
            .position(|r| r.is_active)
            .ok_or_else(|| {
                Error::invalid("active resolution", "no active resolution".to_string())
            })?;
        let active_report_rate = REPORT_RATES
            .iter()
            .position(|&hz| hz == profile.report_rate)
            .ok_or_else(|| {
                Error::invalid(
                    "report rate",
                    format!(
                        "{} Hz isn't one of {:?}",
                        profile.report_rate, profile.report_rates
                    ),
                )
            })?;
        let mut mouse = Keychron::new(hidraw, self.dialect);
        let dpi_changed = profile.resolutions.iter().any(|r| r.is_dirty)
            || active_resolution != usize::from(self.base_info.active_dpi);
        let buttons = profile
            .buttons
            .iter()
            .zip(self.buttons.iter().copied())
            .filter(|(button, _)| button.is_dirty)
            .map(|(button, index)| encode_button(&button.action).map(|raw| (index, raw)))
            .collect::<Result<Vec<_>>>()?;
        if dpi_changed {
            let levels = profile
                .resolutions
                .iter()
                .map(|r| {
                    u16::try_from(r.dpi.x())
                        .map_err(|_| Error::invalid("dpi", "no valid dpi".to_string()))
                })
                .collect::<Result<Vec<u16>>>()?;
            let last = levels.last().copied().ok_or_else(|| Error::InvalidValue {
                field: "dpi",
                message: "no dpi stages".to_string(),
            })?;
            mouse.set_dpi(&levels, active_resolution as u8)?;
            self.base_info.active_dpi = active_resolution as u8;
            self.base_info.dpi =
                std::array::from_fn(|slot| levels.get(slot).copied().unwrap_or(last));
        }
        for (index, raw) in buttons {
            mouse.set_button(index, raw)?;
        }
        if active_report_rate != usize::from(self.base_info.polling_wired) {
            mouse.set_report_rate(active_report_rate as u8)?;
            self.base_info.polling_wired = active_report_rate as u8;
        }
        device.clear_dirty();
        Ok(())
    }

    /// Base info plus one `OP_GET_BUTTON` per button. Drops staged changes.
    /// Reads everything first, so a failure leaves the device as it was.
    fn reload(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        let mut mouse = Keychron::new(hidraw, self.dialect);
        let (base_info, new_profiles) = mouse.read_profiles(&self.buttons)?;
        device.profiles = new_profiles;
        self.base_info = base_info;
        Ok(())
    }

    /// Immediate; `OP_SET_PROFILE` needs no commit. Then reloads, since only
    /// the active profile can be read.
    fn set_active_profile(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
        index: u32,
    ) -> Result<()> {
        let i = u8::try_from(index).map_err(|_| Error::NoSuchIndex {
            kind: "profile",
            index,
        })?;
        Keychron::new(hidraw, self.dialect).set_active_profile(i)?;
        self.reload(device, hidraw)
    }
}

/// Unit tests live in `tests/unit/`, two levels up.
#[cfg(test)]
#[path = "../../tests/unit/keychron.rs"]
mod tests;
