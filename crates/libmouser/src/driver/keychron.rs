//! Keychron configurable mice. `3434:d048` is the M5 8K, a vertical mouse.
//!
//! ## Provenance
//!
//! There is no prior art to port: no libratbag driver, no reverse-engineering
//! repository, no documented protocol. What exists is Keychron's own web
//! configurator at <https://launcher.keychron.com>, which drives these mice
//! over WebHID, and whose bundle is minified proprietary JavaScript.
//!
//! Everything in this module is either a byte sequence captured from real
//! hardware or a protocol fact — an opcode number, a field offset, a value
//! encoding. Facts are not copyrightable and are clean to reimplement. Their
//! code is not, and none of it has been copied. **Keep it that way**: extend
//! this driver from captured vectors, not by translating theirs.
//!
//! Captured 2026-11-29 from an M5 8K on firmware 1.0.4, wired. Each field
//! below was established by differential capture — change one setting in the
//! configurator, diff the reply — rather than by reading their source.
//!
//! ## Finding the node
//!
//! The M5 presents **five** hidraw nodes on one bus/vid/pid. The
//! configuration channel is the one declaring usage page
//! [`CONFIG_USAGE_PAGE`] and report [`REPORT_LONG_OUT`].
//!
//! Note that page: `0xFF_C1`, not the `0xFF00` that both `hidpp20` and `c18`
//! match. Keychron's other collections sit at `0xFF0B`, `0xFF02` and `0x8C`
//! — the last being the Bar Code Scanner page, borrowed for the 2.4G
//! receiver bridge. A "some vendor page" range test would match three of the
//! five and miss the bridge entirely. Compare exactly.
//!
//! ## Wire format
//!
//! Two channels on the one node, distinguished by report ID, carrying
//! different opcodes. See [`Channel`].
//!
//! ```text
//! long    out 0xB3 / in 0xB4    63-byte payload    queries, button maps
//! short   out 0xB5 / in 0xB6    20-byte payload    identity, setters
//! ```
//!
//! Opcode in payload byte 0, arguments after it, zero-padded to the channel
//! length. **No checksum anywhere**, and no leading-byte convention to get
//! wrong — unlike [`c18`], the device takes the payload verbatim on both
//! channels.
//!
//! [`c18`]: crate::driver::c18
//!
//! ## Replies
//!
//! Two different things come back, and they do not come back on the same
//! report:
//!
//! * **Query data** arrives on the channel's own in-report, with byte 0
//!   echoing the opcode.
//! * **Acknowledgements** arrive on [`REPORT_SHORT_IN`] *whichever channel
//!   sent the command*, as `[ACK_MARKER, status, opcode, ..]`. A `0x52`
//!   button write goes out on the long channel and is acknowledged on the
//!   short one.
//!
//! The vendor software pipelines: a reply may lag its request by a whole
//! exchange. Match on the echoed opcode, and on the index byte for the
//! opcodes that have one — never on arrival order. [`is_reply_to`] is the
//! predicate, and the same hazard `hidpp20` solves for notifications.
//!
//! ## Readback, and why this driver differs from `c18`
//!
//! Unlike the C-18, this device *can* be queried: [`OP_GET_BASE_INFO`]
//! returns the active profile, both polling rates, the DPI table and the
//! sensor configuration in one packet. So [`Driver::probe`] reads real state
//! instead of assuming factory defaults, and
//! [`DeviceBackend::reload`] can be implemented properly rather than left as
//! the trait's no-op.
//!
//! The configurator re-reads [`OP_GET_BASE_INFO`] after every write. Worth
//! copying: it turns a silent failure into a detectable one.
//!
//! ## Dialects
//!
//! The vendor software dispatches across four protocol variants, and they
//! are not merely different opcodes — the `4k` and `8k_nordic` ones use a
//! *different transport* (report ID 0, 64-byte buffers, and a checksum this
//! one does not have). See [`Dialect`]. Only [`Dialect::EightK`] has been
//! observed and only it is implemented; the rest exist so that adding an M6
//! or M8 is a new arm rather than an unpicking of assumptions.

use crate::descriptor::ReportDescriptor;
use crate::driver::{DeviceBackend, Driver, ProbeContext, ProbeResult};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;

// ------------------------------------------------------------- identifying ---

/// Usage page of the configuration collection.
///
/// Exact match, never a range: this device's own keyboard-ish collections
/// live at `0xFF0B` and `0xFF02`, one and nine away.
pub const CONFIG_USAGE_PAGE: u16 = 0xffc1;

