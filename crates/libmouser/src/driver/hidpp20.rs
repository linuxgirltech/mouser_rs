//! Logitech HID++ 2.0 — the driver most of the database needs.
//!
//! Protocol reference: <https://lekensteyn.nl/files/logitech/>
//!
//! ## Wire format
//!
//! Two packet sizes, distinguished by report ID. Every message is
//! `[report_id, device_index, feature_index, function_and_software_id,
//! ..params]`, padded to the full length.
//!
//! * short — report `0x10`, 7 bytes total, 3 param bytes
//! * long — report `0x11`, 20 bytes total, 16 param bytes
//!
//! The fourth byte packs the function in the high nibble and a software ID in
//! the low nibble. The software ID must be non-zero — zero marks device
//! notifications, which arrive unsolicited and must be skipped while waiting
//! for a reply. A reply whose `feature_index` is `0x8f` (HID++ 1.0) or `0xff`
//! (2.0) is an error, not a result.
//!
//! `device_index` is `0xff` for a directly-wired device; devices behind a
//! unifying receiver use `0x01`..`0x06`.
//!
//! ## Feature discovery
//!
//! Features are addressed by *index*, not ID, and indices differ per device.
//! The root feature is always index `0x00`: call function `0x00` with the
//! feature ID in the params to get its index. Index 0 back means the device
//! does not implement it.

use std::time::{Duration, Instant};

use crate::Error;
use crate::driver::{Driver, ProbeContext, ProbeResult};
use crate::error::Result;
use crate::hid::HidrawDevice;

pub const REPORT_ID_SHORT: u8 = 0x10;
pub const REPORT_ID_LONG: u8 = 0x11;

pub const SHORT_LEN: usize = 7;
pub const LONG_LEN: usize = 20;

/// Directly wired over USB; receivers use 0x01–0x06.
pub const DEVICE_INDEX_WIRED: u8 = 0xff;

/// Feature IDs. These are the ones a mouse driver needs first; there are many
/// more in the protocol reference.
pub const FEATURE_ROOT: u16 = 0x0000;
/// `IFeatureSet` — how many features, and which.
pub const FEATURE_FEATURE_SET: u16 = 0x0001;
/// `DeviceInfo` — firmware version strings.
pub const FEATURE_DEVICE_FW_VERSION: u16 = 0x0003;
pub const FEATURE_ADJUSTABLE_DPI: u16 = 0x2201;
pub const FEATURE_REPORT_RATE: u16 = 0x8060;
pub const FEATURE_COLOR_LED_EFFECTS: u16 = 0x8070;
pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;

/// Interface 2's usage page. Vendor-defined pages are 0xFF00..=0xFFFF; this
/// device uses the first. Its keyboard interface uses 0xFF01, so compare
/// exactly rather than testing the range.
const CONFIG_USAGE_PAGE: u16 = 0xff00;

/// How long to wait for a reply before giving up.
///
/// A wired G502 answers in about a millisecond. A device behind a Unifying
/// receiver may be asleep, and its first report after an idle period can take
/// hundreds of milliseconds — so this is sized for the slowest legitimate
/// case, not the common one. A generous value costs nothing on the happy
/// path: it only bounds the case where no reply is coming at all.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);

