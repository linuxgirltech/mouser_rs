//! Replies are from a Scimitar Pro RGB, fw 3.14
//! (`mouser-captures/corsair-scimitar-pro/2026-12-27-probe.txt`), unless a
//! test says otherwise. The capture prints the start of each reply; the rest
//! is zero-filled here.

use super::*;

/// The start of a reply, padded to a full report.
fn reply(start: &[u8]) -> Report {
    let mut report = [0; REPORT_LEN];
    report[..start.len()].copy_from_slice(start);
    report
}

const IDENT: [u8; 32] = [
    0x0e, 0x01, 0x00, 0x00, 0x01, 0x01, 0x00, 0x01, 0x14, 0x03, 0x02, 0x03, 0x1c, 0x1b, 0x3e, 0x1b,
    0x08, 0x01, 0x01, 0x30, 0xc1, 0xff, 0x40, 0x01, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
];

/// Live bank, stages 0 to 5, with what each should parse to.
const STAGES: [([u8; 12], u16, Color); 6] = [
    (
        [
            0x0e, 0x13, 0xd0, 0x00, 0x00, 0x90, 0x01, 0x90, 0x01, 0x00, 0x7f, 0x7f,
        ],
        400,
        Color::new(0x00, 0x7f, 0x7f),
    ),
    (
        [
            0x0e, 0x13, 0xd1, 0x00, 0x00, 0x20, 0x03, 0x20, 0x03, 0xff, 0x00, 0x00,
        ],
        800,
        Color::new(0xff, 0x00, 0x00),
    ),
    (
        [
            0x0e, 0x13, 0xd2, 0x00, 0x00, 0xdc, 0x05, 0xdc, 0x05, 0xff, 0xff, 0xff,
        ],
        1500,
        Color::new(0xff, 0xff, 0xff),
    ),
    (
        [
            0x0e, 0x13, 0xd3, 0x00, 0x00, 0xb8, 0x0b, 0xb8, 0x0b, 0x00, 0xff, 0x00,
        ],
        3000,
        Color::new(0x00, 0xff, 0x00),
    ),
    (
        [
            0x0e, 0x13, 0xd4, 0x00, 0x00, 0x70, 0x17, 0x70, 0x17, 0xff, 0xff, 0x00,
        ],
        6000,
        Color::new(0xff, 0xff, 0x00),
    ),
    (
        [
            0x0e, 0x13, 0xd5, 0x00, 0x00, 0x28, 0x23, 0x28, 0x23, 0x00, 0x00, 0xff,
        ],
        9000,
        Color::new(0x00, 0x00, 0xff),
    ),
];

// ------------------------------------------------------------- descriptors ---

/// Interface 0: mouse, consumer, buttons, replies, keyboard.
const INTERFACE_0: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x20, 0x15, 0x00, 0x25, 0x01, 0x95, 0x20, 0x75, 0x01, 0x81, 0x02, 0x05, 0x01, 0x09, 0x30,
    0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0x09, 0x38,
    0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0, 0xc0, 0x05, 0x0c, 0x09, 0x01,
    0xa1, 0x01, 0x85, 0x02, 0x05, 0x0c, 0x19, 0x00, 0x2a, 0x3c, 0x02, 0x15, 0x00, 0x26, 0xff, 0x0f,
    0x75, 0x10, 0x95, 0x02, 0x81, 0x00, 0xc0, 0x06, 0xc1, 0xff, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x03,
    0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x02, 0x95, 0x3f, 0x75, 0x08, 0x81, 0x02, 0xc0, 0x06, 0xc2,
    0xff, 0x09, 0x03, 0xa1, 0x01, 0x85, 0x0e, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x3f, 0x75, 0x08,
    0x09, 0x03, 0x81, 0x02, 0xc0, 0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x10, 0x05, 0x07, 0x19,
    0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x19, 0x00, 0x29,
    0x97, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x98, 0x81, 0x02, 0xc0,
];

/// Interface 1: commands.
const INTERFACE_1: &[u8] = &[
    0x06, 0xc2, 0xff, 0x09, 0x04, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x40, 0x75, 0x08,
    0x09, 0x02, 0xb1, 0x02, 0x09, 0x02, 0x81, 0x02, 0x09, 0x04, 0x91, 0x02, 0xc0,
];

#[test]
fn interface_1_is_the_config_node() {
    let descriptor = ReportDescriptor::parse(INTERFACE_1).unwrap();
    assert!(CorsairNxp::is_config_node(&descriptor));
}

#[test]
fn interface_0_has_the_same_page_but_isnt_the_config_node() {
    let descriptor = ReportDescriptor::parse(INTERFACE_0).unwrap();
    assert!(descriptor.has_usage_page(CONFIG_USAGE_PAGE));
    assert!(descriptor.has_report(CMD_GET), "replies arrive here");
    assert!(!CorsairNxp::is_config_node(&descriptor));
}

// --------------------------------------------------------------------- get ---

#[test]
fn a_get_is_the_command_the_field_and_the_arguments() {
    let request = get(FIELD_MOUSE, [MOUSE_STAGE + 3, BANK_LIVE]);
    assert_eq!(request[..HEADER_LEN], [0x0e, 0x13, 0xd3, 0x00]);
}

#[test]
fn a_get_keeps_its_arguments_in_order() {
    let request = get(FIELD_MOUSE, [0x12, 0x34]);
    assert_eq!(request[..HEADER_LEN], [0x0e, 0x13, 0x12, 0x34]);
}