// ------------------------------------------------------------------ channel ---

/// Output report carrying 63-byte commands.
pub const REPORT_LONG_OUT: u8 = 0xb3;
/// Input report carrying 63-byte replies.
pub const REPORT_LONG_IN: u8 = 0xb4;
/// Output report carrying 20-byte commands.
pub const REPORT_SHORT_OUT: u8 = 0xb5;
/// Input report carrying 20-byte replies, and **every** acknowledgement.
pub const REPORT_SHORT_IN: u8 = 0xb6;

/// Payload bytes in a long report, excluding the report ID.
pub const LONG_LEN: usize = 63;
/// Payload bytes in a short report, excluding the report ID.
pub const SHORT_LEN: usize = 20;

/// Which of the node's two command channels an opcode belongs to.
///
/// Not interchangeable: sending [`OP_SET_DPI`] on the long channel is not a
/// slower way of doing the same thing, it is a different command the device
/// will not recognise.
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
            Channel::Long => return REPORT_LONG_OUT,
            Channel::Short => return REPORT_SHORT_OUT,
        }
    }

    /// The report ID query data comes back on.
    ///
    /// Acknowledgements do **not** follow this — they always arrive on
    /// [`REPORT_SHORT_IN`].
    pub const fn in_report(self) -> u8 {
        match self {
            Channel::Long => return REPORT_LONG_IN,
            Channel::Short => return REPORT_SHORT_IN,
        }
    }

    /// Payload length, excluding the report ID byte.
    pub const fn payload_len(self) -> usize {
        match self {
            Channel::Long => return LONG_LEN,
            Channel::Short => return SHORT_LEN,
        }
    }
}

// ------------------------------------------------------------------ opcodes ---

/// Get firmware version and product name, both ASCII.
///
/// Reply: `04 06 "1.0.4" .. <len> "Keychron M5"`. The version also comes
/// back packed from [`OP_GET_DESCRIPTOR`], which is a useful cross-check —
/// two independent paths to the same value.
pub const OP_GET_VERSION: u8 = 0x04;

/// Get the active profile's whole configuration. See [`BaseInfo`].
pub const OP_GET_BASE_INFO: u8 = 0x06;

/// Get one button's mapping: `62 <index>`.
///
/// Reply: `62 <index> 00 <kind> <code>`.
pub const OP_GET_BUTTON: u8 = 0x62;

/// Set one button's mapping: `52 <index> 00 <kind> <code>`.
pub const OP_SET_BUTTON: u8 = 0x52;

/// Observed at connect as `61 00`, answering `61 01 61 01 04`. **Unknown.**
pub const OP_UNKNOWN_61: u8 = 0x61;

/// Get the device descriptor. See [`Descriptor`].
pub const OP_GET_DESCRIPTOR: u8 = 0x02;

/// Observed at connect as `0b 02`, answering `0b 00 09 03`. **Unknown.**
pub const OP_UNKNOWN_0B: u8 = 0x0b;

/// Set the active profile: `0e <index> <count>`.
pub const OP_SET_PROFILE: u8 = 0x0e;

/// Set the whole DPI table: `40 <active> <active> <active> <5×u16le> <count>`.
pub const OP_SET_DPI: u8 = 0x40;

/// Set the polling rate: `41 <index> <index> <rate table>`.
pub const OP_SET_POLLING_RATE: u8 = 0x41;

/// Set lift-off distance, sensor toggles and scroll direction in one packet:
/// `42 <lod> <lod_level> <sensor×4> <scroll_dir> ..`.
pub const OP_SET_SYS_FEATURES: u8 = 0x42;

/// Byte 0 of an acknowledgement, on [`REPORT_SHORT_IN`].
pub const ACK_MARKER: u8 = 0xe4;
/// Byte 1 of an acknowledgement. Only `0x00` has been observed; anything
/// else is treated as failure rather than guessed at.
pub const ACK_OK: u8 = 0x00;

// -------------------------------------------------- base info field offsets ---
//
// Offsets into an `OP_GET_BASE_INFO` reply. The reference capture, with the
// device on profile 1, 2000 Hz, DPI stage 3 of 5 at 2400, lift-off 2.0 mm:
//
//   06 00 32 32 02 78 05 08 07 60 09 80 0c 88 13 1e 05 03 78 e3

