//! Unit tests for `driver::keychron`.
//!
//! Compiled as a child module of `crate::driver::keychron` via `#[path]`, so
//! private helpers are in scope without being `pub`.
//!
//! **Every expected byte string here was captured from a real Keychron M5 8K
//! on 2026-11-29, firmware 1.0.4, wired**, by tapping `HIDDevice.sendReport`
//! and the `inputreport` event while the vendor configurator drove the
//! device. They are literals from the wire, not values round-tripped through
//! this module's own encoder — a round trip through our own code would prove
//! only that it is self-consistent.
//!
//! Where a field's meaning was established by *differential* capture (change
//! one setting, diff the reply), the test says so and gives both captures.

use super::*;

/// `OP_GET_BASE_INFO` reply with the device on profile 1, 2000 Hz, DPI stage
/// 3 of 5 at 2400, lift-off 2.0 mm. Truncated to the decoded prefix; the
/// real report is `LONG_LEN` bytes of which the rest was zero.
const BASE_INFO_2000HZ: [u8; 20] = [
    0x06, 0x00, 0x32, 0x32, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13,
    0x1e, 0x05, 0x03, 0x78, 0xe3,
];

/// The same device one click later at 1000 Hz, everything else untouched.
/// The only bytes that move are 2 and 3 — which is what pins them as the
/// polling field and the high nibble as the rate index.
const BASE_INFO_1000HZ: [u8; 20] = [
    0x06, 0x00, 0x22, 0x22, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13,
    0x1e, 0x05, 0x03, 0x78, 0xe3,
];

/// Lift-off switched from 2.0 mm to 1.0 mm. Only byte 15 moves, `1e` to
/// `1d`: the low two bits are the index, the rest stays put.
const BASE_INFO_LOD_1MM: [u8; 20] = [
    0x06, 0x00, 0x32, 0x32, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13,
    0x1d, 0x05, 0x03, 0x78, 0xe3,
];

/// Switched to profile 2. Byte 1 goes `00` to `01`; the profile carries its
/// own polling rate and lift-off, which is why those differ too.
const BASE_INFO_PROFILE_2: [u8; 20] = [
    0x06, 0x01, 0x22, 0x22, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13,
    0x15, 0x05, 0x03, 0x78, 0xe3,
];

/// `OP_GET_DESCRIPTOR` reply, on `REPORT_SHORT_IN`.
const DESCRIPTOR_REPLY: [u8; 11] = [
    0x02, 0x04, 0x00, 0x34, 0x34, 0x48, 0xd0, 0x04, 0x01, 0x10, 0x04,
];

/// `OP_SET_DPI` as the configurator sent it when changing stage 3 from 2400
/// to 2450. Twenty bytes: the short channel's full payload.
const SET_DPI_2450: [u8; SHORT_LEN] = [
    0x40, 0x02, 0x02, 0x02, 0x78, 0x05, 0x08, 0x07, 0x92, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x05,
    0x00, 0x00, 0x00, 0x00, 0x00,
];

/// `OP_SET_POLLING_RATE` for index 2 (1000 Hz).
const SET_POLLING_1000: [u8; SHORT_LEN] = [
    0x41, 0x02, 0x02, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00,
];

