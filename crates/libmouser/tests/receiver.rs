//! Bolt receiver pairing info. Vectors captured from a `046d:c548` with an MX
//! Master 3S in slot 1 and slots 2-6 empty, mouse asleep at the time.

use libmouser::driver::receiver::{Pairing, parse_bolt_pairing};

/// `10 ff 83 b5 51 00 00`: read register 0xB5, sub 0x51 (Bolt pairing, slot 1).
const SLOT1_PAIRING: [u8; 20] = [
    0x11, 0xff, 0x83, 0xb5, 0x51, 0x42, 0x34, 0xb0, 0x27, 0x20, 0x7b, 0x9b, 0x01, 0x02, 0x02, 0x0a,
    0x01, 0x00, 0x00, 0x00,
];
/// Sub 0x52, slot 2: HID++ 1.0 error 0x08, UNKNOWN_DEVICE. The error doesn't
/// echo the sub-register, so it can't say which slot it's about.
const EMPTY_SLOT: [u8; 7] = [0x10, 0xff, 0x8f, 0x83, 0xb5, 0x08, 0x00];
/// Sub 0x20, the Unifying layout's slot 1: error 0x0b, INVALID_PARAM.
const UNIFYING_SUB_ON_BOLT: [u8; 7] = [0x10, 0xff, 0x8f, 0x83, 0xb5, 0x0b, 0x00];

#[test]
fn the_mx_master_3s_pairing_decodes() {
    assert_eq!(
        parse_bolt_pairing(1, &SLOT1_PAIRING).unwrap(),
        Some(Pairing { slot: 1, wpid: 0xb034, kind: 0x02 })
    );
}

#[test]
fn the_wireless_pid_is_little_endian() {
    // SPEC: `34 b0` on the wire is 0xb034, the PID in the MX Master 3S's
    // .device file. Read big-endian it would be 0x34b0 and match nothing.
    let pairing = parse_bolt_pairing(1, &SLOT1_PAIRING).unwrap().unwrap();
    assert_eq!(pairing.wpid, 0xb034);
}

#[test]
fn the_kind_keeps_only_the_low_nibble() {
    // SPEC: the byte is 0x42; 2 is mouse, the 4 is something else.
    let pairing = parse_bolt_pairing(1, &SLOT1_PAIRING).unwrap().unwrap();
    assert_eq!(pairing.kind, 0x02);
}

#[test]
fn an_empty_slot_is_none_not_an_error() {
    assert_eq!(parse_bolt_pairing(2, &EMPTY_SLOT).unwrap(), None);
}

#[test]
fn other_receiver_errors_are_errors() {
    // INVALID_PARAM means we asked the wrong question, not that the slot is empty.
    assert!(parse_bolt_pairing(1, &UNIFYING_SUB_ON_BOLT).is_err());
}

#[test]
fn a_reply_for_another_slot_is_rejected() {
    // SPEC: the reply echoes sub 0x51, so it's slot 1's even if we asked for 2.
    assert!(parse_bolt_pairing(2, &SLOT1_PAIRING).is_err());
}

#[test]
fn a_reply_for_another_register_is_rejected() {
    let mut reply = SLOT1_PAIRING;
    reply[3] = 0xb3;
    assert!(parse_bolt_pairing(1, &reply).is_err());
}

#[test]
fn an_error_about_another_register_is_not_an_empty_slot() {
    // SPEC: UNKNOWN_DEVICE, but for register 0xB3. Not ours to read as "empty".
    let reply = [0x10, 0xff, 0x8f, 0x83, 0xb3, 0x08, 0x00];
    assert!(parse_bolt_pairing(2, &reply).is_err());
}

#[test]
fn an_error_about_another_request_type_is_not_an_empty_slot() {
    // SPEC: the error's first byte names the failed sub-ID; 0x81 is a short
    // register read, not our long one.
    let reply = [0x10, 0xff, 0x8f, 0x81, 0xb5, 0x08, 0x00];
    assert!(parse_bolt_pairing(2, &reply).is_err());
}

#[test]
fn a_short_report_cannot_carry_a_pairing() {
    // SPEC: right header, but report 0x10 has 3 data bytes, not 16.
    let reply = [0x10, 0xff, 0x83, 0xb5, 0x51, 0x42, 0x34];
    assert!(parse_bolt_pairing(1, &reply).is_err());
}

#[test]
fn a_truncated_reply_is_rejected_not_indexed_past() {
    assert!(parse_bolt_pairing(1, &SLOT1_PAIRING[..7]).is_err());
    assert!(parse_bolt_pairing(1, &[]).is_err());
}

#[test]
fn a_long_report_cut_short_is_rejected_even_with_the_fields_present() {
    // SPEC: 8 of 20 bytes. Header, kind and wpid are all there, so only a
    // length check catches it. A bad `n` in `&buf[..n]` would look like this.
    assert!(parse_bolt_pairing(1, &SLOT1_PAIRING[..8]).is_err());
    assert!(parse_bolt_pairing(1, &SLOT1_PAIRING[..19]).is_err(), "one byte short");
}

#[test]
fn a_reply_from_a_paired_device_is_not_the_receiver() {
    // SPEC: device index 0x01 instead of 0xff; that's the mouse talking.
    let mut reply = SLOT1_PAIRING;
    reply[1] = 0x01;
    assert!(parse_bolt_pairing(1, &reply).is_err());
}

#[test]
fn slots_outside_1_to_6_are_rejected() {
    // SPEC: the echo matches the slot asked for, so only a range check fails these.
    let mut zero = SLOT1_PAIRING;
    zero[4] = 0x50;
    assert!(parse_bolt_pairing(0, &zero).is_err());
    let mut seven = SLOT1_PAIRING;
    seven[4] = 0x57;
    assert!(parse_bolt_pairing(7, &seven).is_err());
}
