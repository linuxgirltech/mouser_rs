//! Keychron mice. `3434:d048` is the M5 8K.
//!
//! No prior art. Every value here was captured from real hardware (M5 8K,
//! firmware 1.0.4, wired, 2026-11-29) by changing one setting in Keychron's
//! web configurator and diffing the reply. Their JavaScript is proprietary:
//! extend this from captures, never by translating their code.
//!
//! Five hidraw nodes share one vid/pid. The config node has usage page
//! `0xffc1` and report `0xb3`. Compare the page exactly: other collections sit
//! at `0xff0b`, `0xff02` and `0x8c`.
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
//! Only the 8K dialect is implemented. The 4K and Nordic ones use a different
//! transport (report 0, 64-byte buffers, a checksum).

use std::time::{Duration, Instant};

use crate::descriptor::ReportDescriptor;
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;

// ------------------------------------------------------------- identifying ---

/// Exact match only; neighbours sit at `0xff0b` and `0xff02`.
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

/// Get the active profile's whole configuration. See [`BaseInfo`].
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
// Byte 19 was `e3` on 2026-11-29 and `e4` on 2026-12-05. Not decoded.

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

/// Indices the configurator read or wrote. Walking [`OP_GET_BUTTON`] doesn't
/// find the real set: every index `0x00..=0x0f` answers. Known: `03` is the
/// back side button, `04` the front one.
pub const OBSERVED_BUTTON_INDICES: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x08, 0x09, 0x0a, 0x0b];

/// Factory default. The data bytes are ignored and survive a reset.
pub const BUTTON_KIND_DEFAULT: u8 = 0x00;
/// Data byte 0 is a HID button bitmask (`02` right, `04` middle, `08` back,
/// `10` forward); bytes 1 and 2 look like wheel and tilt, `02`/`fe`.
pub const BUTTON_KIND_MOUSE: u8 = 0x01;
/// `<modifier> <keycode>`: "keyboard key g" wrote `02 00 0a`.
pub const BUTTON_KIND_KEY: u8 = 0x02;
/// `<usage page> <usage..>`: brightness up wrote `08 0c 6f`. Seen with page
/// `07` as `07 08 19`, which reads as Super+V.
pub const BUTTON_KIND_SHORTCUT: u8 = 0x08;
// Unlabelled, guesses only: 3 (`ea`, consumer Volume Down?), 5 (`01`/`02`,
// DPI function; pressing it sent `e2` notifications), 9 (no data, disable?).


/// `62 <index> 00 <kind> <data, 3>`
pub const BUTTON_KIND: usize = 3;
pub const BUTTON_DATA: usize = 4;
pub const BUTTON_DATA_LEN: usize = 3;

pub const NUM_BUTTON_SLOTS: u8 = 16;

/// Indexed by wire value. Goes to 8000 Hz, so nothing shared should assume 1000 is the max.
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

/// Wired replies take a few ms, but a setter may write flash first. Only paid
/// when no reply is coming, so err long.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Runaway guard; the deadline is the real bound. The config node carries only
/// B4/B6, and hidraw queues at most 64 reports per open fd, so a backlog of
/// stale replies can't outgrow this.
const MAX_SKIPPED_REPORTS: usize = 64;

// ------------------------------------------------------------------ dialect ---

/// Only `EightK` has been seen. `FourK` and `EightKNordic` use report 0, 64-byte
/// buffers and a checksum, so they aren't near misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Report `0xB3`/`0xB5`, no checksum. The M5 8K. The only one supported.
    EightK,
    OneK,
    FourK,
    EightKNordic,
}

impl Dialect {
    /// `Error::Unsupported` for anything but `EightK`, before any bytes go out.
    pub fn check_supported(self) -> Result<()> {
        match self {
            Dialect::OneK => Err(Error::Unsupported("the 8k dialect this driver implements; it speaks 1K")),
            Dialect::FourK => Err(Error::Unsupported("the 8K dialect this driver implements; it speaks 4K - report id 0, 64-byte buffers, trailing checksum")),
            Dialect::EightKNordic => Err(Error::Unsupported("the 8K dialect this driver implements; it speaks 8K-Nordic - report id 0, 64-byte buffers, trailing checksum")),
            Dialect::EightK => Ok(()) 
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
            return Err(Error::invalid("args", format!("{} bytes do not fit {capacity} on {channel:?}", args.len())));
        }
        Ok(Self { channel, opcode, args: args.to_vec() })
    }

