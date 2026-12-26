//! Logitech receivers: one hidraw node shared by up to six paired devices.
//!
//! The receiver itself speaks HID++ 1.0 at device index `0xff`, through
//! registers rather than features. A register read is
//! `[0x10, 0xff, 0x83, register, sub, 0, 0]`; the reply is a long report
//! echoing `0x83, register, sub` then 16 bytes of data, or the short error
//! `[0x10, 0xff, 0x8f, 0x83, register, code, 0]`.
//!
//! Paired devices sit at device index = slot and speak HID++ 2.0 as usual.
//! The receiver answers for a slot whose device is asleep, so pairings can be
//! read without waking anything.
//!
//! Only Bolt is handled here. Unifying receivers are bound by
//! `hid-logitech-dj`, which gives each paired device a hidraw node of its own.

use std::time::{Duration, Instant};

use crate::descriptor::ReportDescriptor;
use crate::driver::hidpp20::{Hidpp20, Message};
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;

pub const LOGITECH_VENDOR: u16 = 0x046d;

/// Bolt receivers. `hid-logitech-dj` on 7.3 doesn't know them, so
/// `hid-generic` binds the receiver and the paired devices have no nodes.
pub const BOLT_RECEIVERS: [u16; 1] = [0xc548];

/// The receiver addressing itself, for register access. Same byte as
/// `DEVICE_INDEX_WIRED`, different meaning.
pub const RECEIVER_INDEX: u8 = 0xff;

/// Sub-ID of a long (16-byte) register read.
pub const READ_LONG_REGISTER: u8 = 0x83;
/// Sub-ID of a HID++ 1.0 error reply.
pub const HIDPP10_ERROR: u8 = 0x8f;

/// Receiver info: pairing data and names, per sub-register.
pub const REG_RECEIVER_INFO: u8 = 0xb5;
/// Bolt pairing info for a slot is `REG_RECEIVER_INFO` at `0x50 + slot`.
/// Unifying uses `0x20 + slot - 1` with another layout; a Bolt refuses that
/// with `ERR_INVALID_PARAM`.
pub const BOLT_PAIRING_INFO: u8 = 0x50;

/// Bolt pairing info, offsets into the reply's 16 data bytes.
///
/// ```text
/// 11 ff 83 b5 51 | 42 | 34 b0 | 27 20 7b 9b | ..
///                  │    │       └ serial
///                  │    └ wireless PID, little-endian
///                  └ low nibble: device kind
/// ```
pub const PAIRING_KIND: usize = 0;
pub const PAIRING_WPID: usize = 1;
/// The low nibble of the kind byte. The high nibble is something else.
pub const PAIRING_KIND_MASK: u8 = 0x0f;
/// Only verified value so far: the MX Master 3S says `0x42`.
pub const DEVICE_KIND_MOUSE: u8 = 0x02;

// HID++ 1.0 error codes, as seen on a Bolt.

/// Empty slot, for a pairing-info read.
pub const ERR_UNKNOWN_DEVICE: u8 = 0x08;
/// A sub-register this receiver doesn't have.
pub const ERR_INVALID_PARAM: u8 = 0x0b;
/// Paired, but no radio link right now (asleep, or not reconnected yet).
/// Comes back when talking to the device in the slot, not from registers.
pub const ERR_CONNECT_FAIL: u8 = 0x04;
/// Nothing paired at that index: a 2.0 ping to an empty slot gets this.
/// Unifying also gives it, at once, for a paired mouse whose radio is off,
/// where a Bolt says [`ERR_CONNECT_FAIL`]. Some wake by themselves (the
/// original MX Master, after about 1 s), so [`Hidpp20::wake`] retries it.
pub const ERR_RESOURCE_ERROR: u8 = 0x09;

pub const FIRST_SLOT: u8 = 1;
pub const LAST_SLOT: u8 = 6;

pub const REPORT_ID_SHORT: u8 = 0x10;
pub const REPORT_ID_LONG: u8 = 0x11;

pub const LONG_LEN: usize = 20;
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
pub const MAX_SKIPPED_REPORTS: usize = 1024;
/// One paired device, as the receiver remembers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pairing {
    /// 1..=6. Also the HID++ device index.
    pub slot: u8,
    /// Wireless PID. For Bolt devices it's the Bluetooth PID too, so it
    /// matches a `bluetooth:046d:<wpid>` database entry.
    pub wpid: u16,
    /// Masked with [`PAIRING_KIND_MASK`].
    pub kind: u8,
}