/// Runaway guard on the notification-skipping loop.
///
/// [`REQUEST_TIMEOUT`] is the real bound — this exists so a device emitting
/// reports faster than we can discard them cannot spin indefinitely inside
/// the deadline. Deliberately far above anything normal traffic produces: a
/// mouse polling at 1000 Hz can deliver several hundred reports inside the
/// timeout, and exhausting the budget during ordinary use would be a
/// spurious failure.
const MAX_SKIPPED_REPORTS: usize = 1024;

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

    /// Bytes before the parameters: report id, device index, feature index
    /// function-and-software-id.
    pub const HEADER_LEN: usize = 4;

    /// Build a short message, padding `params` to capacity and packing
    /// `function` with [`Message::SOFTWARE_ID`].
    pub fn short(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> Result<Self> {
        Self::new(REPORT_ID_SHORT, device_index, feature_index, function, params)
    }

    pub fn long(device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> Result<Self> {
        Self::new(REPORT_ID_LONG, device_index, feature_index, function, params)
    }

    fn new(report_id: u8, device_index: u8, feature_index: u8, function: u8, params: &[u8]) -> Result<Self> {
        let capacity = Self::param_len(report_id)?;
        if params.len() > capacity {
            return Err(Error::invalid("params", format!("{} bytes do not fit {capacity}", params.len())));
        }
        if function > 0x0f {
            return Err(Error::invalid("function", format!("{function:#04x} is not valid HID++")));
        }
        let mut padded = params.to_vec();
        padded.resize(capacity, 0);
        Ok(Self{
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
            _ => Err(Error::invalid("report id", format!("{report_id:#04x} is not HID++"))),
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

    /// Parse bytes read from the node. Reject unknown report IDs and buffers
    /// shorter than the report's full length.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let &[report_id, device_index, feature_index, function, ref rest @ ..] = bytes else {
            return Err(Error::invalid("report", format!("{} bytes is shorter than a HID++ header", bytes.len())));
        };
        let capacity = Self::param_len(report_id)?;
        if rest.len() < capacity {
            return Err(Error::invalid("report", format!("a {report_id:#04x} report needs {capacity} params, got {}", rest.len())));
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

    /// Send a request and read the matching reply.
    ///
    /// Skip reports that do not match on device index and function — those
    /// are notifications. Bound the number skipped so a chatty device cannot
    /// hang the caller.
    pub fn request(&mut self, message: &Message) -> Result<Message> {
        // Send the Request
        self.hidraw.write_output_report(&message.to_bytes())?;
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
            // HID++, yet not the and to *our* request (a notification): skip it
            if !Self::is_reply_to(&reply, message) {
                continue;
            }
            // Our answer. The device either said "error" or gave us a result
            if reply.is_error() {
                return Err(Error::Hidpp {
                    feature_index: message.feature_index,
                    function: message.function >> 4,
                    code: reply.params.get(1).copied().unwrap_or(0),
                });
            }
            return Ok(reply)
        }
        // Throw away 1024 reports and none of the was a reply
        Err(Error::Other(format!("no HID++ reply after skipping {MAX_SKIPPED_REPORTS} reports")))
    }

    /// Ask the root feature for the index a feature ID lives at.
    /// `None` when the device does not implement it.
    pub fn feature_index(&mut self, feature: u16) -> Result<Option<u8>> {
        // The root fetaure is always index 0, and asking for it woudl come back
        // as 0, which below means "not supported". Answer it directly here
        if feature == FEATURE_ROOT {
            return Ok(Some(0x00))
        }
        // Root feature (index 0x00), function 0x00 "getFeature", with the
        // feature ID as two big-endian bytes
        let request = Message::short(self.device_index, 0x00, 0x00, &feature.to_be_bytes())?;
        let reply = self.request(&request)?;
        // params[0] is the index; 0 means the device doesn't have the feature
        match reply.params[0] {
            0 => Ok(None),
            index => Ok(Some(index)),
        }
    }

    fn is_reply_to(reply: &Message, request: &Message) -> bool {
        if reply.device_index != request.device_index {
            return false;
        }
        if reply.is_error() {
            // Error layout: function holds the failed feature index, params[0]
            // the failed function|swid. Verified against a G502 HERO.
            reply.function == request.feature_index && reply.params.first() == Some(&request.function)
        } else {
            reply.feature_index == request.feature_index && reply.function == request.function
        }
    }
}

/// Not registered in `DriverRegistry::with_builtin` until `probe` works.
pub struct Hidpp20Driver;

impl Driver for Hidpp20Driver {
    fn id(&self) -> &'static str {
        "hidpp20"
    }

    /// Discover features, then turn them into profiles, resolutions, buttons
    /// and LEDs. `FEATURE_ONBOARD_PROFILES` is the one that decides whether
    /// the device has real profiles or a single synthetic one.
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult> {
        todo!()
    }
}

/// Unit tests live in `tests/unit/`, compiled in as a child module so they
/// can reach the private `Hidpp20::is_reply_to`. Two levels up, not one:
/// this file is in `src/driver/`.
#[cfg(test)]
#[path = "../../tests/unit/hidpp20.rs"]
mod tests;