/// Active profile, 0-based.
pub const INFO_ACTIVE_PROFILE: usize = 1;
/// Polling state for the wired transport. High nibble is the rate index.
pub const INFO_POLLING_WIRED: usize = 2;
/// Polling state for the 2.4G transport, same encoding.
pub const INFO_POLLING_WIRELESS: usize = 3;
/// Active DPI level, 0-based into the table at [`INFO_DPI_TABLE`].
pub const INFO_ACTIVE_DPI: usize = 4;
/// First byte of [`NUM_RESOLUTIONS`] little-endian `u16` DPI values.
pub const INFO_DPI_TABLE: usize = 5;
/// Bits 0..=1 are the lift-off index; bits 2.. are the sensor flags.
pub const INFO_SENSOR: usize = 15;

/// Mask for the lift-off index within [`INFO_SENSOR`].
pub const LIFT_OFF_MASK: u8 = 0b0000_0011;
/// Shift for the sensor flags within [`INFO_SENSOR`].
pub const SENSOR_FLAGS_SHIFT: u32 = 2;

/// Bytes 16..=19 of a base-info reply, observed constant as `05 03 78 e3`
/// across every capture. **Not decoded.** Recorded so that a future capture
/// showing something else is recognisable as new information.
pub const INFO_UNDECODED_TAIL: [u8; 4] = [0x05, 0x03, 0x78, 0xe3];

// ------------------------------------------------------------- capabilities ---

/// Profiles, each with its own polling rate, DPI table and lift-off distance.
pub const NUM_PROFILES: usize = 5;

/// DPI stages, called resolutions in the D-Bus API.
///
/// The configurator exposes a `Levels` selector, so the count is adjustable
/// and this is the maximum rather than a fixed shape. Only 5 observed.
pub const NUM_RESOLUTIONS: usize = 5;

/// The M5 has no lighting at all — the configurator shows no lighting page.
pub const NUM_LEDS: usize = 0;

/// Button indices the configurator read back at connect.
///
/// **Not the full set.** The mouse diagram shows nine positions, but only
/// these five were queried, and the indices are not contiguous — so neither
/// a count nor a range can be inferred from them. Establish the real set by
/// walking [`OP_GET_BUTTON`] across indices before relying on a `NUM_BUTTONS`
/// constant.
pub const OBSERVED_BUTTON_INDICES: [u8; 5] = [0x01, 0x08, 0x09, 0x0a, 0x0b];

/// Report rates in Hz, indexed by their wire value.
///
/// Note the ceiling. `c18.rs` tops out at 1000 Hz, and anything in the shared
/// device model assuming that is the maximum is wrong for this device.
pub const REPORT_RATES: [u32; 6] = [125, 500, 1000, 2000, 4000, 8000];

/// Lift-off distances in micrometres, indexed by their wire value.
///
/// Indices 1 and 2 were observed directly; index 0 is inferred from the
/// configurator offering exactly three choices. Verify before trusting it.
pub const LIFT_OFF_DISTANCES_UM: [u32; 3] = [700, 1000, 2000];

/// Sensor toggle slots in an [`OP_SET_SYS_FEATURES`] packet.
///
/// Four slots for the three toggles the configurator shows — ripple control,
/// angle snap and motion sync. Which slot is which is **not** established:
/// the only capture has `01 01 00 01` with all three enabled in the UI, so
/// one slot is unused and the mapping is ambiguous. Toggle them one at a
/// time to resolve it.
pub const NUM_SENSOR_SLOTS: usize = 4;

/// DPI bounds, from the configurator's slider rather than from the wire.
///
/// The device was never asked to reject an out-of-range value, so treat
/// these as the vendor's limits and not as proven hardware limits.
pub const DPI_MIN: u32 = 50;
pub const DPI_MAX: u32 = 26_000;
pub const DPI_STEP: u32 = 50;

// ------------------------------------------------------------------ dialect ---

/// Which protocol variant a device speaks.
///
/// The vendor software selects between four. Only [`Dialect::EightK`] has
/// been observed, and the others differ in transport, not just opcodes:
/// `FourK` and `EightKNordic` use report ID 0 with 64-byte buffers and a
/// trailing checksum. Treat them as unimplemented rather than assuming they
/// are near misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Report `0xB3`/`0xB5`, no checksum. The M5 8K. The only one supported.
    EightK,
    OneK,
    FourK,
    EightKNordic,
}