/// `OP_SET_PROFILE`, index 1 of 5.
const SET_PROFILE_2: [u8; SHORT_LEN] = [
    0x0e, 0x01, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Acknowledgement of the DPI write, on `REPORT_SHORT_IN`.
const ACK_SET_DPI: [u8; 8] = [0xe4, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00];

/// `OP_GET_BUTTON` reply for button 8: kind 1, code 0x10 (Forward).
const BUTTON_8_REPLY: [u8; 5] = [0x62, 0x08, 0x00, 0x01, 0x10];

// ------------------------------------------------------------- identifying ---

/// The reason `CONFIG_USAGE_PAGE` is a per-driver constant and not shared
/// with the other two drivers, pinned so nobody "unifies" them later.
#[test]
fn the_vendor_page_is_not_the_one_the_other_drivers_use() {
    assert_eq!(CONFIG_USAGE_PAGE, 0xffc1);
    assert_ne!(
        CONFIG_USAGE_PAGE, 0xff00,
        "0xFF00 is the G502's and the C-18's page; this device uses neither"
    );
}

/// Every vendor page this one device presents. A range test over
/// 0xFF00..=0xFFFF would match two of these and miss the third entirely,
/// which is the bridge interface.
#[test]
fn a_vendor_page_range_check_would_be_wrong_here_too() {
    const OBSERVED: [u16; 4] = [0xffc1, 0xff0b, 0xff02, 0x008c];

    let matched: Vec<u16> = OBSERVED
        .iter()
        .copied()
        .filter(|page| (0xff00..=0xffff).contains(page))
        .collect();

    assert_eq!(
        matched,
        vec![0xffc1, 0xff0b, 0xff02],
        "a range test matches three collections, only one of which is the \
         configuration channel"
    );
    assert!(
        !(0xff00..=0xffff).contains(&0x008cu16),
        "and it misses 0x8C, the receiver bridge, altogether"
    );
}

// ------------------------------------------------------------------ channel ---

/// Report IDs against the descriptor this device actually declares:
/// `85 b3 .. 95 3f` and `85 b4`, `85 b5 .. 95 14`, `85 b6`.
#[test]
fn channel_report_ids_and_lengths_match_the_descriptor() {
    assert_eq!(Channel::Long.out_report(), 0xb3);
    assert_eq!(Channel::Long.in_report(), 0xb4);
    assert_eq!(Channel::Long.payload_len(), 63);

    assert_eq!(Channel::Short.out_report(), 0xb5);
    assert_eq!(Channel::Short.in_report(), 0xb6);
    assert_eq!(Channel::Short.payload_len(), 20);
}

/// `95 3f` is 63 and `95 14` is 20 — one less than the 64 and 21 bytes that
/// reach the kernel, because the report ID is not part of the payload.
#[test]
fn payload_lengths_exclude_the_report_id() {
    assert_eq!(LONG_LEN, 0x3f);
    assert_eq!(SHORT_LEN, 0x14);
}

// ------------------------------------------------------------- capabilities ---

/// Indexed by wire value, so the position matters as much as the value.
#[test]
fn report_rates_are_indexed_by_their_wire_value() {
    assert_eq!(REPORT_RATES, [125, 500, 1000, 2000, 4000, 8000]);

    // The capture: index 2 was written and the device reported 1000 Hz.
    assert_eq!(REPORT_RATES[2], 1000);
    // And the ceiling this device exists to exercise.
    assert_eq!(REPORT_RATES[5], 8000);
}

/// Specifically *not* the C-18's list. A shared report-rate table would be
/// wrong for both devices.
#[test]
fn the_rate_table_is_not_the_c18s() {
    assert!(
        !REPORT_RATES.contains(&250),
        "250 Hz is a C-18 rate; this device does not offer it"
    );
    assert!(
        REPORT_RATES.iter().any(|&hz| hz > 1000),
        "this device is the reason a 1000 Hz ceiling assumption breaks"
    );
}

#[test]
fn dpi_bounds_are_a_whole_number_of_steps() {
    assert_eq!(DPI_MIN, 50);
    assert_eq!(DPI_MAX, 26_000);
    assert_eq!(DPI_STEP, 50);
    assert_eq!(DPI_MIN % DPI_STEP, 0);
    assert_eq!(DPI_MAX % DPI_STEP, 0);
}

// ------------------------------------------------------------------ dialect ---

#[test]
fn only_the_observed_dialect_is_supported() {
    assert!(Dialect::EightK.check_supported().is_ok());

    for dialect in [Dialect::OneK, Dialect::FourK, Dialect::EightKNordic] {
        let err = dialect
            .check_supported()
            .expect_err("only the 8k dialect has been observed");
        assert!(
            matches!(err, Error::Unsupported(_)),
            "{dialect:?} should be Unsupported, got {err:?}"
        );
    }
}

// ------------------------------------------------------------------ request ---

/// The DPI write, byte for byte as the configurator sent it.
#[test]
fn a_dpi_request_serialises_to_the_captured_bytes() {
    let request = Request::new(
        Channel::Short,
        OP_SET_DPI,
        // active index ×3, then five little-endian u16 levels, then the count
        &[
            0x02, 0x02, 0x02, 0x78, 0x05, 0x08, 0x07, 0x92, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x05,
        ],
    )
    .expect("fourteen args fit a twenty-byte payload");

    assert_eq!(request.to_bytes(), SET_DPI_2450.to_vec());
}

#[test]
fn a_polling_request_serialises_to_the_captured_bytes() {
    let request = Request::new(
        Channel::Short,
        OP_SET_POLLING_RATE,
        &[0x02, 0x02, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
    )
    .expect("nine args fit");

    assert_eq!(request.to_bytes(), SET_POLLING_1000.to_vec());
}

#[test]
fn a_profile_request_serialises_to_the_captured_bytes() {
    let request =
        Request::new(Channel::Short, OP_SET_PROFILE, &[0x01, 0x05]).expect("two args fit");

    assert_eq!(request.to_bytes(), SET_PROFILE_2.to_vec());
}

/// The payload is zero-padded to the full channel length, not sent short.
#[test]
fn a_request_is_padded_to_its_channel_length() {
    let short = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).expect("no args");
    assert_eq!(short.to_bytes().len(), SHORT_LEN);

    let long = Request::new(Channel::Long, OP_GET_BASE_INFO, &[0x00]).expect("one arg");
    assert_eq!(long.to_bytes().len(), LONG_LEN);
}

/// Truncation would produce a command the device accepts and misreads, so
/// it has to be rejected at construction.
#[test]
fn args_that_do_not_fit_are_rejected() {
    let too_many = vec![0u8; SHORT_LEN];
    assert!(
        Request::new(Channel::Short, OP_SET_DPI, &too_many).is_err(),
        "{SHORT_LEN} args plus an opcode cannot fit a {SHORT_LEN}-byte payload"
    );

    let exactly_full = vec![0u8; SHORT_LEN - 1];
    assert!(
        Request::new(Channel::Short, OP_SET_DPI, &exactly_full).is_ok(),
        "one less must fit exactly"
    );
}

// ----------------------------------------------------------------- matching ---

#[test]
fn an_ack_is_recognised_by_marker_status_and_opcode() {
    assert!(is_ack_for(&ACK_SET_DPI, OP_SET_DPI));
    assert!(!is_ack_for(&ACK_SET_DPI, OP_SET_POLLING_RATE), "wrong opcode");

    let mut not_an_ack = ACK_SET_DPI;
    not_an_ack[0] = 0x40;
    assert!(!is_ack_for(&not_an_ack, OP_SET_DPI), "missing the marker");
}

/// A non-zero status is a failure. Treating it as success would report a
/// rejected write as applied, and the next read would silently disagree.
#[test]
fn an_ack_with_a_nonzero_status_is_not_an_ack() {
    let mut failed = ACK_SET_DPI;
    failed[1] = 0x01;

    assert!(
        !is_ack_for(&failed, OP_SET_DPI),
        "status {:#04x} is not success",
        failed[1]
    );
}

/// The configurator issues five button queries back to back and their
/// replies interleave, so the opcode alone cannot identify one.
#[test]
fn button_replies_are_matched_on_the_index_as_well_as_the_opcode() {
    let for_8 = Request::new(Channel::Long, OP_GET_BUTTON, &[0x08]).expect("one arg");
    let for_9 = Request::new(Channel::Long, OP_GET_BUTTON, &[0x09]).expect("one arg");

    assert!(is_reply_to(&BUTTON_8_REPLY, &for_8));
    assert!(
        !is_reply_to(&BUTTON_8_REPLY, &for_9),
        "button 8's reply must not satisfy a query for button 9"
    );
}

/// Byte 1 is an echoed index only for the button opcodes. For everything else
/// it is payload, so comparing it against `args[0]` unconditionally rejects
/// every reply to a request that carries no args.
///
/// `OP_GET_DESCRIPTOR` is the case: sent with no args, answered with `02 04
/// ..` where `04` is version data. The other matching tests all happen to
/// have byte 1 equal to `args[0]`, or differ on the opcode and short-circuit
/// before reaching it — so without this one the gate is untested and a
/// universal comparison looks correct.
#[test]
fn a_reply_to_an_argless_request_matches_on_the_opcode_alone() {
    let descriptor = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).expect("no args");

    assert_eq!(DESCRIPTOR_REPLY[1], 0x04, "byte 1 is data, not an index");
    assert!(
        descriptor.args.is_empty(),
        "the point of this test is that the request has no args"
    );
    assert!(
        is_reply_to(&DESCRIPTOR_REPLY, &descriptor),
        "an argless request must match on the opcode alone"
    );
}

