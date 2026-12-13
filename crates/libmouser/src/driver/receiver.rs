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

use crate::error::{Result, Error};
use crate::hid::HidrawDevice;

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

/// HID++ 1.0 error codes, as seen on a Bolt.
/// Empty slot, for a pairing-info read.
pub const ERR_UNKNOWN_DEVICE: u8 = 0x08;
/// A sub-register this receiver doesn't have.
pub const ERR_INVALID_PARAM: u8 = 0x0b;
/// Paired, but no radio link right now (asleep, or not reconnected yet).
/// Comes back when talking to the device in the slot, not from registers.
pub const ERR_CONNECT_FAIL: u8 = 0x04;
/// Nothing paired at that index. The 2.0 ping to an empty slot gets this.
pub const ERR_RESOURCE_ERROR: u8 = 0x09;

pub const FIRST_SLOT: u8 = 1;
pub const LAST_SLOT: u8 = 6;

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
        return Err(Error::invalid("slot", format!("{slot} is out of range 1..=6")));
    }
    match reply {
        [0x11, RECEIVER_INDEX, READ_LONG_REGISTER, REG_RECEIVER_INFO, sub, data @ ..] => {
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
        [0x10, RECEIVER_INDEX, HIDPP10_ERROR, READ_LONG_REGISTER, REG_RECEIVER_INFO, ERR_UNKNOWN_DEVICE, ..] => Ok(None),
        [0x10, RECEIVER_INDEX, HIDPP10_ERROR, READ_LONG_REGISTER, REG_RECEIVER_INFO, code, ..] => Err(Error::Hidpp10 { 
            sub_id: READ_LONG_REGISTER, 
            register: REG_RECEIVER_INFO, 
            code: *code }),
        _ => Err(Error::invalid("pairing reply", format!("{reply:#02x?} is not {slot}'s pairing info"))),

    }
}

/// Send one long register read to the receiver and return the reply
/// report, success or HID++ 1.0 error, whole. Skips anything that isn't
/// the answer, the way `Hidpp20::request` does.
pub fn read_long_register(hidraw: &mut HidrawDevice, register: u8, sub: u8) -> Result<Vec<u8>> {
    todo!()
}

/// Every occupied slot, lowest first. Works with the devices asleep.
pub fn paired_devices(hidraw: &mut HidrawDevice) -> Result<Vec<Pairing>> {
    todo!()
}