#[test]
fn a_get_is_zero_after_the_header() {
    let request = get(0xff, [0xff, 0xff]);
    assert_eq!(request[HEADER_LEN..], [0; REPORT_LEN - HEADER_LEN]);
}

// ------------------------------------------------------------- is_reply_to ---

#[test]
fn a_captured_reply_answers_its_request() {
    assert!(is_reply_to(&reply(&IDENT), &get(FIELD_IDENT, [0, 0])));
    for (stage, (bytes, ..)) in (0..).zip(&STAGES) {
        let request = get(FIELD_MOUSE, [MOUSE_STAGE + stage, BANK_LIVE]);
        assert!(is_reply_to(&reply(bytes), &request), "stage {stage}");
    }
}

/// One request per header byte, each differing only there.
#[test]
fn a_difference_anywhere_in_the_header_is_another_reply() {
    let request = get(FIELD_MOUSE, [MOUSE_STAGE + 3, BANK_LIVE]);
    for at in 0..HEADER_LEN {
        let mut other = request;
        other[at] ^= 0x01;
        assert!(!is_reply_to(&other, &request), "byte {at}");
    }
}

/// Report `01`, what a moving mouse sends on the same node. Made up.
#[test]
fn mouse_movement_is_not_a_reply() {
    let movement = [0x01, 0, 0, 0, 0, 0x05, 0x00, 0xfb, 0xff, 0];
    assert!(!is_reply_to(&movement, &get(FIELD_IDENT, [0, 0])));
}

#[test]
fn a_report_shorter_than_the_header_is_not_a_reply() {
    let request = get(FIELD_IDENT, [0, 0]);
    for len in 0..HEADER_LEN {
        assert!(!is_reply_to(&request[..len], &request), "{len} bytes");
    }
}

// ------------------------------------------------------------------- ident ---

#[test]
fn ident_parses_the_captured_reply() {
    assert_eq!(
        Ident::parse(&reply(&IDENT)).unwrap(),
        Ident {
            firmware: 0x0314,
            vendor: 0x1b1c,
            product: 0x1b3e,
            poll_ms: 8,
        }
    );
}

#[test]
fn a_truncated_ident_is_an_error_not_a_panic() {
    // poll_ms, at 16, is the last byte it needs.
    for len in 0..=16 {
        assert!(Ident::parse(&IDENT[..len]).is_err(), "{len} bytes");
    }
    assert!(Ident::parse(&IDENT[..17]).is_ok());
}

fn ident_polling_at(poll_ms: u8) -> Ident {
    Ident {
        firmware: 0x0314,
        vendor: 0x1b1c,
        product: 0x1b3e,
        poll_ms,
    }
}

#[test]
fn the_poll_interval_becomes_a_rate() {
    for (poll_ms, hz) in [(8, 125), (4, 250), (2, 500), (1, 1000)] {
        let rate = ident_polling_at(poll_ms).report_rate().unwrap();
        assert_eq!(rate, hz, "{poll_ms} ms");
        assert!(REPORT_RATES.contains(&rate));
    }
}

/// 0 would divide by zero; 3 would give 333.
#[test]
fn an_interval_the_mouse_doesnt_have_is_an_error() {
    for poll_ms in [0, 3, 5, 16, 255] {
        assert!(
            ident_polling_at(poll_ms).report_rate().is_err(),
            "{poll_ms} ms"
        );
    }
}

// ------------------------------------------------------------------- stage ---

#[test]
fn every_captured_stage_parses() {
    for (bytes, dpi, color) in STAGES {
        let want = Stage {
            x: dpi,
            y: dpi,
            color,
        };
        assert_eq!(Stage::parse(&reply(&bytes)).unwrap(), want);
    }
}

/// Every captured stage has X equal to Y, so this one is made up. The flag at
/// 4 is ckb-next's "X and Y differ".
#[test]
fn x_and_y_are_read_separately() {
    let bytes = [
        0x0e, 0x13, 0xd1, 0x00, 0x01, 0x20, 0x03, 0x40, 0x06, 0x11, 0x22, 0x33,
    ];
    assert_eq!(
        Stage::parse(&reply(&bytes)).unwrap(),
        Stage {
            x: 800,
            y: 1600,
            color: Color::new(0x11, 0x22, 0x33),
        }
    );
}

#[test]
fn a_truncated_stage_is_an_error_not_a_panic() {
    let (bytes, ..) = STAGES[0];
    for len in 0..bytes.len() {
        assert!(Stage::parse(&bytes[..len]).is_err(), "{len} bytes");
    }
    assert!(Stage::parse(&bytes).is_ok());
}

// ----------------------------------------------------------- stage numbers ---

#[test]
fn resolutions_start_at_stage_1() {
    for (resolution, stage) in [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)] {
        assert_eq!(stage_for(resolution).unwrap(), stage);
        assert_eq!(resolution_for(stage), Some(resolution));
    }
}

/// 255 and 256 catch a cast to u8 before the range check.
#[test]
fn a_resolution_past_the_last_stage_is_an_error() {
    for resolution in [5, 6, 255, 256, u32::MAX] {
        assert!(stage_for(resolution).is_err(), "resolution {resolution}");
    }
}

#[test]
fn stage_0_is_not_a_resolution() {
    assert_eq!(resolution_for(0), None);
}

#[test]
fn a_stage_the_mouse_doesnt_have_is_not_a_resolution() {
    for stage in [NUM_STAGES, NUM_STAGES + 1, u8::MAX] {
        assert_eq!(resolution_for(stage), None, "stage {stage}");
    }
}