/// Decode a whole reply to a Bolt pairing-info read for `slot`, as it came
/// off the wire. `None` for an empty slot. Anything else that isn't a
/// pairing for `slot` is an error, including a reply for another slot.
pub fn parse_bolt_pairing(slot: u8, reply: &[u8]) -> Result<Option<Pairing>> {
    if !(FIRST_SLOT..=LAST_SLOT).contains(&slot) {
        return Err(Error::invalid(
            "slot",
            format!("{slot} is out of range 1..=6"),
        ));
    }
    match reply {
        [
            0x11,
            RECEIVER_INDEX,
            READ_LONG_REGISTER,
            REG_RECEIVER_INFO,
            ..,
        ] if reply.len() != LONG_LEN => Err(Error::invalid(
            "reply",
            format!("{} bytes, a long report is {LONG_LEN} length", reply.len()),
        )),
        [
            0x11,
            RECEIVER_INDEX,
            READ_LONG_REGISTER,
            REG_RECEIVER_INFO,
            sub,
            data @ ..,
        ] => {
            if *sub != BOLT_PAIRING_INFO + slot {
                return Err(Error::invalid("slot", "invalid paring info"));
            }
            let [kind, wpid_lo, wpid_hi, ..] = data else {
                return Err(Error::invalid("data", "invalid data from reply"));
            };
            let wpid = u16::from_le_bytes([*wpid_lo, *wpid_hi]);
            let kind = kind & PAIRING_KIND_MASK;
            Ok(Some(Pairing { slot, wpid, kind }))
        }
        [
            0x10,
            RECEIVER_INDEX,
            HIDPP10_ERROR,
            READ_LONG_REGISTER,
            REG_RECEIVER_INFO,
            ERR_UNKNOWN_DEVICE,
            ..,
        ] => Ok(None),
        [
            0x10,
            RECEIVER_INDEX,
            HIDPP10_ERROR,
            READ_LONG_REGISTER,
            REG_RECEIVER_INFO,
            code,
            ..,
        ] => Err(Error::Hidpp10 {
            sub_id: READ_LONG_REGISTER,
            register: REG_RECEIVER_INFO,
            code: *code,
        }),
        _ => Err(Error::invalid(
            "pairing reply",
            format!("{reply:#02x?} is not {slot}'s pairing info"),
        )),
    }
}

/// Send one long register read to the receiver and return the reply
/// report, success or HID++ 1.0 error, whole. Skips anything that isn't
/// the answer, the way `Hidpp20::request` does.
pub fn read_long_register(hidraw: &mut HidrawDevice, register: u8, sub: u8) -> Result<Vec<u8>> {
    let msg = Message {
        report_id: REPORT_ID_SHORT,
        device_index: RECEIVER_INDEX,
        feature_index: READ_LONG_REGISTER,
        function: register,
        params: vec![sub, 0, 0],
    };
    hidraw.write_output_report(&msg.to_bytes())?;
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut buf = [0u8; LONG_LEN];
    for _ in 0..MAX_SKIPPED_REPORTS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let n = hidraw.read_input_report_timeout(&mut buf, remaining)?;
        let reply = &buf[..n];
        match reply {
            [REPORT_ID_LONG, RECEIVER_INDEX, READ_LONG_REGISTER, r, s, ..]
                if *r == register && *s == sub =>
            {
                return Ok(reply.to_vec());
            }
            [
                REPORT_ID_SHORT,
                RECEIVER_INDEX,
                HIDPP10_ERROR,
                READ_LONG_REGISTER,
                r,
                ..,
            ] if *r == register => return Ok(reply.to_vec()),
            _ => continue,
        }
    }
    Err(Error::Other(format!(
        "no reply to register {register:#04x} after {MAX_SKIPPED_REPORTS} reports"
    )))
}

/// Every occupied slot, lowest first. Works with the devices asleep.
pub fn paired_devices(hidraw: &mut HidrawDevice) -> Result<Vec<Pairing>> {
    let mut found = Vec::new();
    for slot in FIRST_SLOT..=LAST_SLOT {
        found.extend(paired_device(hidraw, slot)?);
    }
    Ok(found)
}

/// What paired in `slot`, `None` if it's empty
pub fn paired_device(hidraw: &mut HidrawDevice, slot: u8) -> Result<Option<Pairing>> {
    let reply = read_long_register(hidraw, REG_RECEIVER_INFO, BOLT_PAIRING_INFO + slot)?;
    parse_bolt_pairing(slot, &reply)
}

/// Whether `add_receiver` should have this node. A Bolt shows up as four
/// hidraw nodes with the same vid/pid (keyboard, mouse, HID++, digitiser);
/// only the one whose descriptor carries HID++ (page `0xff00`, report `0x10`)
/// answers register reads. The rest stall the write with `EPIPE`.
pub fn is_receiver_node(vendor: u16, product: u16, descriptor: &ReportDescriptor) -> bool {
    vendor == LOGITECH_VENDOR
        && BOLT_RECEIVERS.contains(&product)
        && Hidpp20::is_hidpp_descriptor(descriptor)
}