    /// `[opcode, ..args]`, zero-padded. The report ID goes separately.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![
            self.opcode
        ];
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

/// What [`OP_GET_BASE_INFO`] reports about the active profile.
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
            return Err(Error::invalid("base info", format!("{} bytes, need {}", bytes.len(), INFO_SENSOR + 1)));
        }

        let active_profile = bytes[INFO_ACTIVE_PROFILE];
        let polling_wired = bytes[INFO_POLLING_WIRED] >> 4;
        let polling_wireless = bytes[INFO_POLLING_WIRELESS] >> 4;
        let active_dpi = bytes[INFO_ACTIVE_DPI];
        let sensor = bytes[INFO_SENSOR];
        let lift_off = sensor & LIFT_OFF_MASK;
        let sensor_flags = sensor >> SENSOR_FLAGS_SHIFT; 
        let dpi: [u16; NUM_RESOLUTIONS] = core::array::from_fn(|i| le_u16(bytes, INFO_DPI_TABLE + 2 * i));
        
        Ok(Self { 
            active_profile, 
            polling_wired, 
            polling_wireless, 
            active_dpi, 
            dpi, 
            lift_off, 
            sensor_flags 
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
            return Err(Error::invalid("descriptor", format!("{} bytes, need {}", bytes.len(), DESC_FW_MAJOR + 1)));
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
            firmware: 
                (firmware_major, firmware_minor, firmware_patch) 
        })
    }
}

// ------------------------------------------------------------ conversation ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawButton {
    pub kind: u8,
    pub data: [u8; BUTTON_DATA_LEN],
}

impl RawButton {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let needed = BUTTON_DATA + BUTTON_DATA_LEN;
        if bytes.len() < needed {
            return Err(Error::invalid("button", format!("{} bytes, need {}", bytes.len(), needed)));
        }

        let kind = bytes[BUTTON_KIND];
        let data = core::array::from_fn(|i| bytes[BUTTON_DATA + i]);