impl Dialect {
    /// [`Error::Unsupported`] for every dialect but [`Dialect::EightK`].
    ///
    /// Called before the first exchange, so an unsupported device fails with
    /// something readable rather than by writing bytes it will not
    /// understand.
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
    /// Arguments following the opcode. Zero-padded to the channel's payload
    /// length by [`Request::to_bytes`].
    pub args: Vec<u8>,
}

impl Request {
    /// [`Error::invalid`] when `args` will not fit the channel, since a
    /// silently truncated argument list produces a command the device
    /// accepts and misinterprets.
    ///
    /// [`Error::invalid`]: crate::Error::invalid
    pub fn new(channel: Channel, opcode: u8, args: &[u8]) -> Result<Self> {
        let capacity = Channel::payload_len(channel) - 1;
        if args.len() > capacity {
            return Err(Error::invalid("args", format!("{} bytes do not fit {capacity} on {channel:?}", args.len())));
        }
        Ok(Self { channel, opcode, args: args.to_vec() })
    }

    /// `[opcode, ..args]`, zero-padded to [`Channel::payload_len`].
    ///
    /// The report ID is **not** included: it is passed separately to
    /// [`HidrawDevice::write_output_report`]'s caller. See
    /// [`Keychron::send`] for which byte goes where.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![
            self.opcode
        ];
        bytes.extend_from_slice(&self.args);
        bytes.resize(self.channel.payload_len(), 0);
        bytes
    }
}

/// True when `reply` answers `request`.
///
/// Byte 0 echoes the opcode. For the opcodes that take an index —
/// [`OP_GET_BUTTON`] and [`OP_SET_BUTTON`] — byte 1 echoes it, and must be
/// compared too: the configurator issues five button queries back to back
/// and their replies arrive interleaved with one another.
pub fn is_reply_to(reply: &[u8], request: &Request) -> bool {
    if reply.first() != Some(&request.opcode) {
        return false;
    }
    if matches!(request.opcode, OP_GET_BUTTON | OP_SET_BUTTON) {
        return reply.get(1) == request.args.first();
    }
    true
}

/// True when `reply` is an acknowledgement of `opcode`.
///
/// `[ACK_MARKER, ACK_OK, opcode, ..]`. A non-zero status byte is a failure,
/// so this is false for it — the caller reports the status rather than
/// treating the command as done.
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

impl BaseInfo {
    /// Parse a reply.
    ///
    /// Reject a buffer too short to hold every field rather than reading
    /// zeros out of the padding: a truncated read would otherwise look like
    /// a device reporting profile 0 at 125 Hz with no DPI stages.
    ///
    /// The polling bytes are nibble-packed — the rate index is the **high**
    /// nibble. Verified by switching 2000 Hz to 1000 Hz, which moved
    /// `32 32` to `22 22` and nothing else in the reply.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        todo!()
    }
}

/// What [`OP_GET_DESCRIPTOR`] reports.
///
/// Reference capture `02 04 00 34 34 48 d0 04 01 10 04`: protocol 4,
/// `3434:d048`, firmware 1.0.4. Note the firmware encoding — the minor and
/// patch digits share byte 7, as `major = [8]`, `minor = [7] >> 4`,
/// `patch = [7] & 0x0f`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub protocol: u16,
    pub vendor: u16,
    pub product: u16,
    pub firmware: (u8, u8, u8),
}

impl Descriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        todo!()
    }
}

// ------------------------------------------------------------ conversation ---

/// A configuration conversation with one Keychron mouse.
pub struct Keychron<'a> {
    pub hidraw: &'a mut HidrawDevice,
    pub dialect: Dialect,
}

impl<'a> Keychron<'a> {
    pub fn new(hidraw: &'a mut HidrawDevice, dialect: Dialect) -> Self {
        Self { hidraw, dialect }
    }

    /// Does this node speak the Keychron configuration protocol?
    ///
    /// Five nodes share this device's bus/vid/pid, so the database cannot
    /// pick one and this has to. [`CONFIG_USAGE_PAGE`] plus
    /// [`REPORT_LONG_OUT`]; compare the page exactly, for the reason in the
    /// module docs.
    pub fn speaks_keychron(hidraw: &HidrawDevice) -> Result<bool> {
        todo!()
    }

    /// Write a command and read the reply that answers it.
    ///
    /// Skip reports that fail [`is_reply_to`] — the device interleaves
    /// replies and the vendor software pipelines, so the next report to
    /// arrive is frequently not the answer. Bound the number skipped, and
    /// give the read a deadline: four of the five nodes on this device
    /// accept a write and never answer.
    ///
    /// Needs [`HidrawDevice::read_input_report_timeout`].
    pub fn request(&mut self, request: &Request) -> Result<Vec<u8>> {
        todo!()
    }