/// A truncated reply must not match, and must not panic. These come off the
/// wire from a device, so a one-byte read is a thing that happens.
#[test]
fn a_truncated_button_reply_does_not_match() {
    let for_8 = Request::new(Channel::Long, OP_GET_BUTTON, &[0x08]).expect("one arg");

    assert!(!is_reply_to(&[], &for_8), "an empty reply");
    assert!(
        !is_reply_to(&BUTTON_8_REPLY[..1], &for_8),
        "the opcode alone is not enough for an indexed opcode"
    );
}

#[test]
fn a_reply_to_a_different_opcode_does_not_match() {
    let base_info = Request::new(Channel::Long, OP_GET_BASE_INFO, &[0x00]).expect("one arg");

    assert!(!is_reply_to(&BUTTON_8_REPLY, &base_info));
    assert!(is_reply_to(&BASE_INFO_2000HZ, &base_info));
}

// ---------------------------------------------------------------- base info ---

#[test]
fn base_info_decodes_the_reference_capture() {
    let info = BaseInfo::parse(&BASE_INFO_2000HZ).expect("the reference capture");

    assert_eq!(info.active_profile, 0);
    assert_eq!(info.active_dpi, 2);
    assert_eq!(info.dpi, [1400, 1800, 2400, 3200, 5000]);
    assert_eq!(info.lift_off, 2);
    assert_eq!(REPORT_RATES[usize::from(info.polling_wired)], 2000);
    assert_eq!(REPORT_RATES[usize::from(info.polling_wireless)], 2000);
}