        Ok(Self { kind, data })
    }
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

    /// Five nodes share the vid/pid, so this picks: exact page plus report `0xB3`.
    pub fn speaks_keychron(hidraw: &HidrawDevice) -> Result<bool> {
        todo!()
    }

    /// Skips replies to other requests, with a bound and a deadline: four of the
    /// five nodes accept writes and never answer.
    /// Needs [`HidrawDevice::read_input_report_timeout`].
    pub fn request(&mut self, request: &Request) -> Result<Vec<u8>> {
        self.dialect.check_supported()?;
        let mut frame = vec![request.channel.out_report()];
        frame.extend_from_slice(&request.to_bytes());
        let written = self.hidraw.write_output_report(&frame)?;
        if written != frame.len() {
            return Err(Error::Commit(format!("opcode {:#04x}: wrote {written} of {} bytes", request.opcode, frame.len())))
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut buf = [0u8; LONG_LEN + 1];
        for _ in 0..MAX_SKIPPED_REPORTS {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let n = self.hidraw.read_input_report_timeout(&mut buf, remaining)?;
            let report = &buf[..n];
            let Some((&id, payload)) = report.split_first() else { continue };
            if id != request.channel.in_report() {
                continue;
            }
            if !is_reply_to(payload, request) {
                continue;
            };
            return Ok(payload.to_vec());
        }
        Err(Error::Other(format!("no valid reply after skipping {MAX_SKIPPED_REPORTS} reports for opcode {:#04x}", request.opcode)))
    }

    /// ACKs arrive on [`REPORT_SHORT_IN`] whatever the channel. A non-zero status
    /// becomes `Error::Commit` with the opcode and status.
    pub fn send(&mut self, request: &Request) -> Result<()> {
        self.dialect.check_supported()?;
        let mut frame = vec![request.channel.out_report()];
        frame.extend_from_slice(&request.to_bytes());
        let written = self.hidraw.write_output_report(&frame)?;
        if written != frame.len() {
            return Err(Error::Commit(format!("opcode {:#04x}: wrote {written} of {} bytes", request.opcode, frame.len())));
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut buf = [0u8; LONG_LEN + 1];
        for _ in 0..MAX_SKIPPED_REPORTS {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let n = self.hidraw.read_input_report_timeout(&mut buf, remaining)?;
            let report = &buf[..n];
            let Some((&id, payload)) = report.split_first() else { continue };
            if id != REPORT_SHORT_IN {
                continue;
            }
            let [ACK_MARKER, status, opcode, ..] = payload else { continue };
            if *opcode != request.opcode {
                continue;
            } else if *status == ACK_OK {
                return Ok(());
            } else {
                return Err(Error::Commit(format!("opcode {:#04x} rejected, status {:#04x}", opcode, status)));
            }
        }
        Err(Error::Commit(format!("no valid reply after skipping {MAX_SKIPPED_REPORTS} reports for opcode {:#04x}", request.opcode)))
    }

    pub fn descriptor(&mut self) -> Result<Descriptor> {
        let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[])?;
        let payload = self.request(&request)?;
        Descriptor::parse(&payload)
    }

    // Using a reference to a vector for request. Capture shows `00`   
    pub fn base_info(&mut self) -> Result<BaseInfo> {
        let request = Request::new(Channel::Long, OP_GET_BASE_INFO, &[])?;
        let payload = self.request(&request)?;
        BaseInfo::parse(&payload)
    }

    /// No per-level setter, so every level goes out. Re-read first: the mouse's own
    /// buttons change DPI behind our back. Plain `u16` LE, no calibration.
    pub fn set_dpi(&mut self, levels: &[u16], active: u8) -> Result<()> {
        todo!()
    }

    /// `index` is into [`REPORT_RATES`], not a rate in Hz.
    pub fn set_report_rate(&mut self, index: u8) -> Result<()> {
        todo!()
    }

    /// Switch profile. The wire carries the count alongside the index.
    pub fn set_active_profile(&mut self, index: u8) -> Result<()> {
        todo!()
    }

    /// Read one button code as a RawButton
    pub fn button(&mut self, index: u8) -> Result<RawButton> {
        let request = Request::new(Channel::Long, OP_GET_BUTTON, &[index])?;
        let payload = self.request(&request)?;
        RawButton::parse(&payload)
    }

    pub fn set_button(&mut self, index: u8, raw: RawButton) -> Result<()> {
        todo!()
    }
}

// ------------------------------------------------------------------- driver ---

/// Not in `DriverRegistry::with_builtin` until probe works.
pub struct KeychronDriver;

impl Driver for KeychronDriver {
    fn id(&self) -> &'static str {
        "keychron"
    }

    /// Reads real state, unlike c18. Only the active profile can be read, so reading
    /// all five means visibly switching the user's profile. Decide on purpose.
    /// (The configurator sends `06` bare even on profile 2. `06 <n>` is untried.)
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        todo!()
    }
}

/// Caches only what a full `OP_SET_DPI` packet needs; the rest can be re-read.
pub struct KeychronBackend {
    pub dialect: Dialect,
    pub base_info: BaseInfo,
}

impl DeviceBackend for KeychronBackend {
    /// Buttons are written one at a time, but DPI is all or nothing.
    fn commit(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        todo!()
    }

    /// Base info plus one `OP_GET_BUTTON` per button. Drops staged changes.
    fn reload(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        todo!()
    }

    /// Immediate; `OP_SET_PROFILE` needs no commit.
    fn set_active_profile(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
        index: u32,
    ) -> Result<()> {
        todo!()
    }
}

/// Unit tests live in `tests/unit/`, two levels up.
#[cfg(test)]
#[path = "../../tests/unit/keychron.rs"]
mod tests;