    /// Write a command and wait for its acknowledgement.
    ///
    /// The ACK arrives on [`REPORT_SHORT_IN`] whichever channel sent the
    /// command, so this cannot reuse [`Keychron::request`]'s report
    /// expectations. A non-zero status byte becomes [`Error::Commit`],
    /// carrying the opcode and the status — the two things that make it
    /// diagnosable.
    pub fn send(&mut self, request: &Request) -> Result<()> {
        todo!()
    }

    pub fn descriptor(&mut self) -> Result<Descriptor> {
        todo!()
    }

    pub fn base_info(&mut self) -> Result<BaseInfo> {
        todo!()
    }

    /// Write the whole DPI table and the active level.
    ///
    /// There is no per-level setter: [`OP_SET_DPI`] carries every level, so a
    /// caller changing one still has to send the others. Read them with
    /// [`Keychron::base_info`] first rather than assuming the cached copy is
    /// current — the mouse has buttons that change DPI behind our back.
    ///
    /// Values are plain little-endian `u16`, no calibration table.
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

    /// Read one button's mapping as `(kind, code)`.
    pub fn button(&mut self, index: u8) -> Result<(u8, u8)> {
        todo!()
    }

    pub fn set_button(&mut self, index: u8, kind: u8, code: u8) -> Result<()> {
        todo!()
    }
}

// ------------------------------------------------------------------- driver ---

/// Not registered in [`DriverRegistry::with_builtin`] until `probe` works.
///
/// [`DriverRegistry::with_builtin`]: crate::driver::DriverRegistry::with_builtin
pub struct KeychronDriver;

impl Driver for KeychronDriver {
    fn id(&self) -> &'static str {
        "keychron"
    }

    /// Read the device's real configuration and describe it.
    ///
    /// Unlike [`c18`], this does not synthesise defaults. Reject the node
    /// with `Error::ProbeFailed` if [`Keychron::speaks_keychron`] says no,
    /// then read [`Descriptor`] and [`BaseInfo`] and build [`NUM_PROFILES`]
    /// profiles from them.
    ///
    /// Only the active profile can be read at a time, so discovering all
    /// five means switching to each in turn — which is a visible change to
    /// the user's mouse. Decide deliberately whether probe should do that or
    /// report the active profile fully and the rest as unknown; silently
    /// cycling someone's profiles at plug-in is a surprising thing for a
    /// daemon to do.
    ///
    /// [`c18`]: crate::driver::c18
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        todo!()
    }
}

/// Per-device state.
///
/// Thinner than [`C18Backend`], which has to cache whole tables because its
/// device cannot be read back. This one can re-read, so it caches only what
/// is needed to write a complete [`OP_SET_DPI`] packet from a single changed
/// level.
///
/// [`C18Backend`]: crate::driver::c18::C18Backend
pub struct KeychronBackend {
    pub dialect: Dialect,
    pub base_info: BaseInfo,
}

impl DeviceBackend for KeychronBackend {
    /// Write whatever changed.
    ///
    /// Per-item `is_dirty` on `Resolution` and `Button` decides what to send.
    /// Note the asymmetry: a button is written individually by
    /// [`OP_SET_BUTTON`], but DPI is all-or-nothing, so one dirty resolution
    /// means sending the whole table.
    fn commit(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        todo!()
    }

    /// Re-read the device into `device`, discarding staged changes.
    ///
    /// The project's first real `reload`: every other driver here either
    /// cannot read back or has not needed to. [`OP_GET_BASE_INFO`] plus one
    /// [`OP_GET_BUTTON`] per button is the whole of it.
    fn reload(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
    ) -> Result<()> {
        todo!()
    }

    /// Switch profile immediately. [`OP_SET_PROFILE`] does this on its own,
    /// so there is no reason to make the caller wait for a commit.
    fn set_active_profile(
        &mut self,
        device: &mut crate::device::Device,
        hidraw: &mut HidrawDevice,
        index: u32,
    ) -> Result<()> {
        todo!()
    }
}

/// Unit tests live in `tests/unit/`, compiled in as a child module so they
/// can reach the private helpers. Two levels up: this file is in
/// `src/driver/`.
#[cfg(test)]
#[path = "../../tests/unit/keychron.rs"]
mod tests;