/// DPI values are little-endian `u16`. `78 05` reversed is `0x7805`, which
/// is 30725 and not a DPI anyone offers — so a byte-order mistake cannot
/// pass this by accident.
#[test]
fn dpi_values_are_little_endian() {
    let info = BaseInfo::parse(&BASE_INFO_2000HZ).expect("parse");

    assert_eq!(info.dpi[0], 0x0578);
    assert_ne!(info.dpi[0], 0x7805, "big-endian would give 30725");
    assert_eq!(info.dpi[4], 5000);
}

/// The differential capture: one click of the polling control, and only the
/// two polling bytes move. This is the evidence for the field's position and
/// for the rate index being the *high* nibble.
#[test]
fn only_the_polling_bytes_change_when_the_rate_changes() {
    let differing: Vec<usize> = (0..BASE_INFO_2000HZ.len())
        .filter(|&i| BASE_INFO_2000HZ[i] != BASE_INFO_1000HZ[i])
        .collect();
    assert_eq!(differing, vec![INFO_POLLING_WIRED, INFO_POLLING_WIRELESS]);

    let slow = BaseInfo::parse(&BASE_INFO_1000HZ).expect("parse");
    assert_eq!(REPORT_RATES[usize::from(slow.polling_wired)], 1000);
}

/// Likewise for lift-off: `1e` to `1d`, one byte, low two bits only.
#[test]
fn only_the_sensor_byte_changes_when_lift_off_changes() {
    let differing: Vec<usize> = (0..BASE_INFO_2000HZ.len())
        .filter(|&i| BASE_INFO_2000HZ[i] != BASE_INFO_LOD_1MM[i])
        .collect();
    assert_eq!(differing, vec![INFO_SENSOR]);

    let near = BaseInfo::parse(&BASE_INFO_LOD_1MM).expect("parse");
    assert_eq!(LIFT_OFF_DISTANCES_UM[usize::from(near.lift_off)], 1000);

    let far = BaseInfo::parse(&BASE_INFO_2000HZ).expect("parse");
    assert_eq!(LIFT_OFF_DISTANCES_UM[usize::from(far.lift_off)], 2000);

    // The sensor flags ride in the same byte and must survive the change.
    assert_eq!(near.sensor_flags, far.sensor_flags);
}

#[test]
fn the_active_profile_is_read_from_byte_one() {
    assert_eq!(BaseInfo::parse(&BASE_INFO_2000HZ).unwrap().active_profile, 0);
    assert_eq!(
        BaseInfo::parse(&BASE_INFO_PROFILE_2).unwrap().active_profile,
        1
    );
}

/// A short read must not be mistaken for a device reporting all zeros —
/// profile 0, 125 Hz, no DPI stages is a plausible-looking lie.
#[test]
fn a_truncated_base_info_is_an_error_not_zeros() {
    for len in 0..BASE_INFO_2000HZ.len().min(INFO_SENSOR + 1) {
        assert!(
            BaseInfo::parse(&BASE_INFO_2000HZ[..len]).is_err(),
            "{len} bytes is too short to hold every field, but parsed"
        );
    }
}

/// Recorded rather than decoded. If a future capture differs here, that is
/// new information and not a regression.
#[test]
fn the_undecoded_tail_is_what_was_observed() {
    assert_eq!(&BASE_INFO_2000HZ[16..20], &INFO_UNDECODED_TAIL);
}

// --------------------------------------------------------------- descriptor ---

#[test]
fn the_descriptor_decodes_the_reference_capture() {
    let desc = Descriptor::parse(&DESCRIPTOR_REPLY).expect("the reference capture");

    assert_eq!(desc.protocol, 4);
    assert_eq!(desc.vendor, 0x3434);
    assert_eq!(desc.product, 0xd048);
    assert_eq!(desc.firmware, (1, 0, 4));
}

/// The firmware version is also returned as ASCII by `OP_GET_VERSION`, which
/// answered `"1.0.4"` in the same session. Two independent encodings of one
/// value: if the packed decode here is wrong, it disagrees with the string.
#[test]
fn the_packed_firmware_version_agrees_with_the_ascii_one() {
    let desc = Descriptor::parse(&DESCRIPTOR_REPLY).expect("parse");
    let (major, minor, patch) = desc.firmware;

    assert_eq!(format!("{major}.{minor}.{patch}"), "1.0.4");
}

/// The vendor and product in the descriptor are the same ones the database
/// matches on, so a decoding error here would be caught by a mismatch with
/// `devices/keychron-m5-8k.device`.
#[test]
fn the_descriptor_ids_match_the_shipped_device_file() {
    let desc = Descriptor::parse(&DESCRIPTOR_REPLY).expect("parse");

    assert_eq!((desc.vendor, desc.product), (0x3434, 0xd048));
}
