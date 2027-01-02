//! HID++ 2.0 feature decoding: 0x2201 AdjustableDpi, 0x8060 ReportRate, node
//! selection, and the synthetic profile. Pure bytes, no hardware.
//!
//! `G502_*` replies were captured from a wired G502 HERO in onboard mode, and
//! `MX3S_*` from an MX Master 3S on slot 1 of a Bolt receiver (no 0x8060), by
//! `capture_dpi_and_report_rate_from_every_hidpp_mouse` in `tests/hardware.rs`.
//! `SPEC_*` vectors are built from the protocol description, for shapes the
//! G502 doesn't send (explicit lists, malformed steps); swap in an MX capture
//! where one shows the same shape.

use libpipsqueak::Dpi;
use libpipsqueak::descriptor::ReportDescriptor;
use libpipsqueak::driver::hidpp20::{
    Hidpp20, HostState, SensorDpi, hz_to_interval, interval_to_hz, parse_dpi_list,
    parse_report_rate_list,
};

// --------------------------------------------------------------- captures ---

/// `getSensorDpiList(0)`: 100, step 50, 25600, terminator.
const G502_DPI_LIST_REPLY: [u8; 20] = [
    0x11, 0xff, 0x0a, 0x1a, 0x00, 0x00, 0x64, 0xe0, 0x32, 0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// `getSensorDpi(0)`: current 1600, default 1000.
const G502_SENSOR_DPI_REPLY: [u8; 20] = [
    0x11, 0xff, 0x0a, 0x2a, 0x00, 0x06, 0x40, 0x03, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// `getReportRateList`: `0x8b` is 1, 2, 4 and 8 ms.
const G502_RATE_LIST_REPLY: [u8; 20] = [
    0x11, 0xff, 0x0b, 0x0a, 0x8b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// MX Master 3S `getSensorDpiList(0)`: 200, step 50, 8000. Device index 1.
const MX3S_DPI_LIST_REPLY: [u8; 20] = [
    0x11, 0x01, 0x0d, 0x1a, 0x00, 0x00, 0xc8, 0xe0, 0x32, 0x1f, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// MX Master 3S `getSensorDpi(0)`: current 1000, default 1000.
const MX3S_SENSOR_DPI_REPLY: [u8; 20] = [
    0x11, 0x01, 0x0d, 0x2a, 0x00, 0x03, 0xe8, 0x03, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// Params of a captured long reply: everything after the 4-byte header.
fn params(reply: &[u8; 20]) -> &[u8] {
    &reply[4..]
}

/// What the G502's list means, written out rather than decoded.
fn g502_dpis() -> Vec<u32> {
    (100..=25600).step_by(50).collect()
}

fn mx3s_dpis() -> Vec<u32> {
    (200..=8000).step_by(50).collect()
}

// ---------------------------------------------------------- descriptors ---
// Copied from `tests/unit/descriptor.rs`, captured from sysfs.

/// G502 interface 1, the HID++ node.
const G502_HIDPP: [u8; 151] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00,
    0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x81, 0x03, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00,
    0x26, 0xa4, 0x00, 0x19, 0x00, 0x2a, 0xa4, 0x00, 0x81, 0x00, 0xc0, 0x05, 0x0c, 0x09, 0x01, 0xa1,
    0x01, 0x85, 0x03, 0x75, 0x10, 0x95, 0x02, 0x15, 0x01, 0x26, 0x8c, 0x02, 0x19, 0x01, 0x2a, 0x8c,
    0x02, 0x81, 0x00, 0xc0, 0x05, 0x01, 0x09, 0x80, 0xa1, 0x01, 0x85, 0x04, 0x75, 0x02, 0x95, 0x01,
    0x15, 0x01, 0x25, 0x03, 0x09, 0x82, 0x09, 0x81, 0x09, 0x83, 0x81, 0x60, 0x75, 0x06, 0x81, 0x03,
    0xc0, 0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x10, 0x75, 0x08, 0x95, 0x06, 0x15, 0x00,
    0x26, 0xff, 0x00, 0x09, 0x01, 0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xc0, 0x06, 0x00, 0xff, 0x09,
    0x02, 0xa1, 0x01, 0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x02,
    0x81, 0x00, 0x09, 0x02, 0x91, 0x00, 0xc0,
];

/// G502 interface 0, boot mouse: same vid/pid, no HID++.
const G502_MOUSE: [u8; 67] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x10,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x10, 0x75, 0x01, 0x81, 0x02, 0x05, 0x01, 0x16, 0x01, 0x80, 0x26,
    0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x09, 0x30, 0x09, 0x31, 0x81, 0x06, 0x15, 0x81, 0x25, 0x7f,
    0x75, 0x08, 0x95, 0x01, 0x09, 0x38, 0x81, 0x06, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x95, 0x01, 0x81,
    0x06, 0xc0, 0xc0,
];

/// C-18 config node: page `0xff00` too, but unnumbered, so no report `0x10`.
const C18_CONFIG: [u8; 32] = [
    0x06, 0x00, 0xff, 0x0a, 0x00, 0xff, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x20, 0x75,
    0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x21, 0x91, 0x02, 0x09, 0x22, 0x95, 0x08, 0xb1, 0x02, 0xc0,
];

/// MX Vertical's child node behind a Unifying receiver.
const MX_VERTICAL_RECEIVER: [u8; 259] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x95, 0x08, 0x75, 0x01, 0x15, 0x00, 0x25, 0x01,
    0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x81, 0x02, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x26, 0xff,
    0x00, 0x05, 0x07, 0x19, 0x00, 0x2a, 0xff, 0x00, 0x81, 0x00, 0x85, 0x0e, 0x05, 0x08, 0x95, 0x05,
    0x75, 0x01, 0x15, 0x00, 0x25, 0x01, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03,
    0x91, 0x01, 0xc0, 0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x02, 0x09, 0x01, 0xa1, 0x00, 0x05,
    0x09, 0x19, 0x01, 0x29, 0x10, 0x15, 0x00, 0x25, 0x01, 0x95, 0x10, 0x75, 0x01, 0x81, 0x02, 0x05,
    0x01, 0x16, 0x01, 0xf8, 0x26, 0xff, 0x07, 0x75, 0x0c, 0x95, 0x02, 0x09, 0x30, 0x09, 0x31, 0x81,
    0x06, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x09, 0x38, 0x81, 0x06, 0x05, 0x0c, 0x0a,
    0x38, 0x02, 0x95, 0x01, 0x81, 0x06, 0xc0, 0xc0, 0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x03,
    0x75, 0x10, 0x95, 0x02, 0x15, 0x01, 0x26, 0xff, 0x02, 0x19, 0x01, 0x2a, 0xff, 0x02, 0x81, 0x00,
    0xc0, 0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x10, 0x75, 0x08, 0x95, 0x06, 0x15, 0x00,
    0x26, 0xff, 0x00, 0x09, 0x01, 0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xc0, 0x06, 0x00, 0xff, 0x09,
    0x02, 0xa1, 0x01, 0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x02,
    0x81, 0x00, 0x09, 0x02, 0x91, 0x00, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x04, 0xa1, 0x01, 0x85, 0x20,
    0x75, 0x08, 0x95, 0x0e, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x41, 0x81, 0x00, 0x09, 0x41, 0x91,
    0x00, 0x85, 0x21, 0x95, 0x1f, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x42, 0x81, 0x00, 0x09, 0x42,
    0x91, 0x00, 0xc0,
];

/// MX Master 3 for Mac over Bluetooth LE (`0005:046d:b023`), the node BlueZ
/// makes through uhid. HID++ is on page `0xff43`, usage `0x0202`, and long
/// only: report `0x11`, 19 bytes each way, no `0x10`.
const MX_MASTER_3_MAC_BLUETOOTH: [u8; 140] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00,
    0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x26, 0xa4,
    0x00, 0x05, 0x07, 0x19, 0x00, 0x2a, 0xa4, 0x00, 0x81, 0x00, 0xc0, 0x05, 0x01, 0x09, 0x02, 0xa1,
    0x01, 0x85, 0x02, 0x09, 0x01, 0xa1, 0x00, 0x95, 0x10, 0x75, 0x01, 0x15, 0x00, 0x25, 0x01, 0x05,
    0x09, 0x19, 0x01, 0x29, 0x10, 0x81, 0x02, 0x05, 0x01, 0x16, 0x01, 0xf8, 0x26, 0xff, 0x07, 0x75,
    0x0c, 0x95, 0x02, 0x09, 0x30, 0x09, 0x31, 0x81, 0x06, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95,
    0x01, 0x09, 0x38, 0x81, 0x06, 0x95, 0x01, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x81, 0x06, 0xc0, 0xc0,
    0x06, 0x43, 0xff, 0x0a, 0x02, 0x02, 0xa1, 0x01, 0x85, 0x11, 0x75, 0x08, 0x95, 0x13, 0x15, 0x00,
    0x26, 0xff, 0x00, 0x09, 0x02, 0x81, 0x00, 0x09, 0x02, 0x91, 0x00, 0xc0,
];

fn parse(bytes: &[u8]) -> ReportDescriptor {
    ReportDescriptor::parse(bytes).expect("captured descriptors parse")
}

#[test]
fn the_hidpp_nodes_are_recognised() {
    assert!(
        Hidpp20::is_hidpp_descriptor(&parse(&G502_HIDPP)),
        "G502 iface 1"
    );
    assert!(
        Hidpp20::is_hidpp_descriptor(&parse(&MX_VERTICAL_RECEIVER)),
        "MX Vertical child"
    );
}

#[test]
fn the_g502_boot_mouse_node_is_not_hidpp() {
    // Same vid/pid as the HID++ node; the database can't tell them apart.
    assert!(!Hidpp20::is_hidpp_descriptor(&parse(&G502_MOUSE)));
}

#[test]
fn the_bluetooth_hidpp_node_is_recognised() {
    // Page 0xff43 and report 0x11, where the others have 0xff00 and 0x10.
    assert!(Hidpp20::is_hidpp_descriptor(&parse(
        &MX_MASTER_3_MAC_BLUETOOTH
    )));
}

#[test]
fn only_the_bluetooth_node_lacks_short_reports() {
    assert!(
        Hidpp20::has_short_reports(&parse(&G502_HIDPP)),
        "G502 iface 1"
    );
    assert!(
        Hidpp20::has_short_reports(&parse(&MX_VERTICAL_RECEIVER)),
        "MX Vertical child"
    );
    assert!(!Hidpp20::has_short_reports(&parse(
        &MX_MASTER_3_MAC_BLUETOOTH
    )));
}

#[test]
fn the_vendor_page_alone_is_not_enough() {
    // The C-18 has 0xff00 but no report IDs at all. Catches a page-only check.
    assert!(!Hidpp20::is_hidpp_descriptor(&parse(&C18_CONFIG)));
}

// ------------------------------------------------------------- DPI list ---

#[test]
fn the_g502_range_expands_to_every_step() {
    let dpis = parse_dpi_list(params(&G502_DPI_LIST_REPLY)).unwrap();
    assert_eq!(dpis.len(), 511);
    assert_eq!(dpis.first(), Some(&100));
    assert_eq!(dpis.last(), Some(&25600));
    assert_eq!(dpis, g502_dpis());
}

#[test]
fn the_mx3s_range_has_different_bounds_from_the_g502() {
    // Same shape, so a decoder that hardcodes the G502's ends fails here.
    let dpis = parse_dpi_list(params(&MX3S_DPI_LIST_REPLY)).unwrap();
    assert_eq!(dpis.len(), 157);
    assert_eq!(dpis, mx3s_dpis());
}

#[test]
fn an_explicit_list_is_returned_as_is() {
    // SPEC: sensor 0, then 400, 800, 1600, terminator.
    let list = [0x00, 0x01, 0x90, 0x03, 0x20, 0x06, 0x40, 0x00, 0x00];
    assert_eq!(parse_dpi_list(&list).unwrap(), vec![400, 800, 1600]);
}

#[test]
fn trailing_padding_after_the_terminator_is_ignored() {
    // SPEC: a value after the terminator is padding, not a DPI.
    let list = [0x00, 0x01, 0x90, 0x00, 0x00, 0x03, 0x20];
    assert_eq!(parse_dpi_list(&list).unwrap(), vec![400]);
}

#[test]
fn a_list_that_fills_the_report_needs_no_terminator() {
    // SPEC: 16 long-report params is the sensor plus seven values plus one odd
    // byte. 200..=1400 in hundreds, no `00 00`.
    let mut list = vec![0x00];
    for dpi in (200u16..=1400).step_by(200) {
        list.extend_from_slice(&dpi.to_be_bytes());
    }
    list.push(0x00);
    assert_eq!(list.len(), 16);
    assert_eq!(
        parse_dpi_list(&list).unwrap(),
        vec![200, 400, 600, 800, 1000, 1200, 1400]
    );
}

#[test]
fn explicit_values_and_a_range_mix_without_duplicating_the_ends() {
    // SPEC: 400, 800, step 400, 2000, 3200. 800 and 2000 appear once each.
    let list = [
        0x00, 0x01, 0x90, 0x03, 0x20, 0xe1, 0x90, 0x07, 0xd0, 0x0c, 0x80, 0x00, 0x00,
    ];
    assert_eq!(
        parse_dpi_list(&list).unwrap(),
        vec![400, 800, 1200, 1600, 2000, 3200]
    );
}

#[test]
fn a_step_with_nothing_before_it_is_rejected() {
    let list = [0x00, 0xe0, 0x32, 0x64, 0x00, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_step_with_nothing_after_it_is_rejected() {
    // The terminator ends the list, so the range has no top.
    let list = [0x00, 0x00, 0x64, 0xe0, 0x32, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_zero_step_is_rejected_rather_than_looping_forever() {
    let list = [0x00, 0x00, 0x64, 0xe0, 0x00, 0x64, 0x00, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_range_whose_top_is_below_its_bottom_is_rejected() {
    // SPEC: 1000, step 50, 400. Unchecked, the empty range plus the top push
    // gives [1000, 400], breaking the ascending promise `set_dpi` relies on.
    let list = [0x00, 0x03, 0xe8, 0xe0, 0x32, 0x01, 0x90, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_range_whose_top_equals_its_bottom_is_rejected() {
    // SPEC: 400, step 50, 400. A zero-width range is junk too; accepted, it
    // would only work by the `last() != top` check hiding the duplicate.
    let list = [0x00, 0x01, 0x90, 0xe0, 0x32, 0x01, 0x90, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_step_cannot_be_the_top_of_a_range() {
    // SPEC: 100, step 50, step 50. Read as a value, 0xe032 is 57394, which is
    // above 100, so only the flag check stops ~1100 invented DPIs.
    let list = [0x00, 0x00, 0x64, 0xe0, 0x32, 0xe0, 0x32, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn explicit_values_out_of_order_are_rejected() {
    // SPEC: 800, 400. No range involved, so only the per-push check sees it.
    let list = [0x00, 0x03, 0x20, 0x01, 0x90, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_repeated_explicit_value_is_rejected() {
    // SPEC: 800, 800. Strictly greater, not greater-or-equal.
    let list = [0x00, 0x03, 0x20, 0x03, 0x20, 0x00, 0x00];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_value_below_the_top_of_a_preceding_range_is_rejected() {
    // SPEC: 100, step 50, 1000, 500. 500 is above the range's bottom, so a
    // check against the last explicit value instead of `last()` misses it.
    let list = [
        0x00, 0x00, 0x64, 0xe0, 0x32, 0x03, 0xe8, 0x01, 0xf4, 0x00, 0x00,
    ];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn a_value_repeating_the_top_of_a_range_is_rejected() {
    // SPEC: 100, step 50, 1000, 1000. The range already pushed 1000.
    let list = [
        0x00, 0x00, 0x64, 0xe0, 0x32, 0x03, 0xe8, 0x03, 0xe8, 0x00, 0x00,
    ];
    assert!(parse_dpi_list(&list).is_err());
}

#[test]
fn an_empty_list_is_rejected() {
    assert!(
        parse_dpi_list(&[0x00, 0x00, 0x00]).is_err(),
        "terminator only"
    );
    assert!(parse_dpi_list(&[0x00]).is_err(), "sensor index only");
    assert!(parse_dpi_list(&[]).is_err(), "nothing at all");
}

// ----------------------------------------------------------- sensor DPI ---

#[test]
fn the_g502_sensor_dpi_decodes() {
    let dpi = SensorDpi::parse(params(&G502_SENSOR_DPI_REPLY)).unwrap();
    assert_eq!(
        dpi,
        SensorDpi {
            sensor: 0,
            current: 1600,
            default: 1000
        }
    );
}

#[test]
fn the_mx3s_sensor_dpi_decodes() {
    let dpi = SensorDpi::parse(params(&MX3S_SENSOR_DPI_REPLY)).unwrap();
    assert_eq!(
        dpi,
        SensorDpi {
            sensor: 0,
            current: 1000,
            default: 1000
        }
    );
}

#[test]
fn the_values_are_big_endian() {
    // 0x0640 is 1600; little-endian would read 16390.
    let dpi = SensorDpi::parse(&[0x00, 0x06, 0x40, 0x00, 0x64]).unwrap();
    assert_eq!(dpi.current, 1600);
    assert_eq!(dpi.default, 100);
}

#[test]
fn a_short_sensor_dpi_reply_is_rejected() {
    assert!(SensorDpi::parse(&[0x00, 0x06, 0x40, 0x03]).is_err());
    assert!(SensorDpi::parse(&[]).is_err());
}

// ---------------------------------------------------------- report rate ---

#[test]
fn the_g502_rate_list_decodes_slowest_first() {
    assert_eq!(params(&G502_RATE_LIST_REPLY)[0], 0x8b);
    assert_eq!(parse_report_rate_list(0x8b), vec![125, 250, 500, 1000]);
}

#[test]
fn each_bit_is_one_interval() {
    assert_eq!(parse_report_rate_list(0x01), vec![1000], "bit 0 is 1 ms");
    assert_eq!(parse_report_rate_list(0x80), vec![125], "bit 7 is 8 ms");
    assert_eq!(parse_report_rate_list(0x00), Vec::<u32>::new());
    assert_eq!(
        parse_report_rate_list(0xff),
        vec![125, 142, 166, 200, 250, 333, 500, 1000]
    );
}

#[test]
fn intervals_convert_to_hz_by_integer_division() {
    for (ms, hz) in [
        (1, 1000),
        (2, 500),
        (3, 333),
        (4, 250),
        (6, 166),
        (7, 142),
        (8, 125),
    ] {
        assert_eq!(interval_to_hz(ms).unwrap(), hz, "{ms} ms");
    }
}

#[test]
fn a_zero_interval_is_an_error_not_a_division_panic() {
    assert!(interval_to_hz(0).is_err());
}

#[test]
fn hz_convert_back_to_intervals() {
    for (hz, ms) in [
        (1000, 1),
        (500, 2),
        (333, 3),
        (250, 4),
        (166, 6),
        (142, 7),
        (125, 8),
    ] {
        assert_eq!(hz_to_interval(hz).unwrap(), ms, "{hz} Hz");
    }
}

#[test]
fn a_rate_no_interval_produces_is_rejected() {
    // 300 Hz would round to 3 ms, which is 333 Hz: refuse rather than drift.
    for hz in [0, 300, 999, 2000, 8000] {
        assert!(hz_to_interval(hz).is_err(), "{hz} Hz");
    }
}

// ------------------------------------------------------ synthetic profile ---

fn g502_state() -> HostState {
    HostState {
        dpi: Some(SensorDpi {
            sensor: 0,
            current: 1600,
            default: 1000,
        }),
        dpis: g502_dpis(),
        report_rate: Some(1000),
        report_rates: vec![125, 250, 500, 1000],
        buttons: Vec::new(),
    }
}

#[test]
fn the_synthetic_profile_is_the_only_and_active_one() {
    let profile = g502_state().to_profile();
    assert_eq!(profile.index, 0);
    assert!(profile.is_active);
    assert!(!profile.is_dirty, "freshly read is not a staged change");
    assert!(
        profile.buttons.is_empty() && profile.leds.is_empty(),
        "no 0x1b04 controls in this state, and no LEDs without 0x8100"
    );
}

#[test]
fn it_has_one_resolution_at_the_current_dpi() {
    let profile = g502_state().to_profile();
    assert_eq!(profile.resolutions.len(), 1);
    let res = &profile.resolutions[0];
    assert_eq!(res.index, 0);
    assert!(res.is_active && res.is_default);
    assert!(!res.is_dirty);
    assert_eq!(res.dpi, Dpi::Single(1600));
    assert_eq!(res.dpis, g502_dpis());
}

#[test]
fn it_carries_the_report_rate_in_hz() {
    let profile = g502_state().to_profile();
    assert_eq!(profile.report_rate, 1000);
    assert_eq!(profile.report_rates, vec![125, 250, 500, 1000]);
}

#[test]
fn the_resolution_accepts_only_listed_dpis() {
    // The point of filling `dpis`: `Resolution::set_dpi` validates against it.
    let mut profile = g502_state().to_profile();
    let res = profile.resolution_mut(0).unwrap();
    assert!(res.set_dpi(Dpi::Single(800)).is_ok());
    assert!(
        res.set_dpi(Dpi::Single(125)).is_err(),
        "not a multiple of 50"
    );
    assert!(res.set_dpi(Dpi::Single(26000)).is_err(), "past the top");
}

#[test]
fn a_device_without_report_rate_gets_dpi_only() {
    // The MX Master 3S: 0x2201 but no 0x8060.
    let state = HostState {
        dpi: Some(SensorDpi {
            sensor: 0,
            current: 1000,
            default: 1000,
        }),
        dpis: mx3s_dpis(),
        report_rate: None,
        report_rates: Vec::new(),
        buttons: Vec::new(),
    };
    let profile = state.to_profile();
    assert_eq!(profile.resolutions.len(), 1);
    assert_eq!(profile.resolutions[0].dpi, Dpi::Single(1000));
    assert_eq!(profile.report_rate, 0, "unknown, not a made-up default");
    assert!(profile.report_rates.is_empty());
}

#[test]
fn a_device_with_neither_feature_still_gets_a_profile() {
    let profile = HostState::default().to_profile();
    assert!(profile.is_active);
    assert!(profile.resolutions.is_empty());
    assert_eq!(profile.report_rate, 0);
    assert!(profile.report_rates.is_empty());
}
