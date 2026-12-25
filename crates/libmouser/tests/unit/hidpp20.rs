//! Unit tests for `driver::hidpp20`, compiled into it via `#[path]`.
//!
//! Covers the reply matcher, which hardware can't exercise (a mouse won't send
//! a notification on demand). Four exchanges captured from a wired G502 HERO.

use super::*;

// ---------------------------------------------------------------- vectors ---

/// Root feature, `getProtocolVersion`, ping byte `0x5a`.
const VERSION_REQUEST: [u8; 7] = [0x10, 0xff, 0x00, 0x1a, 0x00, 0x00, 0x5a];
/// HID++ 4.2, ping echoed. Note the long reply to a short request.
const VERSION_REPLY: [u8; 20] = [
    0x11, 0xff, 0x00, 0x1a, 0x04, 0x02, 0x5a, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// Root feature, `getFeature(0x2201)` (AdjustableDpi). Feature ID big-endian.
const GET_FEATURE_REQUEST: [u8; 7] = [0x10, 0xff, 0x00, 0x0a, 0x22, 0x01, 0x00];
/// Index 10, type 0, version 1.
const GET_FEATURE_REPLY: [u8; 20] = [
    0x11, 0xff, 0x00, 0x0a, 0x0a, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// Root feature, function `0x0f`, which doesn't exist.
const BAD_FUNCTION_REQUEST: [u8; 7] = [0x10, 0xff, 0x00, 0xfa, 0x00, 0x00, 0x00];
/// Error: marker `0xff`, feature `0x00`, function `0xfa`, code 7 (invalid function).
const BAD_FUNCTION_REPLY: [u8; 20] = [
    0x11, 0xff, 0xff, 0x00, 0xfa, 0x07, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// Feature index `0x7f`, which this device does not have.
const BAD_FEATURE_REQUEST: [u8; 7] = [0x10, 0xff, 0x7f, 0x0a, 0x00, 0x00, 0x00];
/// Error: feature `0x7f`, function `0x0a`, code 6 (invalid feature index).
const BAD_FEATURE_REPLY: [u8; 20] = [
    0x11, 0xff, 0xff, 0x7f, 0x0a, 0x06, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn parse(bytes: &[u8]) -> Message {
    Message::from_bytes(bytes).expect("a captured report must parse")
}

/// Every captured exchange, as (name, request, reply).
fn exchanges() -> Vec<(&'static str, Message, Message)> {
    vec![
        (
            "getProtocolVersion",
            parse(&VERSION_REQUEST),
            parse(&VERSION_REPLY),
        ),
        (
            "getFeature",
            parse(&GET_FEATURE_REQUEST),
            parse(&GET_FEATURE_REPLY),
        ),
        (
            "invalid function",
            parse(&BAD_FUNCTION_REQUEST),
            parse(&BAD_FUNCTION_REPLY),
        ),
        (
            "invalid feature index",
            parse(&BAD_FEATURE_REQUEST),
            parse(&BAD_FEATURE_REPLY),
        ),
    ]
}

/// An unsolicited notification: software id 0 in the low nibble.
fn notification(feature_index: u8, function_nibble: u8) -> Message {
    let mut bytes = [0u8; 20];
    bytes[0] = REPORT_ID_LONG;
    bytes[1] = DEVICE_INDEX_WIRED;
    bytes[2] = feature_index;
    bytes[3] = function_nibble << 4; // software id 0
    parse(&bytes)
}

// ------------------------------------------------------- real exchanges ---

#[test]
fn every_captured_reply_matches_its_own_request() {
    for (name, request, reply) in exchanges() {
        assert!(
            Hidpp20::is_reply_to(&reply, &request),
            "{name}: the device's own reply was not recognised\n  request {:02x?}\n  reply   {:02x?}",
            request.to_bytes(),
            reply.to_bytes()
        );
    }
}

#[test]
fn no_captured_reply_matches_a_different_request() {
    // Each reply against every other request, to catch a matcher that's merely permissive.
    let all = exchanges();

    for (reply_name, _, reply) in &all {
        for (request_name, request, _) in &all {
            if reply_name == request_name {
                continue;
            }
            assert!(
                !Hidpp20::is_reply_to(reply, request),
                "the {reply_name} reply must not answer the {request_name} request"
            );
        }
    }
}

// --------------------------------------------------- the two match arms ---

#[test]
fn a_normal_reply_matches_on_feature_index_and_function() {
    let request = parse(&VERSION_REQUEST);
    let reply = parse(&VERSION_REPLY);

    assert!(!reply.is_error());
    assert_eq!(reply.feature_index, request.feature_index);
    assert_eq!(reply.function, request.function);
    assert!(Hidpp20::is_reply_to(&reply, &request));
}

#[test]
fn an_error_reply_matches_despite_a_different_feature_index() {
    // Why there are two arms: the error marker sits where the feature index goes,
    // so a single-arm matcher drops this and times out.
    let request = parse(&BAD_FUNCTION_REQUEST);
    let reply = parse(&BAD_FUNCTION_REPLY);

    assert!(reply.is_error());
    assert_ne!(
        reply.feature_index, request.feature_index,
        "0xff marker vs feature 0x00"
    );
    assert_ne!(
        reply.function, request.function,
        "the error echoes the feature index here, not the function"
    );

    assert!(Hidpp20::is_reply_to(&reply, &request));
}

#[test]
fn an_error_reply_echoes_the_request_in_the_shifted_positions() {
    // Pins the error layout the error arm relies on.
    for (request_bytes, reply_bytes, code) in [
        (&BAD_FUNCTION_REQUEST, &BAD_FUNCTION_REPLY, 7u8),
        (&BAD_FEATURE_REQUEST, &BAD_FEATURE_REPLY, 6),
    ] {
        let request = parse(request_bytes);
        let reply = parse(reply_bytes);

        assert_eq!(
            reply.function, request.feature_index,
            "byte 3 of an error is the failed request's feature index"
        );
        assert_eq!(
            reply.params[0], request.function,
            "params[0] is the failed request's function|software id"
        );
        assert_eq!(reply.params[1], code, "params[1] is the error code");
    }
}

#[test]
fn the_software_id_of_an_error_is_not_where_it_normally_lives() {
    // The reason the error arm reads `params[0]` instead of `function`.
    let reply = parse(&BAD_FUNCTION_REPLY);

    assert_ne!(
        reply.function & 0x0f,
        Message::SOFTWARE_ID,
        "the low nibble of `function` is not our software id on an error"
    );
    assert_eq!(
        reply.params[0] & 0x0f,
        Message::SOFTWARE_ID,
        "it is down in params[0]"
    );
}

// --------------------------------------------------------- rejections ---

#[test]
fn a_reply_for_another_device_is_rejected() {
    // 0xff is wired; 0x01..0x06 are behind a receiver sharing one node.
    let request = parse(&VERSION_REQUEST);
    assert_eq!(request.device_index, DEVICE_INDEX_WIRED);

    for device_index in [0x00, 0x01, 0x02, 0x06, 0xfe] {
        let mut bytes = VERSION_REPLY;
        bytes[1] = device_index;

        assert!(
            !Hidpp20::is_reply_to(&parse(&bytes), &request),
            "a reply from device {device_index:#04x} must not answer device 0xff"
        );
    }
}

#[test]
fn a_notification_is_never_a_reply() {
    // No explicit zero check: the whole `function` byte is compared and our swid is never 0.
    let request = parse(&VERSION_REQUEST);

    for function_nibble in 0u8..=0x0f {
        let note = notification(request.feature_index, function_nibble);

        assert_eq!(note.function & 0x0f, 0, "software id 0");
        assert!(
            !Hidpp20::is_reply_to(&note, &request),
            "a notification with function nibble {function_nibble:#x} was taken for a reply"
        );
    }
}

#[test]
fn a_reply_about_a_different_feature_is_rejected() {
    // Two features can be mid-conversation with the same function number.
    let request = parse(&GET_FEATURE_REQUEST);

    for feature_index in [0x01, 0x02, 0x0a, 0x0c, 0x7f] {
        let mut bytes = GET_FEATURE_REPLY;
        bytes[2] = feature_index;

        assert!(
            !Hidpp20::is_reply_to(&parse(&bytes), &request),
            "a reply from feature {feature_index:#04x} must not answer feature 0x00"
        );
    }
}

#[test]
fn a_reply_to_a_different_function_is_rejected() {
    // getFeature (0) vs getProtocolVersion (1), both on the root feature.
    let request = parse(&GET_FEATURE_REQUEST);
    let reply = parse(&VERSION_REPLY);

    assert_eq!(reply.feature_index, request.feature_index, "both root");
    assert_ne!(reply.function, request.function);
    assert!(!Hidpp20::is_reply_to(&reply, &request));
}

#[test]
fn an_error_for_a_different_request_is_rejected() {
    // Same device, same marker; only the echoed fields tell them apart.
    let bad_function = (parse(&BAD_FUNCTION_REQUEST), parse(&BAD_FUNCTION_REPLY));
    let bad_feature = (parse(&BAD_FEATURE_REQUEST), parse(&BAD_FEATURE_REPLY));

    assert!(!Hidpp20::is_reply_to(&bad_feature.1, &bad_function.0));
    assert!(!Hidpp20::is_reply_to(&bad_function.1, &bad_feature.0));
}

#[test]
fn an_error_with_no_params_is_rejected_without_panicking() {
    // Empty params: indexing `params[0]` would panic.
    let mut reply = parse(&BAD_FUNCTION_REPLY);
    reply.params.clear();

    assert!(!Hidpp20::is_reply_to(&reply, &parse(&BAD_FUNCTION_REQUEST)));
}

// ----------------------------------------------------------- properties ---

#[test]
fn matching_does_not_depend_on_the_reply_report_length() {
    // Short requests get long replies, so the matcher can't key off the report ID.
    let request = parse(&VERSION_REQUEST);

    let long = parse(&VERSION_REPLY);

    // Byte 0 changes too; a truncated 0x11 report is malformed, not short.
    let mut short_bytes = [0u8; 7];
    short_bytes.copy_from_slice(&VERSION_REPLY[..7]);
    short_bytes[0] = REPORT_ID_SHORT;
    let short = parse(&short_bytes);

    assert_eq!(long.report_id, REPORT_ID_LONG);
    assert_eq!(short.report_id, REPORT_ID_SHORT);

    assert!(Hidpp20::is_reply_to(&long, &request));
    assert!(Hidpp20::is_reply_to(&short, &request));
}

#[test]
fn a_request_is_not_a_reply_to_itself() {
    // Our own request matches on the normal arm, so `request` must never read
    // back its own write.
    let request = parse(&VERSION_REQUEST);

    assert!(
        Hidpp20::is_reply_to(&request, &request),
        "a request looks like its own reply: `request` must never read back \
         what it wrote, and hidraw does not echo, so this is latent only"
    );
}

// ------------------------------------------------------- software IDs ---
//
// A dozing Bolt mouse answers its first request in 520-570 ms, past
// REQUEST_TIMEOUT. The next request goes out, the late reply lands first,
// and with one fixed software ID every getFeature looks the same
// (`10 01 00 0a ..`), so it was taken as the answer. Captured on an MX Master
// 3S: getFeature(0x2201) late with index 0x0d, then getFeature(0x8060)'s own
// reply, 0x00. Rotating the ID per request is what tells them apart.

#[test]
fn software_ids_are_never_zero() {
    // Zero is how the device marks a notification nobody asked for.
    let counter = AtomicU8::new(0);
    for _ in 0..1000 {
        assert_ne!(next_software_id(&counter), 0);
    }
}

#[test]
fn software_ids_fit_in_the_low_nibble() {
    // The high nibble is the function; an ID of 0x10 would change it.
    let counter = AtomicU8::new(0);
    for _ in 0..1000 {
        let id = next_software_id(&counter);
        assert!(id <= 0x0f, "{id:#04x} spills into the function nibble");
    }
}

#[test]
fn fifteen_ids_in_a_row_are_each_value_once() {
    let counter = AtomicU8::new(0);
    let mut ids: Vec<u8> = (0..15).map(|_| next_software_id(&counter)).collect();
    ids.sort();
    assert_eq!(ids, (1..=15).collect::<Vec<u8>>());
}

#[test]
fn the_rotation_holds_past_the_counters_own_wraparound() {
    // 1000 calls takes a u8 counter round several times. Every 15 in a row
    // must still be distinct, including the ones either side of the wrap.
    let counter = AtomicU8::new(0);
    let ids: Vec<u8> = (0..1000).map(|_| next_software_id(&counter)).collect();
    for (start, window) in ids.windows(15).enumerate() {
        let mut sorted = window.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            15,
            "a repeat within calls {start}..{}: {window:?}",
            start + 15
        );
    }
}

// --- request, against a fake device ---
//
// A datagram socket pair stands in for the node: one write is one read, as
// with hidraw. A thread on the far end plays the mouse.
//
// These share the process-wide software ID counter. Two requests of one
// test 15 calls apart would get the same ID, and with half-second timeouts
// letting other tests run in between, that can happen. So each takes
// `serial()` and its requests are consecutive.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::AtomicU8;
use std::thread;

use crate::hid::HidInfo;
use crate::types::{BusType, MacroEvent};

/// Bolt slot 1, where the MX Master 3S was.
const SLOT: u8 = 0x01;

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn fake_node() -> (HidrawDevice, UnixDatagram) {
    let (ours, mouse) = UnixDatagram::pair().expect("socketpair");
    let info = HidInfo {
        bus: BusType::Usb,
        vendor: 0x046d,
        product: 0xc548,
        name: "fake receiver".to_string(),
        phys: "test".to_string(),
    };
    let node = HidrawDevice::from_parts(File::from(OwnedFd::from(ours)), "/dev/fake-hidpp", info);
    (node, mouse)
}

/// The next request the mouse sees.
fn recv(mouse: &UnixDatagram) -> Vec<u8> {
    let mut buf = [0u8; 64];
    let n = mouse.recv(&mut buf).expect("the mouse reads a request");
    buf[..n].to_vec()
}

/// A long reply echoing `request`'s header, software ID included.
fn reply(request: &[u8], params: &[u8]) -> Vec<u8> {
    let mut r = vec![0x11, request[1], request[2], request[3]];
    r.extend_from_slice(params);
    r.resize(LONG_LEN, 0);
    r
}

/// A 2.0 error reply to `request`: `ff`, then its feature index and
/// function|swid, then the code.
fn error_reply(request: &[u8], code: u8) -> Vec<u8> {
    let mut r = vec![0x11, request[1], 0xff, request[2], request[3], code];
    r.resize(LONG_LEN, 0);
    r
}

fn get_feature(id: u16) -> Message {
    Message::short(SLOT, 0x00, 0x00, &id.to_be_bytes()).unwrap()
}

#[test]
fn two_requests_in_a_row_go_out_with_different_software_ids() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..2 {
            let req = recv(&mouse);
            mouse.send(&reply(&req, &[0x0d, 0x00, 0x02])).unwrap();
            seen.push(req[3]);
        }
        seen
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    hidpp.request(&get_feature(0x2201)).unwrap();
    hidpp.request(&get_feature(0x2201)).unwrap();
    let seen = device.join().unwrap();

    assert_ne!(
        seen[0] & 0x0f,
        seen[1] & 0x0f,
        "same software ID twice: {seen:02x?}"
    );
    assert!(
        seen.iter().all(|b| b & 0x0f != 0),
        "a zero software ID: {seen:02x?}"
    );
}

#[test]
fn only_the_software_id_nibble_differs_from_the_message_given() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let req = recv(&mouse);
        mouse.send(&reply(&req, &[0x0d, 0x00, 0x02])).unwrap();
        req
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    // DPI list, sensor 0: function 1, so a high nibble that isn't zero.
    let message = Message::short(SLOT, 0x0d, 0x01, &[0x00]).unwrap();
    hidpp.request(&message).unwrap();
    let sent = device.join().unwrap();

    let expected = message.to_bytes();
    assert_eq!(sent.len(), expected.len());
    assert_eq!(
        sent[..3],
        expected[..3],
        "report id, device index, feature index"
    );
    assert_eq!(sent[3] & 0xf0, 0x10, "function 1 in the high nibble");
    assert_eq!(sent[4..], expected[4..], "params");
}

#[test]
fn the_reply_comes_back_with_the_software_id_it_went_out_with() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let req = recv(&mouse);
        mouse.send(&reply(&req, &[0x0d, 0x00, 0x02])).unwrap();
        req[3]
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    let answer = hidpp.request(&get_feature(0x2201)).unwrap();
    let sent = device.join().unwrap();

    assert_eq!(answer.function, sent);
    assert_eq!(answer.params[0], 0x0d);
}

#[test]
fn a_late_reply_to_a_timed_out_request_does_not_answer_the_next() {
    let _serial = serial();
    // The capture: 0x2201's answer (0x0d) lands after 0x8060 has gone out,
    // just ahead of 0x8060's own (0x00, unsupported).
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let first = recv(&mouse); // getFeature(0x2201), left unanswered
        let second = recv(&mouse); // getFeature(0x8060)
        mouse.send(&reply(&first, &[0x0d, 0x00, 0x02])).unwrap();
        mouse.send(&reply(&second, &[0x00, 0x00, 0x00])).unwrap();
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    assert!(matches!(
        hidpp.request(&get_feature(0x2201)),
        Err(Error::Timeout { .. })
    ));
    let answer = hidpp.request(&get_feature(0x8060)).unwrap();
    device.join().unwrap();

    assert_eq!(
        answer.params[0], 0x00,
        "took 0x2201's late index for 0x8060's"
    );
}

#[test]
fn a_late_error_to_a_timed_out_request_does_not_answer_the_next() {
    let _serial = serial();
    // Errors carry the request's function|swid in params[0], so they rotate
    // too. Without that, this would come back as Err for a request that
    // worked.
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let first = recv(&mouse);
        let second = recv(&mouse);
        mouse.send(&error_reply(&first, 0x05)).unwrap();
        mouse.send(&reply(&second, &[0x0d, 0x00, 0x02])).unwrap();
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    assert!(hidpp.request(&get_feature(0x2201)).is_err());
    let answer = hidpp
        .request(&get_feature(0x2201))
        .expect("the late error belonged to the first request");
    device.join().unwrap();

    assert_eq!(answer.params[0], 0x0d);
}

#[test]
fn a_late_reply_left_waiting_does_not_answer_a_later_request() {
    let _serial = serial();
    // The late reply turns up after the retry already had its answer, and
    // sits on the fd until the request after that.
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let first = recv(&mouse); // unanswered
        let second = recv(&mouse);
        mouse.send(&reply(&second, &[0x0d, 0x00, 0x02])).unwrap();
        let third = recv(&mouse);
        mouse.send(&reply(&first, &[0x0d, 0x00, 0x02])).unwrap();
        mouse.send(&reply(&third, &[0x05, 0x00, 0x01])).unwrap();
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    assert!(hidpp.request(&get_feature(0x2201)).is_err());
    assert_eq!(hidpp.request(&get_feature(0x2201)).unwrap().params[0], 0x0d);
    let answer = hidpp.request(&get_feature(0x0005)).unwrap();
    device.join().unwrap();

    assert_eq!(
        answer.params[0], 0x05,
        "took the stale 0x2201 reply for 0x0005"
    );
}

// ------------------------------------------------------------- wake ---
//
// Measured on the MX Master 3S through a Bolt: ~15 ms awake, 520-1040 ms
// for the first request after ~2 s idle, ~15 ms again after that.
// REQUEST_TIMEOUT is 500 ms, so a dozing mouse misses one ping or two.

use std::time::Duration;

/// HID++ 4.5, as the MX Master 3S reports.
const VERSION: [u8; 3] = [0x04, 0x05, PING_DATA];

/// How a receiver answers for a paired mouse it can't reach: a HID++ 1.0
/// error (`8f`) in a short report, with the request's feature index and
/// function|swid where a 2.0 error has them.
fn receiver_error(request: &[u8], code: u8) -> Vec<u8> {
    vec![0x10, request[1], 0x8f, request[2], request[3], code, 0x00]
}

/// Every request the mouse sees until none comes for `quiet`.
fn all_requests(mouse: &UnixDatagram, quiet: Duration) -> Vec<Vec<u8>> {
    mouse.set_read_timeout(Some(quiet)).unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 64];
    while let Ok(n) = mouse.recv(&mut buf) {
        seen.push(buf[..n].to_vec());
    }
    seen
}

/// Long enough that a further ping, sent at most REQUEST_TIMEOUT after the
/// last, would be seen.
const QUIET: Duration = Duration::from_millis(800);

#[test]
fn wake_returns_the_protocol_version() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&reply(&ping, &VERSION)).unwrap();
        ping
    });
    let version = Hidpp20::new(&mut node, SLOT).wake().unwrap();
    let ping = device.join().unwrap();

    assert_eq!(version, (4, 5));
    assert_eq!(
        ping[..3],
        [0x10, SLOT, 0x00],
        "short, this slot, root feature"
    );
    assert_eq!(ping[3] >> 4, 0x01, "getProtocolVersion");
    assert_eq!(ping[6], 0x5a, "the ping byte");
}

#[test]
fn an_awake_mouse_is_pinged_once() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&reply(&ping, &VERSION)).unwrap();
        1 + all_requests(&mouse, QUIET).len()
    });
    Hidpp20::new(&mut node, SLOT).wake().unwrap();
    assert_eq!(device.join().unwrap(), 1);
}

#[test]
fn a_mouse_that_misses_the_first_ping_answers_the_second() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        recv(&mouse); // dozing: no answer in time
        let second = recv(&mouse);
        mouse.send(&reply(&second, &VERSION)).unwrap();
    });
    let version = Hidpp20::new(&mut node, SLOT).wake();
    device.join().unwrap();

    assert_eq!(version.unwrap(), (4, 5));
}

#[test]
fn a_mouse_that_misses_two_pings_answers_the_third() {
    // The 1040 ms case: asleep through the first two windows.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        recv(&mouse);
        recv(&mouse);
        let third = recv(&mouse);
        mouse.send(&reply(&third, &VERSION)).unwrap();
    });
    let version = Hidpp20::new(&mut node, SLOT).wake();
    device.join().unwrap();

    assert_eq!(version.unwrap(), (4, 5));
}

#[test]
fn the_late_answer_to_the_first_ping_does_not_upset_the_second() {
    // What the MX actually does: the first ping's answer arrives after the
    // retry has gone out, then the retry's own.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let first = recv(&mouse);
        let second = recv(&mouse);
        mouse.send(&reply(&first, &VERSION)).unwrap();
        mouse.send(&reply(&second, &VERSION)).unwrap();
    });
    let version = Hidpp20::new(&mut node, SLOT).wake();
    device.join().unwrap();

    assert_eq!(version.unwrap(), (4, 5));
}

#[test]
fn a_mouse_that_never_answers_is_a_timeout_after_three_pings() {
    // Asleep for real, or out of range with no receiver error: give up
    // rather than keep the caller waiting.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || all_requests(&mouse, QUIET).len());
    let result = Hidpp20::new(&mut node, SLOT).wake();
    let pings = device.join().unwrap();

    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    assert_eq!(pings, 3, "two retries, not more");
}

#[test]
fn a_receiver_error_is_an_answer_and_not_retried() {
    // CONNECT_FAIL: paired, no radio link. Pinging again won't help, and
    // add_receiver treats it as asleep.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&receiver_error(&ping, 0x04)).unwrap();
        1 + all_requests(&mouse, QUIET).len()
    });
    let result = Hidpp20::new(&mut node, SLOT).wake();
    let pings = device.join().unwrap();

    assert!(
        matches!(
            result,
            Err(Error::Hidpp10 {
                sub_id: 0x00,
                register: 0x10,
                code: 0x04
            })
        ),
        "{result:?}"
    );
    assert_eq!(pings, 1);
}

#[test]
fn the_wired_index_is_pinged_too() {
    // Nothing receiver-specific: a wired mouse gets the same ping at 0xff.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&reply(&ping, &[0x04, 0x02, PING_DATA])).unwrap();
        ping[1]
    });
    let version = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).wake().unwrap();

    assert_eq!(device.join().unwrap(), 0xff);
    assert_eq!(version, (4, 2), "the G502's HID++ 4.2");
}

// ---------------------------------------------------- dj child nodes ---
//
// hid-logitech-dj gives each Unifying mouse a node of its own. Whatever
// device index goes out on it, the reply carries the mouse's receiver slot.
// So a node with no slot is pinged at 0xff and wake keeps the index the
// reply came back with: 0xff on a wired mouse, the slot on a dj child.
// Requests after that go out at the learned index, which the MX Vertical
// answered on hardware too. A slot given by add_receiver is never relearned.

/// The MX Vertical's own node, `046d:407b` under a Unifying receiver,
/// answering `10 ff 00 1a 00 00 5a`: slot 1, HID++ 4.5, the ping byte back.
const MX_VERTICAL_PING_REPLY: [u8; 20] = [
    0x11, 0x01, 0x00, 0x1a, 0x04, 0x05, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// `report` as dj hands it back on a child's node: from `slot`.
fn from_slot(slot: u8, mut report: Vec<u8>) -> Vec<u8> {
    report[1] = slot;
    report
}

/// The captured reply, answering `ping`: its software ID, nothing else changed.
fn mx_vertical_ping_reply(ping: &[u8]) -> Vec<u8> {
    let mut r = MX_VERTICAL_PING_REPLY.to_vec();
    r[3] = ping[3];
    r
}

#[test]
fn a_dj_child_answers_the_wired_ping_from_its_slot_and_wake_keeps_it() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&mx_vertical_ping_reply(&ping)).unwrap();
        (ping, 1 + all_requests(&mouse, QUIET).len())
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    let version = hidpp.wake();
    let (ping, pings) = device.join().unwrap();

    assert_eq!(ping[..3], [0x10, 0xff, 0x00], "out at the wired index");
    assert_eq!(ping[4..], [0x00, 0x00, 0x5a]);
    assert_eq!(pings, 1, "the first reply answered it");
    assert_eq!(version.unwrap(), (4, 5), "the MX Vertical's HID++ 4.5");
    assert_eq!(hidpp.device_index, 0x01, "the slot the reply came from");
}

#[test]
fn after_wake_a_dj_childs_requests_go_out_at_its_slot() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&mx_vertical_ping_reply(&ping)).unwrap();
        let get = recv(&mouse);
        mouse
            .send(&from_slot(0x01, reply(&get, &[0x0d, 0x00, 0x02])))
            .unwrap();
        get
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    let index = hidpp.feature_index(0x2201);
    let get = device.join().unwrap();

    assert_eq!(get[..3], [0x10, 0x01, 0x00], "getFeature, at slot 1");
    assert_eq!(get[4..6], [0x22, 0x01]);
    assert_eq!(index.unwrap(), Some(0x0d), "and its reply taken");
}

#[test]
fn a_wired_mouse_stays_at_0xff_after_wake() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&reply(&ping, &[0x04, 0x02, PING_DATA])).unwrap();
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    device.join().unwrap();

    assert_eq!(hidpp.device_index, 0xff);
}

#[test]
fn a_reply_from_another_slot_never_answers_a_slot_ping() {
    // A Bolt node carries every paired mouse. Slot 2 answering someone
    // else's ping isn't slot 1 waking up.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        // Every ping answered from slot 2, until none comes for QUIET: a
        // wake that takes one of these returns early, and this still ends.
        mouse.set_read_timeout(Some(QUIET)).unwrap();
        let mut buf = [0u8; 64];
        let mut pings = 0;
        while let Ok(n) = mouse.recv(&mut buf) {
            pings += 1;
            mouse
                .send(&from_slot(0x02, reply(&buf[..n], &VERSION)))
                .unwrap();
        }
        pings
    });
    let mut hidpp = Hidpp20::new(&mut node, SLOT);
    let result = hidpp.wake();
    let pings = device.join().unwrap();

    assert!(matches!(result, Err(Error::Timeout { .. })), "{result:?}");
    assert_eq!(pings, 3, "slot 2's replies were all passed over");
    assert_eq!(hidpp.device_index, SLOT, "a given slot isn't relearned");
}

#[test]
fn only_the_ping_reply_says_which_slot_a_dj_child_is() {
    // A notification from the mouse can land first. It carries a device
    // index too, but it isn't the answer to the ping.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse
            .send(&from_slot(0x02, notification(0x04, 0x00).to_bytes()))
            .unwrap();
        mouse.send(&mx_vertical_ping_reply(&ping)).unwrap();
        1 + all_requests(&mouse, QUIET).len()
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    let version = hidpp.wake();
    let pings = device.join().unwrap();

    assert_eq!(pings, 1, "the notification was taken for the ping's answer");
    assert_eq!(version.unwrap(), (4, 5));
    assert_eq!(hidpp.device_index, 0x01);
}

#[test]
fn a_late_error_on_a_wired_node_is_not_the_pings_answer() {
    // Learning the index lets any index through for the ping, nothing else:
    // feature, function and software ID still have to match. Here a
    // request that timed out gets its error after the ping has gone out.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        // getFeature at 0xff, a software ID no request here went out with.
        let earlier = [0x10, 0xff, 0x00, 0x00, 0x22, 0x01, 0x00];
        mouse.send(&error_reply(&earlier, 0x05)).unwrap();
        mouse.send(&reply(&ping, &[0x04, 0x02, PING_DATA])).unwrap();
        1 + all_requests(&mouse, QUIET).len()
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    let version = hidpp.wake();
    let pings = device.join().unwrap();

    assert_eq!(
        version.unwrap(),
        (4, 2),
        "the G502's ping answer, not the error"
    );
    assert_eq!(pings, 1);
    assert_eq!(hidpp.device_index, 0xff);
}

#[test]
fn a_dj_childs_receiver_error_is_an_answer_too() {
    // Paired but out of reach: the receiver says so from the slot, as it
    // does for add_receiver's slots. One ping, not three timeouts.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse
            .send(&from_slot(0x01, receiver_error(&ping, 0x04)))
            .unwrap();
        1 + all_requests(&mouse, QUIET).len()
    });
    let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).wake();
    let pings = device.join().unwrap();

    assert!(
        matches!(result, Err(Error::Hidpp10 { code: 0x04, .. })),
        "{result:?}"
    );
    assert_eq!(pings, 1);
}

// ------------------------------------------- Unifying error 9 (asleep) ---
//
// A Unifying receiver answers for a paired mouse whose radio is off with a
// HID++ 1.0 error 9 (RESOURCE_ERROR), straight away. Measured on hardware,
// pinging every 250 ms:
//
// - original MX Master (`4041`, slot 2): error 9 for four pings, then
//   answering from 1125 ms on, untouched. Seen twice. Nothing in between.
// - MX Vertical (`407b`, slot 1): error 9 for 40 pings over 10 s. Only
//   moving it ends that.
//
// So error 9 is retried every 250 ms, eight pings in all, then given up.
// Only the receiver's 1.0 error 9: in a 2.0 error, 9 is UNSUPPORTED, from the
// mouse itself. Bolt's CONNECT_FAIL (4) stays unretried, as above.

use std::time::Instant;

/// The original MX Master's dj slot, from sysfs `HID_PHYS ...input2:2`.
const MX_MASTER_SLOT: u8 = 0x02;

const ERR_RESOURCE_ERROR: u8 = 0x09;

/// Each ping until none comes for `quiet`, with when it arrived, answering
/// the `n`th (from 0) with `answer(n, ping)`.
fn pings_answered(
    mouse: &UnixDatagram,
    quiet: Duration,
    answer: impl Fn(usize, &[u8]) -> Vec<u8>,
) -> Vec<Instant> {
    mouse.set_read_timeout(Some(quiet)).unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 64];
    while let Ok(n) = mouse.recv(&mut buf) {
        seen.push(Instant::now());
        mouse.send(&answer(seen.len() - 1, &buf[..n])).unwrap();
    }
    seen
}

fn is_error_9<T: std::fmt::Debug>(result: &Result<T>) -> bool {
    // The receiver answered, so 1.0, whatever the request was.
    matches!(result, Err(Error::Hidpp10 { code: 0x09, .. }))
}

#[test]
fn a_unifying_mouse_that_wakes_itself_answers_after_four_error_9s() {
    // The MX Master's own numbers: four errors, the fifth ping answered.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        pings_answered(&mouse, QUIET, |n, ping| match n {
            0..=3 => from_slot(MX_MASTER_SLOT, receiver_error(ping, ERR_RESOURCE_ERROR)),
            _ => from_slot(MX_MASTER_SLOT, reply(ping, &VERSION)),
        })
        .len()
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    let version = hidpp.wake();
    let pings = device.join().unwrap();

    assert_eq!(version.unwrap(), (4, 5), "the MX Master's HID++ 4.5");
    assert_eq!(pings, 5, "four error 9s, then the answer, then nothing");
    assert_eq!(hidpp.device_index, 0x02, "learned from the answer");
}

#[test]
fn a_unifying_mouse_in_deep_sleep_is_given_up_on_after_eight_pings() {
    // The MX Vertical: error 9 however long you wait.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        pings_answered(&mouse, QUIET, |_, ping| {
            from_slot(0x01, receiver_error(ping, ERR_RESOURCE_ERROR))
        })
    });
    let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).wake();
    let pings = device.join().unwrap();

    assert!(is_error_9(&result), "{result:?}");
    assert_eq!(pings.len(), 8, "the first ping and seven retries");
}

#[test]
fn error_9_retries_wait_a_quarter_second_each() {
    // The error is back in about a millisecond, so without a pause eight
    // pings would all be spent before the mouse could wake.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        pings_answered(&mouse, QUIET, |_, ping| {
            from_slot(0x01, receiver_error(ping, ERR_RESOURCE_ERROR))
        })
    });
    let _ = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).wake();
    let pings = device.join().unwrap();

    assert!(pings.len() > 1, "never retried, so no gaps to measure");
    for (n, pair) in pings.windows(2).enumerate() {
        let gap = pair[1] - pair[0];
        assert!(
            gap >= Duration::from_millis(240),
            "ping {} came {gap:?} after the one before",
            n + 1
        );
    }
    let span = *pings.last().unwrap() - pings[0];
    assert!(
        span < Duration::from_millis(2500),
        "eight pings took {span:?}, not about 1.75 s"
    );
}

#[test]
fn an_error_9_from_a_given_slot_is_retried_too() {
    // add_receiver's case: slot known up front, not learned. Same receiver
    // error, so the same retries.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        pings_answered(&mouse, QUIET, |n, ping| match n {
            0 => receiver_error(ping, ERR_RESOURCE_ERROR),
            _ => reply(ping, &VERSION),
        })
        .len()
    });
    let version = Hidpp20::new(&mut node, SLOT).wake();
    let pings = device.join().unwrap();

    assert_eq!(version.unwrap(), (4, 5));
    assert_eq!(pings, 2);
}

#[test]
fn a_hidpp20_error_9_is_the_mouses_unsupported_and_not_retried() {
    // ff, not 8f: the mouse itself answered, and 9 there is UNSUPPORTED.
    // Asking again gets the same answer.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        pings_answered(&mouse, QUIET, |_, ping| error_reply(ping, 0x09)).len()
    });
    let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).wake();
    let pings = device.join().unwrap();

    assert!(
        matches!(result, Err(Error::Hidpp { code: 0x09, .. })),
        "{result:?}"
    );
    assert_eq!(pings, 1);
}

#[test]
fn other_receiver_errors_are_still_not_retried() {
    // Only 9 was measured as something that clears. INVALID_PARAM (0x0b)
    // won't.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        pings_answered(&mouse, QUIET, |_, ping| {
            from_slot(0x01, receiver_error(ping, 0x0b))
        })
        .len()
    });
    let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).wake();
    let pings = device.join().unwrap();

    assert!(
        matches!(result, Err(Error::Hidpp10 { code: 0x0b, .. })),
        "{result:?}"
    );
    assert_eq!(pings, 1);
}

// --------------------------------------------- long-only (Bluetooth LE) ---
//
// The MX Master 3 for Mac over Bluetooth declares report 0x11 only. Its
// node took a long ping and answered it; a short one was accepted by the
// write and never answered. So on a long_only node every request goes out
// long: same header, same params, zero-padded to 20 bytes.

/// The long ping as sent to the MX Master 3 for Mac's Bluetooth node (swid 0xa).
const MX_MASTER_3_BLUETOOTH_PING: [u8; 20] = [
    0x11, 0xff, 0x00, 0x1a, 0x00, 0x00, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// Its answer: from 0xff, HID++ 4.5, the ping byte back.
const MX_MASTER_3_BLUETOOTH_PING_REPLY: [u8; 20] = [
    0x11, 0xff, 0x00, 0x1a, 0x04, 0x05, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// The captured reply, answering `ping`: its software ID, nothing else changed.
fn bluetooth_ping_reply(ping: &[u8]) -> Vec<u8> {
    let mut r = MX_MASTER_3_BLUETOOTH_PING_REPLY.to_vec();
    r[3] = ping[3];
    r
}

#[test]
fn a_long_only_node_is_pinged_with_a_long_report() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let ping = recv(&mouse);
        mouse.send(&bluetooth_ping_reply(&ping)).unwrap();
        (ping, 1 + all_requests(&mouse, QUIET).len())
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    hidpp.long_only = true;
    let version = hidpp.wake();
    let (ping, pings) = device.join().unwrap();

    assert_eq!(ping.len(), 20, "long, not short: {ping:02x?}");
    assert_eq!(ping[..3], MX_MASTER_3_BLUETOOTH_PING[..3]);
    assert_eq!(ping[3] >> 4, 0x01, "getProtocolVersion");
    assert_eq!(ping[4..], MX_MASTER_3_BLUETOOTH_PING[4..]);
    assert_eq!(pings, 1, "the first ping was answered");
    assert_eq!(version.unwrap(), (4, 5), "the MX Master 3's HID++ 4.5");
    assert_eq!(hidpp.device_index, 0xff, "Bluetooth answers from 0xff");
}

#[test]
fn a_long_only_node_gets_a_short_request_long_with_the_same_params() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let get = recv(&mouse);
        mouse.send(&reply(&get, &[0x0d, 0x00, 0x02])).unwrap();
        get
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    hidpp.long_only = true;
    let index = hidpp.feature_index(0x2201);
    let get = device.join().unwrap();

    // getFeature(0x2201): 10 ff 00 0s 22 01 00 when short.
    assert_eq!(get.len(), 20, "{get:02x?}");
    assert_eq!(get[..3], [0x11, 0xff, 0x00]);
    assert_eq!(get[3] >> 4, 0x00, "getFeature");
    assert_eq!(
        get[4..],
        [0x22, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(index.unwrap(), Some(0x0d));
}

#[test]
fn a_long_request_goes_out_unchanged_on_a_long_only_node() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let req = recv(&mouse);
        mouse.send(&reply(&req, &[])).unwrap();
        req
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    hidpp.long_only = true;
    // memoryRead, sector 1 at offset 0x10: already long.
    let read = Message::long(DEVICE_INDEX_WIRED, 0x0c, 0x05, &[0x00, 0x01, 0x00, 0x10]).unwrap();
    hidpp.request(&read).unwrap();
    let sent = device.join().unwrap();

    let expected = read.to_bytes();
    assert_eq!(sent.len(), 20);
    assert_eq!(sent[..3], expected[..3]);
    assert_eq!(sent[3] >> 4, 0x05);
    assert_eq!(sent[4..], expected[4..]);
}

#[test]
fn a_node_with_short_reports_still_gets_them_short() {
    // The default: what every wired and receiver node has had all along.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let get = recv(&mouse);
        mouse.send(&reply(&get, &[0x0d, 0x00, 0x02])).unwrap();
        get
    });
    let mut hidpp = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
    assert!(!hidpp.long_only, "off unless the descriptor says so");
    hidpp.feature_index(0x2201).unwrap();
    let get = device.join().unwrap();

    assert_eq!(get.len(), 7, "{get:02x?}");
    assert_eq!(get[..3], [0x10, 0xff, 0x00]);
    assert_eq!(get[4..], [0x22, 0x01, 0x00]);
}

// ------------------------------------------------- 0x0005 DeviceName ---
//
// Params captured from the MX Master 3S in Bolt slot 1 (DeviceName at index
// 3) and the wired G502 HERO (index 4). `reply` rebuilds each header around
// the request's own software ID, so only the params are kept.

const MX_NAME_INDEX: u8 = 0x03;
/// "MX Master 3S", 12 bytes, then padding.
const MX_NAME: [u8; 12] = [
    0x4d, 0x58, 0x20, 0x4d, 0x61, 0x73, 0x74, 0x65, 0x72, 0x20, 0x33, 0x53,
];
const MX_NAME_AT_0: [u8; 16] = [
    0x4d, 0x58, 0x20, 0x4d, 0x61, 0x73, 0x74, 0x65, 0x72, 0x20, 0x33, 0x53, 0x00, 0x00, 0x00, 0x00,
];

const G502_NAME_INDEX: u8 = 0x04;
/// "G502 HERO Gaming Mouse", 22 bytes: no "Logitech".
const G502_NAME: [u8; 22] = [
    0x47, 0x35, 0x30, 0x32, 0x20, 0x48, 0x45, 0x52, 0x4f, 0x20, 0x47, 0x61, 0x6d, 0x69, 0x6e, 0x67,
    0x20, 0x4d, 0x6f, 0x75, 0x73, 0x65,
];

const G903_NAME_INDEX: u8 = 0x03;
/// "G903 LIGHTSPEED Wireless Gaming Mouse w/ HERO", 45 bytes: three chunks,
/// the last one 13 bytes and zero-padded.
const G903_NAME: [u8; 45] = [
    0x47, 0x39, 0x30, 0x33, 0x20, 0x4c, 0x49, 0x47, 0x48, 0x54, 0x53, 0x50, 0x45, 0x45, 0x44, 0x20,
    0x57, 0x69, 0x72, 0x65, 0x6c, 0x65, 0x73, 0x73, 0x20, 0x47, 0x61, 0x6d, 0x69, 0x6e, 0x67, 0x20,
    0x4d, 0x6f, 0x75, 0x73, 0x65, 0x20, 0x77, 0x2f, 0x20, 0x48, 0x45, 0x52, 0x4f,
];

/// All three mice answered `getDeviceType` with 3.
const MOUSE_KIND: u8 = 0x03;

/// Answers like a device with DeviceName at `index` (any other feature is
/// absent) until nothing comes for `QUIET`. Returns every request seen.
fn device_name_responder(
    mouse: UnixDatagram,
    index: u8,
    name: &'static [u8],
    kind: u8,
) -> thread::JoinHandle<Vec<Vec<u8>>> {
    thread::spawn(move || {
        mouse.set_read_timeout(Some(QUIET)).unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 64];
        while let Ok(n) = mouse.recv(&mut buf) {
            let req = buf[..n].to_vec();
            let params = match (req[2], req[3] >> 4) {
                (0x00, 0x00) if req[4..6] == [0x00, 0x05] => vec![index, 0x00, 0x00],
                (0x00, 0x00) => vec![0x00, 0x00, 0x00],
                (0x00, 0x01) => VERSION.to_vec(),
                (f, 0x00) if f == index => vec![name.len() as u8],
                (f, 0x01) if f == index => {
                    let from = usize::from(req[4]).min(name.len());
                    name[from..].iter().copied().take(16).collect()
                }
                (f, 0x02) if f == index => vec![kind],
                _ => panic!("a request DeviceName doesn't have: {req:02x?}"),
            };
            mouse.send(&reply(&req, &params)).unwrap();
            seen.push(req);
        }
        seen
    })
}

/// `(feature index, function)` of each request, software ID dropped.
fn calls(seen: &[Vec<u8>]) -> Vec<(u8, u8)> {
    seen.iter().map(|r| (r[2], r[3] >> 4)).collect()
}

// --- device_type_for_kind ---

#[test]
fn mice_trackpads_and_trackballs_are_all_mice() {
    for kind in [3, 4, 5] {
        assert_eq!(device_type_for_kind(kind), DeviceType::Mouse, "kind {kind}");
    }
}

#[test]
fn keyboards_and_numpads_are_keyboards() {
    for kind in [0, 2] {
        assert_eq!(
            device_type_for_kind(kind),
            DeviceType::Keyboard,
            "kind {kind}"
        );
    }
}

#[test]
fn every_other_kind_is_other() {
    // remote, presenter, receiver, headset, and codes past the known ones
    for kind in [1, 6, 7, 8, 0x13, 0xff] {
        assert_eq!(device_type_for_kind(kind), DeviceType::Other, "kind {kind}");
    }
}

// --- device_kind / device_name ---

#[test]
fn device_kind_asks_function_2_and_returns_the_code() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, MX_NAME_INDEX, &MX_NAME, MOUSE_KIND);
    let kind = Hidpp20::new(&mut node, SLOT)
        .device_kind(MX_NAME_INDEX)
        .unwrap();
    let seen = device.join().unwrap();

    assert_eq!(kind, 3);
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0][..3],
        [0x10, 0x01, 0x03],
        "short, slot 1, DeviceName"
    );
    assert_eq!(seen[0][3] >> 4, 0x02, "getDeviceType");
}

#[test]
fn a_short_name_is_the_length_then_one_chunk() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, MX_NAME_INDEX, &MX_NAME, MOUSE_KIND);
    let name = Hidpp20::new(&mut node, SLOT)
        .device_name(MX_NAME_INDEX)
        .unwrap();
    let seen = device.join().unwrap();

    assert_eq!(name, "MX Master 3S");
    assert_eq!(calls(&seen), [(0x03, 0x00), (0x03, 0x01)]);
    assert_eq!(seen[1][4], 0x00, "from offset 0");
}

#[test]
fn padding_past_the_length_is_not_part_of_the_name() {
    // The captured chunk: 12 name bytes and 4 zeros.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let count = recv(&mouse);
        mouse.send(&reply(&count, &[0x0c])).unwrap();
        let chunk = recv(&mouse);
        mouse.send(&reply(&chunk, &MX_NAME_AT_0)).unwrap();
    });
    let name = Hidpp20::new(&mut node, SLOT)
        .device_name(MX_NAME_INDEX)
        .unwrap();
    device.join().unwrap();

    assert_eq!(name.len(), 12);
    assert!(!name.contains('\0'), "{name:?}");
}

#[test]
fn a_long_name_takes_a_chunk_per_16_bytes() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, G502_NAME_INDEX, &G502_NAME, MOUSE_KIND);
    let name = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
        .device_name(G502_NAME_INDEX)
        .unwrap();
    let seen = device.join().unwrap();

    assert_eq!(name, "G502 HERO Gaming Mouse");
    assert_eq!(calls(&seen), [(0x04, 0x00), (0x04, 0x01), (0x04, 0x01)]);
    assert_eq!([seen[1][4], seen[2][4]], [0x00, 0x10], "offsets 0 and 16");
    assert!(seen.iter().all(|r| r[1] == 0xff), "wired index throughout");
}

#[test]
fn a_45_byte_name_takes_three_chunks_and_stops_at_the_length() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, G903_NAME_INDEX, &G903_NAME, MOUSE_KIND);
    let name = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
        .device_name(G903_NAME_INDEX)
        .unwrap();
    let seen = device.join().unwrap();

    assert_eq!(name, "G903 LIGHTSPEED Wireless Gaming Mouse w/ HERO");
    assert_eq!(
        calls(&seen),
        [(0x03, 0x00), (0x03, 0x01), (0x03, 0x01), (0x03, 0x01)]
    );
    assert_eq!(
        [seen[1][4], seen[2][4], seen[3][4]],
        [0x00, 0x10, 0x20],
        "offsets 0, 16 and 32"
    );
}

#[test]
fn an_empty_name_asks_for_no_chunk() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, MX_NAME_INDEX, b"", MOUSE_KIND);
    let name = Hidpp20::new(&mut node, SLOT)
        .device_name(MX_NAME_INDEX)
        .unwrap();
    let seen = device.join().unwrap();

    assert_eq!(name, "");
    assert_eq!(calls(&seen), [(0x03, 0x00)]);
}

#[test]
fn a_chunk_the_device_refuses_is_an_error() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = thread::spawn(move || {
        let count = recv(&mouse);
        mouse.send(&reply(&count, &[0x0c])).unwrap();
        let chunk = recv(&mouse);
        mouse.send(&error_reply(&chunk, 0x02)).unwrap(); // invalid argument
    });
    let result = Hidpp20::new(&mut node, SLOT).device_name(MX_NAME_INDEX);
    device.join().unwrap();
    assert!(result.is_err(), "{result:?}");
}

// --- describe ---

#[test]
fn describe_finds_device_name_then_reads_name_and_type() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, MX_NAME_INDEX, &MX_NAME, MOUSE_KIND);
    let found = Hidpp20::new(&mut node, SLOT).describe().unwrap();
    let seen = device.join().unwrap();

    assert_eq!(
        found,
        Some(Unlisted {
            name: "MX Master 3S".to_string(),
            device_type: DeviceType::Mouse,
        })
    );
    assert_eq!(seen[0][..3], [0x10, 0x01, 0x00], "root feature first");
    assert_eq!(seen[0][4..6], [0x00, 0x05], "getFeature(0x0005)");
}

#[test]
fn describe_a_device_without_device_name_is_none() {
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    // Index 0 for 0x0005: absent.
    let device = device_name_responder(mouse, 0x00, &MX_NAME, MOUSE_KIND);
    let found = Hidpp20::new(&mut node, SLOT).describe().unwrap();
    let seen = device.join().unwrap();

    assert_eq!(found, None);
    assert_eq!(seen.len(), 1, "nothing asked after getFeature");
}

#[test]
fn describe_reports_a_keyboard_as_one() {
    // Hand-built: the MX's answers with kind 0. Judging the kind is the
    // claim's job, not describe's.
    let _serial = serial();
    let (mut node, mouse) = fake_node();
    let device = device_name_responder(mouse, MX_NAME_INDEX, &MX_NAME, KIND_KEYBOARD);
    let found = Hidpp20::new(&mut node, SLOT).describe().unwrap();
    device.join().unwrap();

    assert_eq!(found.map(|f| f.device_type), Some(DeviceType::Keyboard));
}

// ------------------------------------------------- 0x8100 OnboardProfiles ---

/// Grouped so `cargo test onboard` picks up every one.
mod onboard {
    use super::*;

    /// Where each mouse keeps 0x8100.
    const G502_ONBOARD_INDEX: u8 = 0x0c;
    const G903_ONBOARD_INDEX: u8 = 0x08;

    /// `getProfilesDescription` from a wired G502 HERO: format 2, 5 profiles,
    /// 5 factory, 11 buttons, 16 sectors of 256 bytes.
    const G502_DESCRIPTION: [u8; 16] = [
        0x01, 0x02, 0x01, 0x05, 0x05, 0x0b, 0x10, 0x01, 0x00, 0x0a, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ];
    /// From a wired G903 HERO: format 4, 5 profiles, 1 factory, 12 buttons,
    /// 16 sectors of 255 bytes.
    const G903_DESCRIPTION: [u8; 16] = [
        0x01, 0x04, 0x01, 0x05, 0x01, 0x0c, 0x10, 0x00, 0xff, 0x0a, 0x04, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ];
    /// `getMode` from both: onboard.
    const ONBOARD_MODE_REPLY: [u8; 1] = [0x01];
    /// `getCurrentProfile` from both: sector 1.
    const CURRENT_PROFILE_REPLY: [u8; 2] = [0x00, 0x01];

    /// Answers one request with `params` and hands back what it was asked.
    fn answer_once(mouse: UnixDatagram, params: &'static [u8]) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let request = recv(&mouse);
            mouse.send(&reply(&request, params)).unwrap();
            request
        })
    }

    // --- OnboardInfo::parse ---

    #[test]
    fn the_g502_description_parses_field_by_field() {
        assert_eq!(
            OnboardInfo::parse(&G502_DESCRIPTION).unwrap(),
            OnboardInfo {
                memory_model: 1,
                profile_format: 2,
                macro_format: 1,
                profile_count: 5,
                factory_profile_count: 5,
                button_count: 11,
                sector_count: 16,
                sector_size: 256,
                mechanical_layout: 0x0a,
                various_info: 0x01,
            }
        );
    }

    #[test]
    fn the_g903_description_parses_field_by_field() {
        assert_eq!(
            OnboardInfo::parse(&G903_DESCRIPTION).unwrap(),
            OnboardInfo {
                memory_model: 1,
                profile_format: 4,
                macro_format: 1,
                profile_count: 5,
                factory_profile_count: 1,
                button_count: 12,
                sector_count: 16,
                sector_size: 255,
                mechanical_layout: 0x0a,
                various_info: 0x04,
            }
        );
    }

    #[test]
    fn the_sector_size_is_big_endian() {
        // 01 00 is 256, not 1; 00 ff is 255, not 65280.
        assert_eq!(
            OnboardInfo::parse(&G502_DESCRIPTION).unwrap().sector_size,
            256
        );
        assert_eq!(
            OnboardInfo::parse(&G903_DESCRIPTION).unwrap().sector_size,
            255
        );
    }

    #[test]
    fn eleven_bytes_are_enough() {
        let info = OnboardInfo::parse(&G502_DESCRIPTION[..11]).unwrap();
        assert_eq!(info.various_info, 0x01);
    }

    #[test]
    fn ten_bytes_are_an_error_not_a_panic() {
        let result = OnboardInfo::parse(&G502_DESCRIPTION[..10]);
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn no_bytes_are_an_error_not_a_panic() {
        assert!(OnboardInfo::parse(&[]).is_err());
    }

    // --- OnboardMode::from_wire ---

    #[test]
    fn mode_1_is_onboard_and_2_is_host() {
        assert_eq!(OnboardMode::from_wire(0x01), Some(OnboardMode::Onboard));
        assert_eq!(OnboardMode::from_wire(0x02), Some(OnboardMode::Host));
    }

    #[test]
    fn any_other_mode_is_none() {
        for value in [0x00, 0x03, 0xff] {
            assert_eq!(OnboardMode::from_wire(value), None, "{value:#04x}");
        }
    }

    // --- requests ---

    #[test]
    fn onboard_info_asks_function_0_with_no_params() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &G502_DESCRIPTION);
        let info = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .onboard_info(G502_ONBOARD_INDEX)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(
            seen[..3],
            [0x10, 0xff, 0x0c],
            "short, wired, OnboardProfiles"
        );
        assert_eq!(seen[3] >> 4, 0x00, "getProfilesDescription");
        assert_eq!(seen[4..7], [0x00, 0x00, 0x00], "no params");
        assert_eq!(info.profile_count, 5);
        assert_eq!(info.sector_size, 256);
    }

    #[test]
    fn onboard_info_uses_the_index_it_is_given() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &G903_DESCRIPTION);
        let info = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .onboard_info(G903_ONBOARD_INDEX)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(seen[2], 0x08);
        assert_eq!(info.button_count, 12);
    }

    #[test]
    fn a_refused_description_is_an_error() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = thread::spawn(move || {
            let request = recv(&mouse);
            mouse.send(&error_reply(&request, 0x05)).unwrap(); // not allowed
        });
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).onboard_info(G502_ONBOARD_INDEX);
        device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn onboard_mode_asks_function_2() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &ONBOARD_MODE_REPLY);
        let mode = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .onboard_mode(G502_ONBOARD_INDEX)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(seen[..3], [0x10, 0xff, 0x0c]);
        assert_eq!(seen[3] >> 4, 0x02, "getMode");
        assert_eq!(mode, OnboardMode::Onboard);
    }

    #[test]
    fn host_mode_comes_back_as_host() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[0x02]);
        let mode = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .onboard_mode(G502_ONBOARD_INDEX)
            .unwrap();
        device.join().unwrap();
        assert_eq!(mode, OnboardMode::Host);
    }

    #[test]
    fn a_mode_the_mouse_should_not_send_is_an_error() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[0x00]);
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).onboard_mode(G502_ONBOARD_INDEX);
        device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn current_profile_sector_asks_function_4() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &CURRENT_PROFILE_REPLY);
        let sector = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .current_profile_sector(G903_ONBOARD_INDEX)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(seen[..3], [0x10, 0xff, 0x08]);
        assert_eq!(seen[3] >> 4, 0x04, "getCurrentProfile");
        assert_eq!(sector, 0x0001);
    }

    #[test]
    fn current_profile_sector_is_big_endian() {
        // Not captured: a factory sector, to pin the byte order.
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[0x01, 0x01]);
        let sector = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .current_profile_sector(G502_ONBOARD_INDEX)
            .unwrap();
        device.join().unwrap();
        assert_eq!(sector, 0x0101);
    }

    // --- slice 2: memoryRead, sectors, CRC ---

    /// Captured from both mice: four sectors, each ending in its CRC.
    /// G502 sector 0x0000: profile 1 enabled, 2-5 not. CRC `d2 aa`.
    const G502_DIRECTORY: [u8; 256] = [
        0x00, 0x01, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x05, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xd2,
        0xaa,
    ];
    /// G502 sector 0x0001, format 2. CRC `1b 3a`.
    const G502_PROFILE_1: [u8; 256] = [
        0x01, 0x01, 0x00, 0xb0, 0x04, 0x40, 0x06, 0x60, 0x09, 0x80, 0x0c, 0xa0, 0x0f, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0x80, 0x01, 0x00, 0x01, 0x80, 0x01, 0x00, 0x02, 0x80, 0x01, 0x00, 0x04, 0x80,
        0x01, 0x00, 0x08, 0x80, 0x01, 0x00, 0x10, 0x90, 0x07, 0xff, 0x00, 0x80, 0x02, 0x08, 0x4e,
        0x80, 0x02, 0x08, 0x4b, 0x90, 0x06, 0xff, 0xff, 0x90, 0x02, 0xff, 0xff, 0x90, 0x01, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x12, 0xc0, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x1f, 0x40, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x12, 0xc0, 0x00, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x00, 0x00, 0x00, 0xff, 0xff, 0x1b,
        0x3a,
    ];
    /// G903 sector 0x0000, 255 bytes. CRC `40 37` at 253-254.
    const G903_DIRECTORY: [u8; 255] = [
        0x00, 0x01, 0x01, 0xff, 0x00, 0x02, 0x00, 0xff, 0x00, 0x03, 0x00, 0xff, 0x00, 0x04, 0x00,
        0xff, 0x00, 0x05, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x40, 0x37,
    ];
    /// G903 sector 0x0001, format 4, 255 bytes. CRC `45 69`.
    const G903_PROFILE_1: [u8; 255] = [
        0x01, 0x01, 0x00, 0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0x00, 0x19, 0xff, 0xff,
        0xff, 0xff, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x3c, 0x00,
        0xf0, 0x00, 0x80, 0x01, 0x00, 0x01, 0x80, 0x01, 0x00, 0x02, 0x80, 0x01, 0x00, 0x04, 0x80,
        0x01, 0x00, 0x08, 0x80, 0x01, 0x00, 0x10, 0x80, 0x01, 0x00, 0x08, 0x80, 0x01, 0x00, 0x10,
        0x90, 0x04, 0x00, 0x00, 0x90, 0x03, 0x00, 0x00, 0x90, 0x01, 0xff, 0xff, 0x90, 0x02, 0xff,
        0xff, 0x90, 0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x03, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x64, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x1f, 0x40, 0x64, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x32, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x32, 0x00, 0x00, 0xff, 0x45, 0x69,
    ];

    /// The G502's first `memoryRead` of sector 0, as it went out (swid 0xa).
    const G502_READ_DIRECTORY_AT_0: [u8; 20] = [
        0x11, 0xff, 0x0c, 0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    /// The G903's last read of sector 1: offset 0xef, not 0xf0.
    const G903_READ_PROFILE_1_AT_239: [u8; 20] = [
        0x11, 0xff, 0x08, 0x5a, 0x00, 0x01, 0x00, 0xef, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    /// Its reply: bytes 239-254, the CRC last.
    const G903_PROFILE_1_AT_239: [u8; 16] = [
        0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x32, 0x00, 0x00, 0xff, 0x45,
        0x69,
    ];

    /// Requests here arrive back to back over a socket; this only has to
    /// outlast that, not a real mouse.
    const SECTOR_QUIET: Duration = Duration::from_millis(200);

    /// Serves `memoryRead` from `contents` like the real thing: 16 bytes at
    /// the offset asked, error 2 if they'd run past the end. Answers until
    /// nothing comes for `SECTOR_QUIET`; returns every request seen.
    fn sector_responder(
        mouse: UnixDatagram,
        contents: &'static [u8],
    ) -> thread::JoinHandle<Vec<Vec<u8>>> {
        thread::spawn(move || {
            mouse.set_read_timeout(Some(SECTOR_QUIET)).unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 64];
            while let Ok(n) = mouse.recv(&mut buf) {
                let req = buf[..n].to_vec();
                let offset = usize::from(u16::from_be_bytes([req[6], req[7]]));
                let answer = match contents.get(offset..offset + 16) {
                    Some(chunk) => reply(&req, chunk),
                    None => error_reply(&req, 0x02),
                };
                mouse.send(&answer).unwrap();
                seen.push(req);
            }
            seen
        })
    }

    /// Each request's offset, from its params.
    fn offsets(seen: &[Vec<u8>]) -> Vec<u16> {
        seen.iter()
            .map(|r| u16::from_be_bytes([r[6], r[7]]))
            .collect()
    }

    // crc_ccitt

    #[test]
    fn the_crc_of_the_standard_check_string_is_29b1() {
        // The catalogue check value for CRC-16/CCITT-FALSE.
        assert_eq!(crc_ccitt(b"123456789"), 0x29b1);
    }

    #[test]
    fn the_crc_of_nothing_is_the_starting_value() {
        assert_eq!(crc_ccitt(&[]), 0xffff);
    }

    #[test]
    fn the_crc_matches_what_the_g502_stored() {
        assert_eq!(crc_ccitt(&G502_DIRECTORY[..254]), 0xd2aa);
        assert_eq!(crc_ccitt(&G502_PROFILE_1[..254]), 0x1b3a);
    }

    #[test]
    fn the_crc_matches_what_the_g903_stored() {
        assert_eq!(crc_ccitt(&G903_DIRECTORY[..253]), 0x4037);
        assert_eq!(crc_ccitt(&G903_PROFILE_1[..253]), 0x4569);
    }

    // verify_sector

    #[test]
    fn every_captured_sector_verifies() {
        for (name, sector) in [
            ("G502 directory", &G502_DIRECTORY[..]),
            ("G502 profile 1", &G502_PROFILE_1[..]),
            ("G903 directory", &G903_DIRECTORY[..]),
            ("G903 profile 1", &G903_PROFILE_1[..]),
        ] {
            assert!(verify_sector(sector).is_ok(), "{name}");
        }
    }

    #[test]
    fn one_flipped_data_byte_fails_the_check() {
        let mut sector = G502_PROFILE_1;
        sector[3] ^= 0x01; // the first DPI, 1200 -> 1201
        assert!(verify_sector(&sector).is_err());
    }

    #[test]
    fn a_flipped_crc_byte_fails_the_check() {
        let mut sector = G903_PROFILE_1;
        sector[254] ^= 0x80;
        assert!(verify_sector(&sector).is_err());
    }

    #[test]
    fn the_crc_is_read_big_endian() {
        // Swap the stored bytes: 1b 3a -> 3a 1b. Little-endian would still pass.
        let mut sector = G502_PROFILE_1;
        sector.swap(254, 255);
        assert!(verify_sector(&sector).is_err());
    }

    #[test]
    fn a_sector_too_short_for_a_crc_is_an_error_not_a_panic() {
        assert!(verify_sector(&[0x12]).is_err());
        assert!(verify_sector(&[]).is_err());
    }

    #[test]
    fn two_bytes_are_a_crc_over_nothing() {
        // ffff is the CRC of no data, so this is a valid (empty) sector.
        assert!(verify_sector(&[0xff, 0xff]).is_ok());
        assert!(verify_sector(&[0x00, 0x00]).is_err());
    }

    // read_memory

    #[test]
    fn read_memory_is_a_long_request_to_function_5() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G502_DIRECTORY);
        let chunk = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_memory(G502_ONBOARD_INDEX, 0x0000, 0x0000)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(seen.len(), 1);
        let req = &seen[0];
        assert_eq!(req.len(), 20, "long report");
        // All but the software ID nibble, which rotates.
        assert_eq!(req[..3], G502_READ_DIRECTORY_AT_0[..3]);
        assert_eq!(req[3] >> 4, 0x05, "memoryRead");
        assert_eq!(req[4..], G502_READ_DIRECTORY_AT_0[4..]);
        assert_eq!(chunk, G502_DIRECTORY[..16]);
    }

    #[test]
    fn read_memory_sends_sector_and_offset_big_endian() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G903_PROFILE_1);
        let chunk = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_memory(G903_ONBOARD_INDEX, 0x0001, 0x00ef)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(seen[0][..3], G903_READ_PROFILE_1_AT_239[..3]);
        assert_eq!(seen[0][4..], G903_READ_PROFILE_1_AT_239[4..]);
        assert_eq!(chunk, G903_PROFILE_1_AT_239);
    }

    #[test]
    fn a_read_past_the_end_is_the_mouses_error() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G903_PROFILE_1);
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).read_memory(
            G903_ONBOARD_INDEX,
            0x0001,
            0x00f0,
        );
        device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
    }

    // read_sector

    #[test]
    fn a_256_byte_sector_is_sixteen_reads_16_apart() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G502_PROFILE_1);
        let sector = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_sector(G502_ONBOARD_INDEX, 0x0001, 256)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(sector, G502_PROFILE_1);
        assert_eq!(
            offsets(&seen),
            [
                0x00, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0, 0xd0,
                0xe0, 0xf0
            ]
        );
        assert!(
            seen.iter().all(|r| r[4..6] == [0x00, 0x01]),
            "sector 1 throughout"
        );
    }

    #[test]
    fn a_255_byte_sector_ends_with_a_read_at_239() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G903_PROFILE_1);
        let sector = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_sector(G903_ONBOARD_INDEX, 0x0001, 255)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(sector.len(), 255, "no byte read twice");
        assert_eq!(sector, G903_PROFILE_1);
        assert_eq!(
            offsets(&seen),
            [
                0x00, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0, 0xd0,
                0xe0, 0xef
            ]
        );
    }

    #[test]
    fn the_directory_reads_the_same_way() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G903_DIRECTORY);
        let sector = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_sector(G903_ONBOARD_INDEX, DIRECTORY_SECTOR, 255)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(sector, G903_DIRECTORY);
        assert!(seen.iter().all(|r| r[4..6] == [0x00, 0x00]));
    }

    #[test]
    fn a_sector_with_a_bad_crc_is_an_error() {
        static CORRUPT: std::sync::LazyLock<[u8; 256]> = std::sync::LazyLock::new(|| {
            let mut sector = G502_PROFILE_1;
            sector[100] ^= 0xff;
            sector
        });
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &*CORRUPT);
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).read_sector(
            G502_ONBOARD_INDEX,
            0x0001,
            256,
        );
        device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn a_refused_chunk_stops_the_read() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = thread::spawn(move || {
            let first = recv(&mouse);
            mouse.send(&reply(&first, &G502_PROFILE_1[..16])).unwrap();
            let second = recv(&mouse);
            mouse.send(&error_reply(&second, 0x02)).unwrap();
            mouse.set_read_timeout(Some(SECTOR_QUIET)).unwrap();
            let mut buf = [0u8; 64];
            mouse.recv(&mut buf).is_ok()
        });
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).read_sector(
            G502_ONBOARD_INDEX,
            0x0001,
            256,
        );
        let asked_again = device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
        assert!(!asked_again, "nothing sent after the refusal");
    }

    #[test]
    fn a_size_under_16_is_an_error_before_anything_is_sent() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = sector_responder(mouse, &G502_PROFILE_1);
        let result =
            Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).read_sector(G502_ONBOARD_INDEX, 0x0001, 15);
        let seen = device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
        assert!(seen.is_empty(), "{seen:?}");
    }

    // --- slice 3: directory and profile header ---

    /// Sectors 1-5, in order: the five writable profiles both mice have.
    fn sectors(entries: &[DirectoryEntry]) -> Vec<u16> {
        entries.iter().map(|e| e.sector).collect()
    }

    // parse_directory

    #[test]
    fn the_g502_directory_lists_five_profiles_with_only_the_first_enabled() {
        let entries = parse_directory(&G502_DIRECTORY);
        assert_eq!(
            entries,
            [
                DirectoryEntry {
                    sector: 0x0001,
                    enabled: true
                },
                DirectoryEntry {
                    sector: 0x0002,
                    enabled: false
                },
                DirectoryEntry {
                    sector: 0x0003,
                    enabled: false
                },
                DirectoryEntry {
                    sector: 0x0004,
                    enabled: false
                },
                DirectoryEntry {
                    sector: 0x0005,
                    enabled: false
                },
            ]
        );
    }

    #[test]
    fn the_g903_directory_reads_the_same_despite_its_ff_fourth_bytes() {
        let entries = parse_directory(&G903_DIRECTORY);
        assert_eq!(sectors(&entries), [1, 2, 3, 4, 5]);
        assert_eq!(
            entries.iter().map(|e| e.enabled).collect::<Vec<_>>(),
            [true, false, false, false, false]
        );
    }

    #[test]
    fn the_list_ends_at_ffff_not_at_the_end_of_the_sector() {
        // 0xff padding follows the terminator; read on and every chunk of it
        // would be a sector 0xffff entry.
        assert_eq!(parse_directory(&G502_DIRECTORY).len(), 5);
    }

    #[test]
    fn directory_sectors_are_big_endian() {
        let mut sector = G502_DIRECTORY;
        sector[0..2].copy_from_slice(&[0x01, 0x02]);
        assert_eq!(parse_directory(&sector)[0].sector, 0x0102);
    }

    #[test]
    fn any_nonzero_enabled_byte_is_enabled() {
        let mut sector = G502_DIRECTORY;
        sector[6] = 0x02; // second entry
        assert!(parse_directory(&sector)[1].enabled);
    }

    #[test]
    fn a_directory_with_no_terminator_stops_before_the_crc() {
        // 254 bytes of entries, then a CRC: 63 whole entries, and the CRC
        // bytes are never read as the start of a 64th.
        let mut sector = [0u8; 256];
        for chunk in sector[..252].as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&[0x00, 0x01, 0x01, 0x00]);
        }
        sector[252..254].copy_from_slice(&[0x00, 0x02]);
        sector[254..].copy_from_slice(&[0xab, 0xcd]);
        let entries = parse_directory(&sector);
        assert_eq!(entries.len(), 63);
        assert!(entries.iter().all(|e| e.sector == 0x0001));
    }

    #[test]
    fn an_empty_directory_is_no_entries() {
        assert_eq!(parse_directory(&[]), []);
        assert_eq!(parse_directory(&[0xff, 0xff, 0x00, 0x00, 0x12, 0x34]), []);
    }

    // ProfileHeader::parse

    #[test]
    fn the_g502_profile_header_parses() {
        assert_eq!(
            ProfileHeader::parse(&G502_PROFILE_1).unwrap(),
            ProfileHeader {
                report_rate: 1000,
                default_dpi: 1,
                switched_dpi: 0,
                dpis: [1200, 1600, 2400, 3200, 4000],
                angle_snapping: None,
            }
        );
    }

    #[test]
    fn the_g903_profile_header_parses() {
        assert_eq!(
            ProfileHeader::parse(&G903_PROFILE_1).unwrap(),
            ProfileHeader {
                report_rate: 1000,
                default_dpi: 1,
                switched_dpi: 0,
                dpis: [400, 800, 1600, 3200, 6400],
                angle_snapping: Some(false),
            }
        );
    }

    #[test]
    fn dpi_slots_are_little_endian() {
        // b0 04 is 1200. Big-endian would read 45060.
        assert_eq!(G502_PROFILE_1[3..5], [0xb0, 0x04]);
        assert_eq!(ProfileHeader::parse(&G502_PROFILE_1).unwrap().dpis[0], 1200);
    }

    #[test]
    fn the_report_rate_is_stored_as_an_interval() {
        let mut sector = G502_PROFILE_1;
        sector[0] = 0x02; // 2 ms
        assert_eq!(ProfileHeader::parse(&sector).unwrap().report_rate, 500);
        sector[0] = 0x08; // 8 ms
        assert_eq!(ProfileHeader::parse(&sector).unwrap().report_rate, 125);
    }

    #[test]
    fn a_zero_interval_is_an_error() {
        let mut sector = G502_PROFILE_1;
        sector[0] = 0x00;
        assert!(ProfileHeader::parse(&sector).is_err());
    }

    #[test]
    fn angle_snapping_01_is_on() {
        let mut sector = G903_PROFILE_1;
        sector[17] = 0x01;
        assert_eq!(
            ProfileHeader::parse(&sector).unwrap().angle_snapping,
            Some(true)
        );
    }

    #[test]
    fn eighteen_bytes_are_enough() {
        let header = ProfileHeader::parse(&G903_PROFILE_1[..18]).unwrap();
        assert_eq!(header.angle_snapping, Some(false));
    }

    #[test]
    fn seventeen_bytes_are_an_error_not_a_panic() {
        assert!(ProfileHeader::parse(&G903_PROFILE_1[..17]).is_err());
        assert!(ProfileHeader::parse(&[]).is_err());
    }

    // --- onboard profiles: bindings, LEDs, assembly ---

    // Keycodes from <linux/input.h>.
    const KEY_A: u32 = 30;
    const KEY_C: u32 = 46;
    const KEY_V: u32 = 47;
    const KEY_LEFTCTRL: u32 = 29;
    const KEY_LEFTALT: u32 = 56;
    const KEY_LEFTMETA: u32 = 125;
    const KEY_PAGEUP: u32 = 104;
    const KEY_PAGEDOWN: u32 = 109;
    const KEY_VOLUMEUP: u32 = 115;
    const KEY_PLAYPAUSE: u32 = 164;

    /// The 4-byte binding in slot `n` of a profile sector.
    fn binding(sector: &[u8], n: usize) -> [u8; 4] {
        sector[32 + 4 * n..36 + 4 * n].try_into().unwrap()
    }

    fn tap_with(modifiers: &[u32], key: u32) -> ButtonAction {
        let mut events: Vec<_> = modifiers.iter().map(|&k| MacroEvent::press(k)).collect();
        events.push(MacroEvent::press(key));
        events.push(MacroEvent::release(key));
        events.extend(modifiers.iter().rev().map(|&k| MacroEvent::release(k)));
        ButtonAction::Macro(events)
    }

    // decode_binding, captured

    #[test]
    fn the_g502s_eleven_bindings_decode() {
        let actions: Vec<_> = (0..11)
            .map(|n| decode_binding(binding(&G502_PROFILE_1, n)))
            .collect();
        assert_eq!(
            actions,
            [
                ButtonAction::Button(1),
                ButtonAction::Button(2),
                ButtonAction::Button(3),
                ButtonAction::Button(4),
                ButtonAction::Button(5),
                ButtonAction::Special(SpecialAction::ResolutionAlternate), // 90 07
                tap_with(&[KEY_LEFTMETA], KEY_PAGEDOWN),                   // 80 02 08 4e
                tap_with(&[KEY_LEFTMETA], KEY_PAGEUP),                     // 80 02 08 4b
                ButtonAction::Special(SpecialAction::ResolutionDefault),   // 90 06
                ButtonAction::Special(SpecialAction::WheelRight),          // 90 02
                ButtonAction::Special(SpecialAction::WheelLeft),           // 90 01
            ]
        );
    }

    #[test]
    fn the_g903s_twelve_bindings_decode() {
        let actions: Vec<_> = (0..12)
            .map(|n| decode_binding(binding(&G903_PROFILE_1, n)))
            .collect();
        assert_eq!(
            actions,
            [
                ButtonAction::Button(1),
                ButtonAction::Button(2),
                ButtonAction::Button(3),
                ButtonAction::Button(4),
                ButtonAction::Button(5),
                // Back and forward again, for the other side.
                ButtonAction::Button(4),
                ButtonAction::Button(5),
                ButtonAction::Special(SpecialAction::ResolutionDown), // 90 04
                ButtonAction::Special(SpecialAction::ResolutionUp),   // 90 03
                ButtonAction::Special(SpecialAction::WheelLeft),
                ButtonAction::Special(SpecialAction::WheelRight),
                ButtonAction::Special(SpecialAction::ProfileCycleUp), // 90 0a
            ]
        );
    }

    #[test]
    fn unused_slots_are_none() {
        assert_eq!(
            decode_binding(binding(&G502_PROFILE_1, 11)),
            ButtonAction::None
        );
        assert_eq!(decode_binding([0xff, 0xff, 0xff, 0xff]), ButtonAction::None);
    }

    // decode_binding, by kind

    #[test]
    fn a_mouse_mask_is_its_lowest_set_bit_plus_one() {
        assert_eq!(
            decode_binding([0x80, 0x01, 0x00, 0x01]),
            ButtonAction::Button(1)
        );
        assert_eq!(
            decode_binding([0x80, 0x01, 0x00, 0x10]),
            ButtonAction::Button(5)
        );
        assert_eq!(
            decode_binding([0x80, 0x01, 0x80, 0x00]),
            ButtonAction::Button(16)
        );
    }

    #[test]
    fn the_mouse_mask_is_big_endian() {
        // 01 00 is button 9; little-endian would make it button 1.
        assert_eq!(
            decode_binding([0x80, 0x01, 0x01, 0x00]),
            ButtonAction::Button(9)
        );
    }

    #[test]
    fn several_mouse_buttons_at_once_are_unknown() {
        assert_eq!(
            decode_binding([0x80, 0x01, 0x00, 0x03]),
            ButtonAction::Unknown
        );
    }

    #[test]
    fn an_empty_mouse_mask_and_hid_none_are_none() {
        assert_eq!(decode_binding([0x80, 0x01, 0x00, 0x00]), ButtonAction::None);
        assert_eq!(decode_binding([0x80, 0x00, 0x00, 0x00]), ButtonAction::None);
    }

    #[test]
    fn a_key_with_no_modifier_is_a_key() {
        assert_eq!(
            decode_binding([0x80, 0x02, 0x00, 0x04]),
            ButtonAction::Key(KEY_A)
        );
    }

    #[test]
    fn modifiers_go_down_in_bit_order_and_up_in_reverse() {
        // 05: bit 0 left Ctrl, bit 2 left Alt.
        assert_eq!(
            decode_binding([0x80, 0x02, 0x05, 0x04]),
            tap_with(&[KEY_LEFTCTRL, KEY_LEFTALT], KEY_A)
        );
    }

    #[test]
    fn copy_and_paste_decode_as_the_g502s_factory_profile_stores_them() {
        assert_eq!(
            decode_binding([0x80, 0x02, 0x01, 0x06]),
            tap_with(&[KEY_LEFTCTRL], KEY_C)
        );
        assert_eq!(
            decode_binding([0x80, 0x02, 0x01, 0x19]),
            tap_with(&[KEY_LEFTCTRL], KEY_V)
        );
    }

    #[test]
    fn a_keyboard_usage_with_no_keycode_is_unknown() {
        assert_eq!(
            decode_binding([0x80, 0x02, 0x00, 0x00]),
            ButtonAction::Unknown
        );
        assert_eq!(
            decode_binding([0x80, 0x02, 0x08, 0x00]),
            ButtonAction::Unknown
        );
    }

    #[test]
    fn a_consumer_usage_is_big_endian_and_a_key() {
        assert_eq!(
            decode_binding([0x80, 0x03, 0x00, 0xe9]),
            ButtonAction::Key(KEY_VOLUMEUP)
        );
        assert_eq!(
            decode_binding([0x80, 0x03, 0xe9, 0x00]),
            ButtonAction::Unknown
        );
    }

    #[test]
    fn macros_and_unknown_kinds_are_unknown() {
        assert_eq!(
            decode_binding([0x00, 0x03, 0x00, 0x10]),
            ButtonAction::Unknown
        );
        assert_eq!(
            decode_binding([0x90, 0x7f, 0xff, 0xff]),
            ButtonAction::Unknown
        );
        assert_eq!(
            decode_binding([0x42, 0x00, 0x00, 0x00]),
            ButtonAction::Unknown
        );
        assert_eq!(
            decode_binding([0x80, 0x7f, 0x00, 0x00]),
            ButtonAction::Unknown
        );
    }

    #[test]
    fn the_special_table() {
        use SpecialAction::*;
        let table = [
            (0x01, WheelLeft),
            (0x02, WheelRight),
            (0x03, ResolutionUp),
            (0x04, ResolutionDown),
            (0x05, ResolutionCycleUp),
            (0x06, ResolutionDefault),
            (0x07, ResolutionAlternate),
            (0x08, ProfileUp),
            (0x09, ProfileDown),
            (0x0a, ProfileCycleUp),
            (0x0b, SecondMode),
            (0x0c, BatteryLevel),
        ];
        for (code, action) in table {
            assert_eq!(special_for_code(code), Some(action), "{code:#04x}");
        }
        assert_eq!(special_for_code(0x00), None);
        assert_eq!(special_for_code(0x0d), None);
    }

    // decode_led

    fn led_at(sector: &[u8], offset: usize) -> [u8; 11] {
        sector[offset..offset + 11].try_into().unwrap()
    }

    #[test]
    fn the_g502s_cycle_effects_decode() {
        let logo = decode_led(0, &led_at(&G502_PROFILE_1, 208));
        assert_eq!(logo.mode, LedMode::Cycle);
        assert_eq!(logo.effect_duration, 4800); // 12 c0
        assert_eq!(logo.brightness, 255, "intensity 0 reads as full");
        let dpi = decode_led(1, &led_at(&G502_PROFILE_1, 219));
        assert_eq!(dpi.effect_duration, 8000); // 1f 40
        assert_eq!(dpi.index, 1);
    }

    #[test]
    fn the_g903s_intensity_is_a_percentage() {
        let full = decode_led(0, &led_at(&G903_PROFILE_1, 208)); // 0x64 = 100
        assert_eq!(full.mode, LedMode::Cycle);
        assert_eq!(full.brightness, 255);
        let half = decode_led(0, &led_at(&G903_PROFILE_1, 230)); // 0x32 = 50
        assert_eq!(half.brightness, 127);
    }

    #[test]
    fn a_steady_led_takes_its_colour() {
        let led = decode_led(0, &[0x01, 0xff, 0xdc, 0x00, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(led.mode, LedMode::On);
        assert_eq!(led.color, Color::new(255, 220, 0));
        assert_eq!(led.brightness, 255);
    }

    #[test]
    fn a_breathing_led_takes_colour_period_and_intensity() {
        let led = decode_led(
            0,
            &[0x0a, 0x00, 0xdc, 0xff, 0x1f, 0x40, 0x00, 0x32, 0, 0, 0],
        );
        assert_eq!(led.mode, LedMode::Breathing);
        assert_eq!(led.color, Color::new(0, 220, 255));
        assert_eq!(led.effect_duration, 8000);
        assert_eq!(led.brightness, 127);
    }

    #[test]
    fn an_off_led_and_an_undecoded_effect_are_off() {
        assert_eq!(decode_led(0, &[0x00; 11]).mode, LedMode::Off);
        // 04 is colour wave: no LedMode for it.
        assert_eq!(
            decode_led(0, &[0x04, 0, 0, 0, 0, 0, 0x1f, 0x40, 0x64, 0, 0]).mode,
            LedMode::Off
        );
    }

    #[test]
    fn a_period_past_ten_seconds_is_clamped() {
        let led = decode_led(0, &[0x03, 0, 0, 0, 0, 0, 0xff, 0xff, 0x64, 0, 0]);
        assert_eq!(led.effect_duration, 10_000);
    }

    #[test]
    fn every_led_offers_off_on_cycle_and_breathing() {
        assert_eq!(decode_led(0, &[0x00; 11]).modes, [0, 1, 2, 3]);
    }

    // profile_from_sector

    fn g502_layout() -> ProfileLayout {
        ProfileLayout {
            button_count: 11,
            dpis: vec![100, 200, 1200, 1600, 2400, 3200, 4000],
            report_rates: vec![125, 250, 500, 1000],
            has_leds: true,
        }
    }

    #[test]
    fn the_g502_sector_becomes_a_profile() {
        let profile = profile_from_sector(0, &G502_PROFILE_1, &g502_layout()).unwrap();
        assert_eq!(profile.index, 0);
        assert!(!profile.is_active, "the caller marks what's running");
        assert_eq!(profile.report_rate, 1000);
        assert_eq!(profile.report_rates, [125, 250, 500, 1000]);
        assert_eq!(profile.angle_snapping, -1);
        let dpis: Vec<_> = profile.resolutions.iter().map(|r| r.dpi).collect();
        assert_eq!(dpis, [1200, 1600, 2400, 3200, 4000].map(Dpi::Single),);
        let defaults: Vec<_> = profile.resolutions.iter().map(|r| r.is_default).collect();
        assert_eq!(defaults, [false, true, false, false, false]);
        let active: Vec<_> = profile.resolutions.iter().map(|r| r.is_active).collect();
        assert_eq!(active, defaults, "active on the stored default");
        assert!(
            profile
                .resolutions
                .iter()
                .all(|r| r.dpis == g502_layout().dpis)
        );
        assert_eq!(profile.buttons.len(), 11);
        assert_eq!(
            profile.buttons[5].action,
            ButtonAction::Special(SpecialAction::ResolutionAlternate)
        );
        assert!(
            profile
                .buttons
                .iter()
                .all(|b| b.action_types == [0, 1, 3, 2, 4])
        );
        assert_eq!(profile.leds.len(), 2);
        assert_eq!(profile.leds[0].mode, LedMode::Cycle);
    }

    #[test]
    fn the_g903_sector_becomes_a_profile() {
        let layout = ProfileLayout {
            button_count: 12,
            ..g502_layout()
        };
        let profile = profile_from_sector(2, &G903_PROFILE_1, &layout).unwrap();
        assert_eq!(profile.index, 2);
        assert_eq!(profile.angle_snapping, 0);
        assert_eq!(profile.resolutions[4].dpi, Dpi::Single(6400));
        assert_eq!(profile.buttons.len(), 12);
        assert_eq!(
            profile.buttons[11].action,
            ButtonAction::Special(SpecialAction::ProfileCycleUp)
        );
    }

    #[test]
    fn a_zero_dpi_slot_is_a_disabled_resolution() {
        let mut sector = G502_PROFILE_1;
        sector[11..13].copy_from_slice(&[0x00, 0x00]); // slot 4
        let profile = profile_from_sector(0, &sector, &g502_layout()).unwrap();
        let disabled: Vec<_> = profile.resolutions.iter().map(|r| r.is_disabled).collect();
        assert_eq!(disabled, [false, false, false, false, true]);
        assert!(profile.resolutions.iter().all(|r| r.caps.disable));
    }

    #[test]
    fn no_led_feature_means_no_leds() {
        let layout = ProfileLayout {
            has_leds: false,
            ..g502_layout()
        };
        assert!(
            profile_from_sector(0, &G502_PROFILE_1, &layout)
                .unwrap()
                .leds
                .is_empty()
        );
    }

    #[test]
    fn a_button_count_past_sixteen_reads_sixteen() {
        let layout = ProfileLayout {
            button_count: 40,
            ..g502_layout()
        };
        assert_eq!(
            profile_from_sector(0, &G502_PROFILE_1, &layout)
                .unwrap()
                .buttons
                .len(),
            16
        );
    }

    #[test]
    fn a_sector_too_short_for_its_buttons_is_an_error() {
        // 40 bytes holds two bindings; the G502 has eleven.
        assert!(profile_from_sector(0, &G502_PROFILE_1[..40], &g502_layout()).is_err());
    }

    #[test]
    fn a_sector_too_short_for_its_leds_is_an_error() {
        assert!(profile_from_sector(0, &G502_PROFILE_1[..200], &g502_layout()).is_err());
    }

    // read_onboard_profiles, against a fake G502

    /// What the G502's never-written sectors look like: CRC 0000 that
    /// doesn't match.
    const BLANK: [u8; 256] = [0; 256];

    /// A factory copy: profile 1's bytes with `ff ff` where the CRC would be.
    fn rom_from(sector: &[u8]) -> &'static [u8] {
        let mut rom = sector.to_vec();
        let n = rom.len();
        rom[n - 2..].copy_from_slice(&[0xff, 0xff]);
        Box::leak(rom.into_boxed_slice())
    }

    /// Answers 0x8100 like a mouse running `running` on DPI slot `dpi`, with
    /// `sectors` in flash. Returns each sector number `memoryRead` asked for.
    fn onboard_responder(
        mouse: UnixDatagram,
        description: &'static [u8],
        running: u16,
        dpi: u8,
        sectors: Vec<(u16, &'static [u8])>,
    ) -> thread::JoinHandle<Vec<u16>> {
        thread::spawn(move || {
            mouse.set_read_timeout(Some(SECTOR_QUIET)).unwrap();
            let mut read = Vec::new();
            let mut buf = [0u8; 64];
            while let Ok(n) = mouse.recv(&mut buf) {
                let req = buf[..n].to_vec();
                let answer = match req[3] >> 4 {
                    0x00 => reply(&req, description),
                    0x04 => reply(&req, &running.to_be_bytes()),
                    0x0b => reply(&req, &[dpi]),
                    0x05 => {
                        let sector = u16::from_be_bytes([req[4], req[5]]);
                        let offset = usize::from(u16::from_be_bytes([req[6], req[7]]));
                        if offset == 0 {
                            read.push(sector);
                        }
                        let chunk = sectors
                            .iter()
                            .find(|(s, _)| *s == sector)
                            .and_then(|(_, bytes)| bytes.get(offset..offset + 16));
                        match chunk {
                            Some(chunk) => reply(&req, chunk),
                            None => error_reply(&req, 0x02),
                        }
                    }
                    _ => error_reply(&req, 0x07),
                };
                mouse.send(&answer).unwrap();
            }
            read
        })
    }

    fn g502_state() -> HostState {
        HostState {
            dpis: g502_layout().dpis,
            report_rates: g502_layout().report_rates,
            ..HostState::default()
        }
    }

    /// The G502 as captured: directory, profile 1, sectors 2-5 never written,
    /// and the five factory copies.
    fn g502_flash() -> Vec<(u16, &'static [u8])> {
        let rom = rom_from(&G502_PROFILE_1);
        let mut flash: Vec<(u16, &'static [u8])> =
            vec![(0x0000, &G502_DIRECTORY), (0x0001, &G502_PROFILE_1)];
        flash.extend((2..=5).map(|s| (s, &BLANK[..])));
        flash.extend((0x0101..=0x0105).map(|s| (s, rom)));
        flash
    }

    #[test]
    fn every_listed_profile_is_read_and_the_running_one_is_active() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 1, g502_flash());
        let profiles = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard_profiles(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        device.join().unwrap();

        assert_eq!(profiles.len(), 5);
        assert_eq!(
            profiles.iter().map(|p| p.index).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        assert_eq!(
            profiles.iter().map(|p| p.is_active).collect::<Vec<_>>(),
            [true, false, false, false, false]
        );
        assert_eq!(
            profiles.iter().map(|p| p.disabled).collect::<Vec<_>>(),
            [false, true, true, true, true]
        );
        assert_eq!(profiles[0].buttons.len(), 11);
    }

    #[test]
    fn a_sector_that_fails_its_crc_falls_back_to_its_own_factory_copy() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 1, g502_flash());
        let profiles = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard_profiles(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        let read = device.join().unwrap();

        // Profile n's copy is 0x0100 + n.
        for (written, copy) in [(2, 0x0102), (3, 0x0103), (4, 0x0104), (5, 0x0105)] {
            let at = read
                .iter()
                .position(|&s| s == written)
                .expect("tried the sector");
            assert_eq!(read[at + 1], copy, "then its copy");
        }
        assert!(!read.contains(&0x0101), "profile 1 read fine");
        assert_eq!(
            profiles[3].resolutions[1].dpi,
            Dpi::Single(1600),
            "from the copy"
        );
    }

    #[test]
    fn with_one_factory_copy_every_fallback_reads_it() {
        // The G903 has one copy; profiles 2-5 can't each have their own.
        static BLANK_255: [u8; 255] = [0; 255];
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut flash: Vec<(u16, &'static [u8])> =
            vec![(0x0000, &G903_DIRECTORY), (0x0001, &G903_PROFILE_1)];
        flash.extend((2..=5).map(|s| (s, &BLANK_255[..])));
        flash.push((0x0101, rom_from(&G903_PROFILE_1)));
        let device = onboard_responder(mouse, &G903_DESCRIPTION, 0x0001, 2, flash);
        let profiles = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard_profiles(G903_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        let read = device.join().unwrap();

        assert_eq!(read.iter().filter(|&&s| s == 0x0101).count(), 4);
        assert!(read.iter().all(|&s| s < 0x0102), "{read:x?}");
        assert_eq!(profiles.len(), 5);
        assert!(profiles[1..].iter().all(|p| p.buttons.len() == 12));
    }

    #[test]
    fn the_running_profile_is_on_the_current_dpi_slot_not_its_default() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 3, g502_flash());
        let profiles = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard_profiles(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        device.join().unwrap();

        let active: Vec<_> = profiles[0]
            .resolutions
            .iter()
            .map(|r| r.is_active)
            .collect();
        assert_eq!(active, [false, false, false, true, false]);
        assert!(
            profiles[0].resolutions[1].is_default,
            "default stays stored"
        );
        let other: Vec<_> = profiles[1]
            .resolutions
            .iter()
            .map(|r| r.is_active)
            .collect();
        assert_eq!(
            other,
            [false, true, false, false, false],
            "others on their default"
        );
    }

    #[test]
    fn a_running_sector_not_in_the_directory_leaves_none_active() {
        // A factory profile running: nothing in the directory is.
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0101, 1, g502_flash());
        let profiles = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard_profiles(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        device.join().unwrap();
        assert!(profiles.iter().all(|p| !p.is_active));
    }

    #[test]
    fn a_disabled_profile_with_no_readable_copy_is_empty_not_an_error() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut flash = g502_flash();
        flash.retain(|(s, _)| *s < 0x0100);
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 1, flash);
        let profiles = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard_profiles(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        device.join().unwrap();

        assert_eq!(profiles.len(), 5);
        assert!(
            profiles[1..]
                .iter()
                .all(|p| p.disabled && p.resolutions.is_empty())
        );
        assert_eq!(profiles[0].resolutions.len(), 5);
    }

    #[test]
    fn an_enabled_profile_with_no_readable_copy_is_an_error() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let flash: Vec<(u16, &'static [u8])> =
            vec![(0x0000, &G502_DIRECTORY), (0x0001, &BLANK[..])];
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 1, flash);
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).read_onboard_profiles(
            G502_ONBOARD_INDEX,
            &g502_state(),
            true,
        );
        device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
    }

    // read_onboard: the same read, keeping what commit patches

    #[test]
    fn read_onboard_keeps_the_bytes_each_profile_came_from() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 3, g502_flash());
        let (profiles, stored) = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        device.join().unwrap();

        assert_eq!(profiles.len(), 5);
        assert_eq!(stored.feature, G502_ONBOARD_INDEX);
        assert_eq!(stored.running, 0x0001);
        assert_eq!(stored.dpi_index, 3);
        let sectors: Vec<u16> = stored.profiles.iter().map(|p| p.sector).collect();
        assert_eq!(sectors, [1, 2, 3, 4, 5]);
        let enabled: Vec<bool> = stored.profiles.iter().map(|p| p.enabled).collect();
        assert_eq!(enabled, [true, false, false, false, false]);
        assert_eq!(stored.profiles[0].bytes, G502_PROFILE_1);
        assert_eq!(
            stored.profiles[1].bytes,
            rom_from(&G502_PROFILE_1),
            "the copy the profile was built from, not the blank sector"
        );
    }

    #[test]
    fn read_onboard_gives_the_profiles_read_onboard_profiles_does() {
        let read = |onboard: bool| {
            let _serial = serial();
            let (mut node, mouse) = fake_node();
            let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 3, g502_flash());
            let mut mouse = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED);
            let profiles = if onboard {
                mouse
                    .read_onboard(G502_ONBOARD_INDEX, &g502_state(), true)
                    .unwrap()
                    .0
            } else {
                mouse
                    .read_onboard_profiles(G502_ONBOARD_INDEX, &g502_state(), true)
                    .unwrap()
            };
            device.join().unwrap();
            // Profile has no PartialEq.
            format!("{profiles:?}")
        };
        assert_eq!(read(true), read(false));
    }

    #[test]
    fn a_disabled_profile_left_empty_keeps_no_bytes() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut flash = g502_flash();
        flash.retain(|(s, _)| *s < 0x0100);
        let device = onboard_responder(mouse, &G502_DESCRIPTION, 0x0001, 1, flash);
        let (_, stored) = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .read_onboard(G502_ONBOARD_INDEX, &g502_state(), true)
            .unwrap();
        device.join().unwrap();
        assert_eq!(stored.profiles.len(), 5, "still one per entry");
        assert!(stored.profiles[1..].iter().all(|p| p.bytes.is_empty()));
        assert_eq!(stored.profiles[0].bytes, G502_PROFILE_1);
    }

    #[test]
    fn current_dpi_index_asks_function_11() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[0x02]);
        let index = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .current_dpi_index(G903_ONBOARD_INDEX)
            .unwrap();
        let seen = device.join().unwrap();
        // Captured from the G903: 10 ff 08 ba ..., swid aside.
        assert_eq!(seen[..3], [0x10, 0xff, 0x08]);
        assert_eq!(seen[3] >> 4, 0x0b);
        assert_eq!(index, 2);
    }

    // --- 0x1b04 ReprogControlsV4, from the MX Master 3S on Bolt slot 1 ---

    const MX_REPROG_INDEX: u8 = 0x09;

    /// `getCidInfo` for indexes 0-7, first nine params of each reply.
    const MX_CID_INFO: [[u8; 9]; 8] = [
        [0x00, 0x50, 0x00, 0x38, 0x01, 0x00, 0x01, 0x01, 0x04],
        [0x00, 0x51, 0x00, 0x39, 0x01, 0x00, 0x01, 0x01, 0x04],
        [0x00, 0x52, 0x00, 0x3a, 0x31, 0x00, 0x02, 0x03, 0x05],
        [0x00, 0x53, 0x00, 0x3c, 0x31, 0x00, 0x02, 0x03, 0x05],
        [0x00, 0x56, 0x00, 0x3e, 0x31, 0x00, 0x02, 0x03, 0x05],
        [0x00, 0xc3, 0x00, 0xa9, 0x31, 0x00, 0x02, 0x03, 0x05],
        [0x00, 0xc4, 0x00, 0x9d, 0x31, 0x00, 0x02, 0x03, 0x05],
        // Virtual: flags 0xa0.
        [0x00, 0xd7, 0x00, 0xb4, 0xa0, 0x00, 0x03, 0x00, 0x03],
    ];

    /// What the MX's seven physical controls do, unmapped and undiverted.
    fn mx_actions() -> Vec<ButtonAction> {
        vec![
            ButtonAction::Button(1),
            ButtonAction::Button(2),
            ButtonAction::Button(3),
            ButtonAction::Button(4),
            ButtonAction::Button(5),
            ButtonAction::Unknown, // the gesture button
            ButtonAction::Special(SpecialAction::RatchetModeSwitch),
        ]
    }

    /// Answers 0x1b04 like the MX, with `reporting` as each control's
    /// reporting reply after the CID. Returns every request.
    fn reprog_responder(
        mouse: UnixDatagram,
        reporting: fn(u16) -> [u8; 3],
    ) -> thread::JoinHandle<Vec<Vec<u8>>> {
        thread::spawn(move || {
            mouse.set_read_timeout(Some(SECTOR_QUIET)).unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 64];
            while let Ok(n) = mouse.recv(&mut buf) {
                let req = buf[..n].to_vec();
                let answer = match req[3] >> 4 {
                    0x00 => reply(&req, &[0x08]),
                    0x01 => reply(&req, &MX_CID_INFO[usize::from(req[4])]),
                    0x02 => {
                        let cid = u16::from_be_bytes([req[4], req[5]]);
                        let mut params = vec![req[4], req[5]];
                        params.extend_from_slice(&reporting(cid));
                        reply(&req, &params)
                    }
                    _ => error_reply(&req, 0x07),
                };
                mouse.send(&answer).unwrap();
                seen.push(req);
            }
            seen
        })
    }

    #[test]
    fn cid_info_parses_cid_task_and_flags_big_endian() {
        assert_eq!(
            CidInfo::parse(&MX_CID_INFO[6]).unwrap(),
            CidInfo {
                cid: 0x00c4,
                task: 0x009d,
                flags: 0x31
            }
        );
        assert!(CidInfo::parse(&MX_CID_INFO[7]).unwrap().is_virtual());
        assert!(!CidInfo::parse(&MX_CID_INFO[0]).unwrap().is_virtual());
        assert!(CidInfo::parse(&MX_CID_INFO[0][..4]).is_err());
    }

    #[test]
    fn cid_reporting_with_remap_zero_is_not_remapped() {
        // Captured for every MX control: 00 00 00 after the CID.
        let r = CidReporting::parse(&[0x00, 0x53, 0x00, 0x00, 0x00]).unwrap();
        assert_eq!(r.cid, 0x0053);
        assert_eq!(r.remapped_to, None);
    }

    #[test]
    fn cid_reporting_remapped_to_itself_is_not_remapped() {
        let r = CidReporting::parse(&[0x00, 0x53, 0x00, 0x00, 0x53]).unwrap();
        assert_eq!(r.remapped_to, None);
    }

    #[test]
    fn cid_reporting_remap_is_big_endian() {
        let r = CidReporting::parse(&[0x00, 0x53, 0x00, 0x00, 0x56]).unwrap();
        assert_eq!(r.remapped_to, Some(0x0056));
        assert!(CidReporting::parse(&[0x00, 0x53, 0x00]).is_err());
    }

    #[test]
    fn a_control_does_what_its_cid_names() {
        let r = CidReporting::parse(&[0x00, 0x56, 0x00, 0x00, 0x00]).unwrap();
        assert_eq!(control_action(&r), ButtonAction::Button(5));
    }

    #[test]
    fn a_remapped_control_does_what_its_target_does() {
        // Back remapped to forward.
        let r = CidReporting::parse(&[0x00, 0x53, 0x00, 0x00, 0x56]).unwrap();
        assert_eq!(control_action(&r), ButtonAction::Button(5));
    }

    #[test]
    fn a_diverted_control_is_unknown() {
        let r = CidReporting::parse(&[0x00, 0x53, 0x01, 0x00, 0x00]).unwrap();
        assert_eq!(control_action(&r), ButtonAction::Unknown);
    }

    #[test]
    fn read_controls_gives_the_mxs_seven_buttons_and_skips_the_virtual_one() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = reprog_responder(mouse, |_| [0x00, 0x00, 0x00]);
        let actions = Hidpp20::new(&mut node, SLOT)
            .read_controls(MX_REPROG_INDEX)
            .unwrap();
        let seen = device.join().unwrap();

        assert_eq!(actions, mx_actions());
        let asked: Vec<_> = seen
            .iter()
            .filter(|r| r[3] >> 4 == 0x02)
            .map(|r| u16::from_be_bytes([r[4], r[5]]))
            .collect();
        assert_eq!(
            asked,
            [0x50, 0x51, 0x52, 0x53, 0x56, 0xc3, 0xc4],
            "no reporting asked for 0x00d7"
        );
        assert!(seen.iter().all(|r| r[1] == SLOT && r[2] == MX_REPROG_INDEX));
    }

    #[test]
    fn read_controls_reports_a_remap() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        // Swap back and forward.
        let device = reprog_responder(mouse, |cid| match cid {
            0x53 => [0x00, 0x00, 0x56],
            0x56 => [0x00, 0x00, 0x53],
            _ => [0x00, 0x00, 0x00],
        });
        let actions = Hidpp20::new(&mut node, SLOT)
            .read_controls(MX_REPROG_INDEX)
            .unwrap();
        device.join().unwrap();
        assert_eq!(actions[3], ButtonAction::Button(5));
        assert_eq!(actions[4], ButtonAction::Button(4));
    }

    #[test]
    fn the_synthetic_profile_has_a_button_per_control() {
        let state = HostState {
            buttons: mx_actions(),
            ..HostState::default()
        };
        let profile = state.to_profile();
        let actions: Vec<_> = profile.buttons.iter().map(|b| b.action.clone()).collect();
        assert_eq!(actions, mx_actions());
        assert_eq!(profile.buttons[0].action_types, [1], "Button only");
        assert_eq!(profile.buttons[6].action_types, [2], "Special only");
        assert_eq!(profile.buttons[5].action_types, [1000], "Unknown only");
    }

    // --- commit refuses what it can't write, before writing anything ---

    fn backend(onboard: Option<OnboardState>, buttons: Vec<ButtonAction>) -> Hidpp20Backend {
        Hidpp20Backend {
            device_index: SLOT,
            features: Features::default(),
            state: HostState {
                buttons,
                ..HostState::default()
            },
            onboard,
            long_only: false,
        }
    }

    fn device_with(profile: Profile) -> Device {
        let mut device = Device::new(
            crate::ModelId::new(BusType::Usb, 0x046d, 0xb034),
            "MX",
            "hidpp20",
        );
        device.profiles.push(profile);
        device
    }

    /// Nothing reaches the mouse within `SECTOR_QUIET`.
    fn silent(mouse: UnixDatagram) -> thread::JoinHandle<bool> {
        thread::spawn(move || {
            mouse.set_read_timeout(Some(SECTOR_QUIET)).unwrap();
            let mut buf = [0u8; 64];
            mouse.recv(&mut buf).is_err()
        })
    }

    #[test]
    fn a_staged_button_change_is_unsupported_and_sends_nothing() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let quiet = silent(mouse);
        let state = HostState {
            buttons: mx_actions(),
            ..HostState::default()
        };
        let mut device = device_with(state.to_profile());
        device.profiles[0].buttons[3]
            .set_action(ButtonAction::Button(7))
            .unwrap();
        let result = backend(None, mx_actions()).commit(&mut device, &mut node);

        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
        assert!(quiet.join().unwrap(), "nothing sent");
        assert!(device.is_dirty(), "still staged");
    }

    // ======================================================== writing ====

    /// Byte positions where `a` and `b` differ.
    fn changed(a: &[u8], b: &[u8]) -> Vec<usize> {
        assert_eq!(a.len(), b.len());
        (0..a.len()).filter(|&i| a[i] != b[i]).collect()
    }

    /// Every captured profile and directory sector, named.
    fn captured_sectors() -> [(&'static str, &'static [u8]); 4] {
        [
            ("G502 directory", &G502_DIRECTORY),
            ("G502 profile 1", &G502_PROFILE_1),
            ("G903 directory", &G903_DIRECTORY),
            ("G903 profile 1", &G903_PROFILE_1),
        ]
    }

    fn g903_layout() -> ProfileLayout {
        ProfileLayout {
            button_count: 12,
            ..g502_layout()
        }
    }

    fn led(mode: LedMode, color: Color, duration: u32, brightness: u32) -> Led {
        let mut led = Led::new(0, LED_MODES.map(|m| m as u32).to_vec(), ColorDepth::Rgb888);
        led.mode = mode;
        led.color = color;
        led.effect_duration = duration;
        led.brightness = brightness;
        led
    }

    // write_crc

    #[test]
    fn write_crc_puts_back_every_captured_crc() {
        for (name, sector) in captured_sectors() {
            let mut bytes = sector.to_vec();
            let n = bytes.len();
            bytes[n - 2..].copy_from_slice(&[0x00, 0x00]);
            write_crc(&mut bytes).unwrap();
            assert_eq!(bytes, sector, "{name}");
        }
    }

    #[test]
    fn write_crc_over_nothing_is_ffff() {
        let mut bytes = [0x00, 0x00];
        write_crc(&mut bytes).unwrap();
        assert_eq!(bytes, [0xff, 0xff]);
    }

    #[test]
    fn write_crc_needs_two_bytes() {
        assert!(write_crc(&mut [0x00]).is_err());
        assert!(write_crc(&mut []).is_err());
    }

    // special_code

    #[test]
    fn special_code_matches_the_wire_table() {
        use SpecialAction::*;
        // libratbag hidpp20_profiles_specials[], plus 0x0c which it lacks
        for (action, code) in [
            (WheelLeft, 0x01),
            (WheelRight, 0x02),
            (ResolutionUp, 0x03),
            (ResolutionDown, 0x04),
            (ResolutionCycleUp, 0x05),
            (ResolutionDefault, 0x06),
            (ResolutionAlternate, 0x07),
            (ProfileUp, 0x08),
            (ProfileDown, 0x09),
            (ProfileCycleUp, 0x0a),
            (SecondMode, 0x0b),
            (BatteryLevel, 0x0c),
        ] {
            assert_eq!(special_code(action), Some(code), "{action:?}");
        }
    }

    #[test]
    fn an_action_with_no_code_has_none() {
        use SpecialAction::*;
        for action in [
            Unknown,
            DoubleClick,
            WheelUp,
            WheelDown,
            RatchetModeSwitch,
            ResolutionCycleDown,
            ProfileCycleDown,
        ] {
            assert_eq!(special_code(action), None, "{action:?}");
        }
    }

    // encode_binding

    #[test]
    fn every_captured_binding_reencodes_to_itself() {
        for (name, sector) in [("G502", &G502_PROFILE_1[..]), ("G903", &G903_PROFILE_1[..])] {
            for n in 0..16 {
                let stored = binding(sector, n);
                let action = decode_binding(stored);
                assert_eq!(
                    encode_binding(&action, stored).unwrap(),
                    stored,
                    "{name} slot {n}: {action:?}"
                );
            }
        }
    }

    #[test]
    fn a_stored_macro_survives_as_unknown() {
        // Not decoded, so Unknown; writing Unknown back must not touch it.
        let stored = [0x00, 0x03, 0x00, 0x10];
        assert_eq!(
            encode_binding(&ButtonAction::Unknown, stored).unwrap(),
            stored
        );
    }

    #[test]
    fn unknown_onto_anything_else_is_an_error() {
        assert!(encode_binding(&ButtonAction::Unknown, [0xff; 4]).is_err());
    }

    #[test]
    fn none_is_four_ffs() {
        assert_eq!(
            encode_binding(&ButtonAction::None, [0x80, 0x01, 0x00, 0x01]).unwrap(),
            [0xff; 4]
        );
    }

    #[test]
    fn a_button_is_its_mask_big_endian() {
        let enc = |n| encode_binding(&ButtonAction::Button(n), [0xff; 4]);
        assert_eq!(enc(1).unwrap(), [0x80, 0x01, 0x00, 0x01]);
        assert_eq!(enc(5).unwrap(), [0x80, 0x01, 0x00, 0x10]);
        assert_eq!(enc(9).unwrap(), [0x80, 0x01, 0x01, 0x00]);
        assert_eq!(enc(16).unwrap(), [0x80, 0x01, 0x80, 0x00]);
        assert!(enc(17).is_err(), "16 bits");
        assert!(enc(0).is_err(), "buttons count from 1");
    }

    #[test]
    fn a_keyboard_key_is_page_7() {
        assert_eq!(
            encode_binding(&ButtonAction::Key(KEY_A), [0xff; 4]).unwrap(),
            [0x80, 0x02, 0x00, 0x04]
        );
    }

    #[test]
    fn a_key_only_the_consumer_page_has_is_page_c_big_endian() {
        assert_eq!(
            encode_binding(&ButtonAction::Key(KEY_PLAYPAUSE), [0xff; 4]).unwrap(),
            [0x80, 0x03, 0x00, 0xcd]
        );
    }

    #[test]
    fn a_key_on_both_pages_takes_the_keyboard_page() {
        // Volume up is usage 0x80 on the Keyboard page and 0xe9 on Consumer.
        assert_eq!(
            encode_binding(&ButtonAction::Key(KEY_VOLUMEUP), [0xff; 4]).unwrap(),
            [0x80, 0x02, 0x00, 0x80]
        );
    }

    #[test]
    fn a_key_on_neither_page_is_an_error() {
        assert!(encode_binding(&ButtonAction::Key(0xffff), [0xff; 4]).is_err());
    }

    #[test]
    fn a_key_with_modifiers_encodes_back_to_one_binding() {
        let enc = |a: ButtonAction| encode_binding(&a, [0xff; 4]).unwrap();
        // As the G502 stores it: 80 02 08 4e.
        assert_eq!(
            enc(tap_with(&[KEY_LEFTMETA], KEY_PAGEDOWN)),
            [0x80, 0x02, 0x08, 0x4e]
        );
        assert_eq!(
            enc(tap_with(&[KEY_LEFTCTRL], KEY_C)),
            [0x80, 0x02, 0x01, 0x06]
        );
        assert_eq!(
            enc(tap_with(&[KEY_LEFTCTRL, KEY_LEFTALT], KEY_A)),
            [0x80, 0x02, 0x05, 0x04]
        );
    }

    #[test]
    fn any_other_macro_is_unsupported() {
        use MacroEvent as E;
        let macros = [
            // Two taps.
            vec![
                E::press(KEY_A),
                E::release(KEY_A),
                E::press(KEY_C),
                E::release(KEY_C),
            ],
            // Modifiers released in the order pressed.
            vec![
                E::press(KEY_LEFTCTRL),
                E::press(KEY_LEFTALT),
                E::press(KEY_A),
                E::release(KEY_A),
                E::release(KEY_LEFTCTRL),
                E::release(KEY_LEFTALT),
            ],
            // Modifiers pressed out of bit order.
            vec![
                E::press(KEY_LEFTALT),
                E::press(KEY_LEFTCTRL),
                E::press(KEY_A),
                E::release(KEY_A),
                E::release(KEY_LEFTCTRL),
                E::release(KEY_LEFTALT),
            ],
            // A held key that isn't a modifier.
            vec![
                E::press(KEY_A),
                E::press(KEY_C),
                E::release(KEY_C),
                E::release(KEY_A),
            ],
            // Nothing.
            vec![],
        ];
        for events in macros {
            let result = encode_binding(&ButtonAction::Macro(events.clone()), [0xff; 4]);
            assert!(
                matches!(result, Err(Error::Unsupported(_))),
                "{events:?}: {result:?}"
            );
        }
    }

    #[test]
    fn a_special_keeps_the_stored_specials_last_two_bytes() {
        let up = ButtonAction::Special(SpecialAction::ResolutionUp);
        assert_eq!(
            encode_binding(&up, [0x90, 0x07, 0xff, 0x00]).unwrap(),
            [0x90, 0x03, 0xff, 0x00]
        );
        assert_eq!(
            encode_binding(&up, [0x90, 0x04, 0x00, 0x00]).unwrap(),
            [0x90, 0x03, 0x00, 0x00]
        );
    }

    #[test]
    fn a_special_over_another_kind_gets_ff_ff() {
        let up = ButtonAction::Special(SpecialAction::ResolutionUp);
        assert_eq!(
            encode_binding(&up, [0x80, 0x01, 0x00, 0x01]).unwrap(),
            [0x90, 0x03, 0xff, 0xff]
        );
    }

    #[test]
    fn a_special_with_no_code_is_an_error() {
        let action = ButtonAction::Special(SpecialAction::RatchetModeSwitch);
        assert!(encode_binding(&action, [0xff; 4]).is_err());
    }

    // encode_led

    #[test]
    fn every_captured_led_reencodes_to_itself() {
        for (name, sector) in [("G502", &G502_PROFILE_1[..]), ("G903", &G903_PROFILE_1[..])] {
            for offset in [208, 219, 230, 241] {
                let stored = led_at(sector, offset);
                let decoded = decode_led(0, &stored);
                assert_eq!(
                    encode_led(&decoded, &stored).unwrap(),
                    stored,
                    "{name} @{offset}"
                );
            }
        }
    }

    #[test]
    fn off_is_all_zero() {
        let off = led(LedMode::Off, Color::default(), 0, 0);
        assert_eq!(
            encode_led(&off, &led_at(&G502_PROFILE_1, 208)).unwrap(),
            [0x00; 11]
        );
    }

    #[test]
    fn on_is_its_colour() {
        let on = led(LedMode::On, Color::new(255, 0, 0), 0, 255);
        assert_eq!(
            encode_led(&on, &[0x00; 11]).unwrap(),
            [0x01, 0xff, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn cycle_is_period_big_endian_then_intensity() {
        let cycle = led(LedMode::Cycle, Color::default(), 5000, 255);
        assert_eq!(
            encode_led(&cycle, &[0x00; 11]).unwrap(),
            [0x03, 0, 0, 0, 0, 0, 0x13, 0x88, 0x64, 0, 0]
        );
    }

    #[test]
    fn breathing_is_colour_period_waveform_intensity() {
        let breathing = led(LedMode::Breathing, Color::new(0, 220, 255), 8000, 127);
        assert_eq!(
            encode_led(&breathing, &[0x00; 11]).unwrap(),
            [0x0a, 0x00, 0xdc, 0xff, 0x1f, 0x40, 0x00, 0x32, 0, 0, 0]
        );
    }

    #[test]
    fn breathing_keeps_a_stored_breathing_waveform() {
        let stored = [0x0a, 0x00, 0x00, 0x00, 0x0f, 0xa0, 0x02, 0x64, 0, 0, 0];
        let breathing = led(LedMode::Breathing, Color::new(9, 9, 9), 4000, 255);
        assert_eq!(encode_led(&breathing, &stored).unwrap()[6], 0x02);
    }

    #[test]
    fn brightness_is_rounded_to_the_nearest_percent() {
        let pct =
            |b| encode_led(&led(LedMode::Cycle, Color::default(), 1000, b), &[0; 11]).unwrap()[8];
        assert_eq!(pct(255), 100);
        assert_eq!(pct(128), 50); // 50.2
        assert_eq!(pct(127), 50); // 49.8
        assert_eq!(pct(64), 25); // 25.1
        assert_eq!(pct(3), 1); // 1.2
    }

    #[test]
    fn a_brightness_that_rounds_to_zero_is_written_as_one() {
        // 0 reads back as full; 1 is the dimmest the format can say.
        let pct =
            |b| encode_led(&led(LedMode::Cycle, Color::default(), 1000, b), &[0; 11]).unwrap()[8];
        assert_eq!(pct(1), 1);
        assert_eq!(pct(0), 1);
    }

    // patch_profile

    fn g502_profile() -> Profile {
        profile_from_sector(0, &G502_PROFILE_1, &g502_layout()).unwrap()
    }

    fn g903_profile() -> Profile {
        profile_from_sector(0, &G903_PROFILE_1, &g903_layout()).unwrap()
    }

    #[test]
    fn an_unchanged_profile_patches_to_exactly_the_stored_bytes() {
        // The test the rest rests on: no change means no new bytes, so
        // nothing gets written and nothing unknown gets disturbed.
        assert_eq!(
            patch_profile(&G502_PROFILE_1, &g502_profile()).unwrap(),
            G502_PROFILE_1
        );
        assert_eq!(
            patch_profile(&G903_PROFILE_1, &g903_profile()).unwrap(),
            G903_PROFILE_1
        );
    }

    #[test]
    fn the_active_slot_is_not_stored() {
        let mut profile = g502_profile();
        profile.set_active_resolution(4).unwrap();
        assert_eq!(
            patch_profile(&G502_PROFILE_1, &profile).unwrap(),
            G502_PROFILE_1
        );
    }

    #[test]
    fn a_dpi_change_touches_its_slot_and_the_crc_only() {
        let mut profile = g502_profile();
        profile.resolutions[0].set_dpi(Dpi::Single(200)).unwrap();
        let patched = patch_profile(&G502_PROFILE_1, &profile).unwrap();
        assert_eq!(changed(&G502_PROFILE_1, &patched), [3, 4, 254, 255]);
        assert_eq!(patched[3..5], [0xc8, 0x00], "200, little-endian");
        assert!(verify_sector(&patched).is_ok());
    }

    #[test]
    fn a_default_change_touches_byte_1() {
        let mut profile = g502_profile();
        profile.set_default_resolution(3).unwrap();
        let patched = patch_profile(&G502_PROFILE_1, &profile).unwrap();
        assert_eq!(patched[1], 3);
        assert!(
            changed(&G502_PROFILE_1, &patched)
                .iter()
                .all(|&i| i == 1 || i >= 254)
        );
    }

    #[test]
    fn a_report_rate_change_stores_the_interval() {
        let mut profile = g502_profile();
        profile.set_report_rate(500).unwrap();
        let patched = patch_profile(&G502_PROFILE_1, &profile).unwrap();
        assert_eq!(patched[0], 0x02, "500 Hz is 2 ms");
        assert!(
            changed(&G502_PROFILE_1, &patched)
                .iter()
                .all(|&i| i == 0 || i >= 254)
        );
    }

    #[test]
    fn angle_snapping_is_written_when_set_and_left_alone_at_minus_one() {
        let mut profile = g903_profile();
        profile.angle_snapping = 1;
        let patched = patch_profile(&G903_PROFILE_1, &profile).unwrap();
        assert_eq!(patched[17], 0x01);
        assert_eq!(changed(&G903_PROFILE_1, &patched)[0], 17);
        // The G502's ff stays ff: -1 means "no such setting", not "off".
        assert_eq!(
            patch_profile(&G502_PROFILE_1, &g502_profile()).unwrap()[17],
            0xff
        );
    }

    #[test]
    fn a_disabled_slot_is_written_as_zero() {
        let mut profile = g502_profile();
        profile.resolutions[2].is_disabled = true;
        let patched = patch_profile(&G502_PROFILE_1, &profile).unwrap();
        assert_eq!(patched[7..9], [0x00, 0x00]);
    }

    #[test]
    fn a_button_change_touches_only_its_binding() {
        let mut profile = g502_profile();
        profile.buttons[6]
            .set_action(ButtonAction::Key(KEY_A))
            .unwrap();
        let patched = patch_profile(&G502_PROFILE_1, &profile).unwrap();
        assert_eq!(patched[56..60], [0x80, 0x02, 0x00, 0x04]);
        assert!(
            changed(&G502_PROFILE_1, &patched)
                .iter()
                .all(|&i| (56..60).contains(&i) || i >= 254)
        );
    }

    #[test]
    fn an_led_change_touches_only_its_record() {
        let mut profile = g502_profile();
        profile.leds[1].set_mode(LedMode::On).unwrap();
        profile.leds[1].set_color(Color::new(255, 0, 0)).unwrap();
        let patched = patch_profile(&G502_PROFILE_1, &profile).unwrap();
        assert_eq!(
            patched[219..230],
            [0x01, 0xff, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0]
        );
        assert!(
            changed(&G502_PROFILE_1, &patched)
                .iter()
                .all(|&i| (219..230).contains(&i) || i >= 254)
        );
    }

    #[test]
    fn the_g903s_crc_goes_at_253() {
        let mut profile = g903_profile();
        profile.resolutions[0].set_dpi(Dpi::Single(200)).unwrap();
        let patched = patch_profile(&G903_PROFILE_1, &profile).unwrap();
        assert_eq!(patched.len(), 255);
        assert!(verify_sector(&patched).is_ok());
        assert_eq!(changed(&G903_PROFILE_1, &patched), [3, 4, 253, 254]);
    }

    #[test]
    fn what_doesnt_encode_is_an_error() {
        let mut rate = g502_profile();
        rate.report_rate = 300;
        assert!(
            patch_profile(&G502_PROFILE_1, &rate).is_err(),
            "no 300 Hz interval"
        );

        let mut big = g502_profile();
        big.resolutions[0].dpi = Dpi::Single(70_000);
        assert!(patch_profile(&G502_PROFILE_1, &big).is_err(), "past u16");

        let mut xy = g502_profile();
        xy.resolutions[0].dpi = Dpi::Separate { x: 800, y: 1600 };
        assert!(
            patch_profile(&G502_PROFILE_1, &xy).is_err(),
            "one value per slot"
        );

        let mut button = g502_profile();
        button.buttons[0].action = ButtonAction::Unknown;
        assert!(
            patch_profile(&G502_PROFILE_1, &button).is_err(),
            "Unknown over a button"
        );
    }

    #[test]
    fn a_stored_sector_too_short_is_an_error_not_a_panic() {
        assert!(patch_profile(&G502_PROFILE_1[..100], &g502_profile()).is_err());
        assert!(patch_profile(&[], &g502_profile()).is_err());
    }

    // --- the write protocol, against a fake mouse with writable flash ---

    /// What a [`flash_responder`] saw and ended up holding.
    struct FlashLog {
        requests: Vec<Vec<u8>>,
        flash: Vec<(u16, Vec<u8>)>,
    }

    /// A mouse whose flash takes writes: start, chunks and end land in
    /// `flash`; `memoryRead` serves it. `corrupt` flips a byte as the end
    /// commits it, like a write that didn't take. `refuse` is the index of a
    /// `memoryWrite` to answer with error 2.
    fn flash_responder(
        mouse: UnixDatagram,
        mut flash: Vec<(u16, Vec<u8>)>,
        corrupt: bool,
        refuse: Option<usize>,
    ) -> thread::JoinHandle<FlashLog> {
        thread::spawn(move || {
            mouse.set_read_timeout(Some(SECTOR_QUIET)).unwrap();
            let mut requests = Vec::new();
            let mut pending: Option<(u16, usize, usize, Vec<u8>)> = None;
            let mut chunks = 0;
            let mut buf = [0u8; 64];
            while let Ok(n) = mouse.recv(&mut buf) {
                let req = buf[..n].to_vec();
                let answer = match req[3] >> 4 {
                    0x06 => {
                        let sector = u16::from_be_bytes([req[4], req[5]]);
                        let offset = usize::from(u16::from_be_bytes([req[6], req[7]]));
                        let length = usize::from(u16::from_be_bytes([req[8], req[9]]));
                        pending = Some((sector, offset, length, Vec::new()));
                        reply(&req, &[])
                    }
                    0x07 if refuse == Some(chunks) => {
                        chunks += 1;
                        error_reply(&req, 0x02)
                    }
                    0x07 => {
                        chunks += 1;
                        pending.as_mut().unwrap().3.extend_from_slice(&req[4..20]);
                        reply(&req, &[])
                    }
                    0x08 => {
                        let (sector, offset, length, mut data) = pending.take().unwrap();
                        data.truncate(length);
                        if corrupt {
                            data[0] ^= 0xff;
                        }
                        let slot = match flash.iter_mut().find(|(s, _)| *s == sector) {
                            Some((_, bytes)) => bytes,
                            None => {
                                flash.push((sector, vec![0; offset + length]));
                                &mut flash.last_mut().unwrap().1
                            }
                        };
                        slot[offset..offset + length].copy_from_slice(&data);
                        reply(&req, &[])
                    }
                    // The wake ping, on the root feature: echo its data byte.
                    0x01 if req[2] == 0x00 => reply(&req, &[0x04, 0x02, req[6]]),
                    // setCurrentProfile, setCurrentDpiIndex.
                    0x03 | 0x0c => reply(&req, &[]),
                    0x05 => {
                        let sector = u16::from_be_bytes([req[4], req[5]]);
                        let offset = usize::from(u16::from_be_bytes([req[6], req[7]]));
                        let chunk = flash
                            .iter()
                            .find(|(s, _)| *s == sector)
                            .and_then(|(_, bytes)| bytes.get(offset..offset + 16));
                        match chunk {
                            Some(chunk) => reply(&req, chunk),
                            None => error_reply(&req, 0x02),
                        }
                    }
                    _ => error_reply(&req, 0x07),
                };
                mouse.send(&answer).unwrap();
                requests.push(req);
            }
            FlashLog { requests, flash }
        })
    }

    fn function(req: &[u8]) -> u8 {
        req[3] >> 4
    }

    #[test]
    fn set_current_profile_is_function_3_with_the_sector_big_endian() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[]);
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .set_current_profile(G502_ONBOARD_INDEX, 0x0002)
            .unwrap();
        let seen = device.join().unwrap();
        assert_eq!(seen[..3], [0x10, 0xff, 0x0c]);
        assert_eq!(function(&seen), 0x03);
        assert_eq!(seen[4..6], [0x00, 0x02]);
    }

    #[test]
    fn set_current_dpi_index_is_function_12() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[]);
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .set_current_dpi_index(G903_ONBOARD_INDEX, 3)
            .unwrap();
        let seen = device.join().unwrap();
        assert_eq!(seen[..3], [0x10, 0xff, 0x08]);
        assert_eq!(function(&seen), 0x0c);
        assert_eq!(seen[4], 3);
    }

    #[test]
    fn memory_write_start_is_long_with_sector_offset_and_length_big_endian() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[]);
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .memory_write_start(G903_ONBOARD_INDEX, 0x0005, 0x0000, 255)
            .unwrap();
        let seen = device.join().unwrap();
        assert_eq!(seen.len(), 20, "long report");
        assert_eq!(seen[..3], [0x11, 0xff, 0x08]);
        assert_eq!(function(&seen), 0x06);
        assert_eq!(seen[4..10], [0x00, 0x05, 0x00, 0x00, 0x00, 0xff]);
    }

    #[test]
    fn memory_write_sends_its_16_bytes_long() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[]);
        let chunk: [u8; 16] = G502_PROFILE_1[..16].try_into().unwrap();
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .memory_write(G502_ONBOARD_INDEX, &chunk)
            .unwrap();
        let seen = device.join().unwrap();
        assert_eq!(seen[0], 0x11);
        assert_eq!(function(&seen), 0x07);
        assert_eq!(seen[4..20], chunk);
    }

    #[test]
    fn memory_write_end_is_short_with_no_params() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = answer_once(mouse, &[]);
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .memory_write_end(G502_ONBOARD_INDEX)
            .unwrap();
        let seen = device.join().unwrap();
        assert_eq!(seen[..3], [0x10, 0xff, 0x0c]);
        assert_eq!(function(&seen), 0x08);
        assert_eq!(seen[4..7], [0x00, 0x00, 0x00]);
    }

    #[test]
    fn a_256_byte_sector_is_start_sixteen_chunks_end_then_read_back() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = flash_responder(mouse, vec![(0x0001, vec![0; 256])], false, None);
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .write_sector(G502_ONBOARD_INDEX, 0x0001, &G502_PROFILE_1)
            .unwrap();
        let log = device.join().unwrap();

        let functions: Vec<u8> = log.requests.iter().map(|r| function(r)).collect();
        let mut expected = vec![0x06];
        expected.extend([0x07; 16]);
        expected.push(0x08);
        expected.extend([0x05; 16]);
        assert_eq!(functions, expected, "start, 16 chunks, end, 16 reads");
        assert_eq!(log.requests[0][4..10], [0x00, 0x01, 0x00, 0x00, 0x01, 0x00]);
        let sent: Vec<u8> = log.requests[1..17]
            .iter()
            .flat_map(|r| r[4..20].to_vec())
            .collect();
        assert_eq!(sent, G502_PROFILE_1);
        assert_eq!(log.flash[0].1, G502_PROFILE_1);
    }

    #[test]
    fn a_255_byte_sector_pads_its_last_chunk_with_one_zero() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = flash_responder(mouse, vec![(0x0005, vec![0; 255])], false, None);
        Hidpp20::new(&mut node, DEVICE_INDEX_WIRED)
            .write_sector(G903_ONBOARD_INDEX, 0x0005, &G903_PROFILE_1)
            .unwrap();
        let log = device.join().unwrap();

        assert_eq!(log.requests[0][8..10], [0x00, 0xff], "length 255");
        let chunks: Vec<_> = log
            .requests
            .iter()
            .filter(|r| function(r) == 0x07)
            .collect();
        assert_eq!(chunks.len(), 16);
        assert_eq!(chunks[15][4..19], G903_PROFILE_1[240..255]);
        assert_eq!(chunks[15][19], 0x00, "the padding");
        assert_eq!(log.flash[0].1, G903_PROFILE_1);
    }

    #[test]
    fn a_write_that_reads_back_wrong_is_an_error() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = flash_responder(mouse, vec![(0x0001, vec![0; 256])], true, None);
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).write_sector(
            G502_ONBOARD_INDEX,
            0x0001,
            &G502_PROFILE_1,
        );
        device.join().unwrap();
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn a_refused_chunk_stops_the_write_without_ending_it() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = flash_responder(mouse, vec![(0x0001, vec![0; 256])], false, Some(3));
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).write_sector(
            G502_ONBOARD_INDEX,
            0x0001,
            &G502_PROFILE_1,
        );
        let log = device.join().unwrap();

        assert!(result.is_err(), "{result:?}");
        let functions: Vec<u8> = log.requests.iter().map(|r| function(r)).collect();
        assert_eq!(
            functions,
            [0x06, 0x07, 0x07, 0x07, 0x07],
            "nothing after the refusal"
        );
        assert_eq!(log.flash[0].1, vec![0; 256], "never committed");
    }

    #[test]
    fn fewer_than_16_bytes_is_an_error_before_anything_is_sent() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let device = flash_responder(mouse, Vec::new(), false, None);
        let result = Hidpp20::new(&mut node, DEVICE_INDEX_WIRED).write_sector(
            G502_ONBOARD_INDEX,
            0x0001,
            &[0; 15],
        );
        let log = device.join().unwrap();
        assert!(result.is_err());
        assert!(log.requests.is_empty(), "{:?}", log.requests);
    }

    // ======================================================= committing ===

    /// The G502 as probed: profile 1 enabled and running on slot 1, 2-5
    /// disabled and built from the factory copy.
    fn g502_stored() -> OnboardState {
        let rom = rom_from(&G502_PROFILE_1).to_vec();
        let mut profiles = vec![StoredProfile {
            sector: 0x0001,
            enabled: true,
            bytes: G502_PROFILE_1.to_vec(),
        }];
        profiles.extend((2..=5).map(|sector| StoredProfile {
            sector,
            enabled: false,
            bytes: rom.clone(),
        }));
        OnboardState {
            feature: G502_ONBOARD_INDEX,
            profiles,
            running: 0x0001,
            dpi_index: 1,
        }
    }

    /// What a probe of `state` hands the caller, clean.
    fn device_from(state: &OnboardState) -> Device {
        let mut device = Device::new(
            crate::ModelId::new(BusType::Usb, 0x046d, 0xc08b),
            "G502",
            "hidpp20",
        );
        for (i, stored) in state.profiles.iter().enumerate() {
            let index = i as u32;
            let mut profile = if stored.bytes.is_empty() {
                Profile::new(index)
            } else {
                profile_from_sector(index, &stored.bytes, &g502_layout()).unwrap()
            };
            profile.disabled = !stored.enabled;
            if stored.sector == state.running {
                profile.is_active = true;
                for r in &mut profile.resolutions {
                    r.is_active = r.index == u32::from(state.dpi_index);
                }
            }
            device.profiles.push(profile);
        }
        device.clear_dirty();
        device
    }

    fn positions(plan: &CommitPlan) -> Vec<usize> {
        plan.writes.iter().map(|(at, _)| *at).collect()
    }

    // --- plan: no IO ---

    #[test]
    fn a_clean_device_plans_nothing() {
        let state = g502_stored();
        assert_eq!(
            state.plan(&device_from(&state)).unwrap(),
            CommitPlan::default()
        );
    }

    #[test]
    fn a_profile_marked_dirty_but_unchanged_writes_nothing() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].is_dirty = true;
        assert_eq!(state.plan(&device).unwrap(), CommitPlan::default());
    }

    #[test]
    fn a_dpi_change_writes_its_sector_and_reselects_it() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        let plan = state.plan(&device).unwrap();

        assert_eq!(positions(&plan), [0]);
        let bytes = &plan.writes[0].1;
        assert_eq!(bytes[3..5], [0xc8, 0x00], "200, little-endian");
        assert_eq!(changed(&G502_PROFILE_1, bytes), [3, 4, 254, 255]);
        assert_eq!(plan.select, Some(0x0001), "running, and rewritten");
        assert_eq!(plan.dpi_index, Some(1), "always after a select");
    }

    #[test]
    fn a_change_to_a_disabled_profile_writes_it_with_a_crc_and_selects_nothing() {
        // Built from the factory copy, which has ff ff for a CRC. Written to
        // its own sector it needs a real one.
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[2].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        let plan = state.plan(&device).unwrap();

        assert_eq!(positions(&plan), [2]);
        let bytes = &plan.writes[0].1;
        assert!(verify_sector(bytes).is_ok());
        assert_ne!(bytes[254..], [0xff, 0xff]);
        assert_eq!(plan.select, None);
        assert_eq!(plan.dpi_index, None);
    }

    #[test]
    fn moving_the_active_slot_sends_only_the_slot() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].set_active_resolution(3).unwrap();
        let plan = state.plan(&device).unwrap();
        assert_eq!(
            plan,
            CommitPlan {
                dpi_index: Some(3),
                ..CommitPlan::default()
            }
        );
    }

    #[test]
    fn switching_to_another_enabled_profile_selects_its_sector_and_slot() {
        let mut state = g502_stored();
        state.profiles[1].enabled = true;
        let mut device = device_from(&state);
        device.set_active_profile(1).unwrap();
        let plan = state.plan(&device).unwrap();
        assert_eq!(
            plan,
            CommitPlan {
                writes: Vec::new(),
                select: Some(0x0002),
                // The copy's default slot, which is the one probe made active.
                dpi_index: Some(1),
            }
        );
    }

    #[test]
    fn a_switch_away_from_a_rewritten_profile_selects_the_new_one() {
        let mut state = g502_stored();
        state.profiles[1].enabled = true;
        let mut device = device_from(&state);
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        device.set_active_profile(1).unwrap();
        let plan = state.plan(&device).unwrap();
        assert_eq!(positions(&plan), [0]);
        assert_eq!(plan.select, Some(0x0002));
    }

    #[test]
    fn writes_come_in_position_order() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[3].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        assert_eq!(positions(&state.plan(&device).unwrap()), [0, 3]);
    }

    #[test]
    fn with_no_active_profile_nothing_is_selected() {
        // A factory profile running: probe makes none active.
        let mut state = g502_stored();
        state.running = 0x0101;
        let device = device_from(&state);
        assert!(device.active_profile().is_none());
        assert_eq!(state.plan(&device).unwrap(), CommitPlan::default());
    }

    #[test]
    fn switching_to_a_disabled_profile_is_an_error() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.set_active_profile(2).unwrap();
        assert!(state.plan(&device).is_err());
    }

    #[test]
    fn enabling_a_profile_is_unsupported() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[2].disabled = false;
        let result = state.plan(&device);
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }

    #[test]
    fn a_profile_count_that_doesnt_match_is_an_error() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles.pop();
        assert!(state.plan(&device).is_err());
    }

    #[test]
    fn a_changed_profile_with_nothing_to_patch_is_an_error() {
        let mut state = g502_stored();
        state.profiles[3].bytes.clear();
        let mut device = device_from(&state);
        device.profiles[3].is_dirty = true;
        assert!(state.plan(&device).is_err());
    }

    #[test]
    fn what_patch_profile_refuses_is_an_error() {
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].report_rate = 300;
        device.profiles[0].is_dirty = true;
        assert!(state.plan(&device).is_err());
    }

    #[test]
    fn an_unchanged_profile_that_wont_encode_doesnt_block_another() {
        let state = g502_stored();
        let mut device = device_from(&state);
        // No dirty flag: as if stored that way, so it isn't patched.
        device.profiles[4].report_rate = 300;
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        assert_eq!(positions(&state.plan(&device).unwrap()), [0]);
    }

    // --- apply: against a fake mouse with writable flash ---

    fn g502_writable_flash() -> Vec<(u16, Vec<u8>)> {
        let rom = rom_from(&G502_PROFILE_1).to_vec();
        let mut flash = vec![(0x0001, G502_PROFILE_1.to_vec())];
        flash.extend((2..=5).map(|s| (s, rom.clone())));
        flash
    }

    fn functions_after_wake(log: &FlashLog) -> Vec<u8> {
        log.requests
            .iter()
            .filter(|r| r[2] != 0x00)
            .map(|r| function(r))
            .collect()
    }

    #[test]
    fn apply_writes_then_selects_then_moves_the_slot() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        device.profiles[0].set_active_resolution(3).unwrap();
        let plan = state.plan(&device).unwrap();
        let written = plan.writes[0].1.clone();

        let fake = flash_responder(mouse, g502_writable_flash(), false, None);
        state
            .apply(&mut Hidpp20::new(&mut node, DEVICE_INDEX_WIRED), plan)
            .unwrap();
        let log = fake.join().unwrap();

        let mut expected = vec![0x06];
        expected.extend([0x07; 16]);
        expected.push(0x08);
        expected.extend([0x05; 16]);
        expected.extend([0x03, 0x0c]);
        assert_eq!(functions_after_wake(&log), expected);
        let select = &log.requests[log.requests.len() - 2];
        assert_eq!(select[4..6], [0x00, 0x01]);
        assert_eq!(log.requests.last().unwrap()[4], 3);

        assert_eq!(log.flash[0].1, written, "in flash");
        assert_eq!(state.profiles[0].bytes, written, "and remembered");
        assert_eq!(state.running, 0x0001);
        assert_eq!(state.dpi_index, 3);
    }

    #[test]
    fn apply_of_a_switch_alone_sends_select_and_slot() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut state = g502_stored();
        let plan = CommitPlan {
            writes: Vec::new(),
            select: Some(0x0002),
            dpi_index: Some(1),
        };
        let fake = flash_responder(mouse, g502_writable_flash(), false, None);
        state
            .apply(&mut Hidpp20::new(&mut node, DEVICE_INDEX_WIRED), plan)
            .unwrap();
        let log = fake.join().unwrap();
        assert_eq!(functions_after_wake(&log), [0x03, 0x0c]);
        assert_eq!(state.running, 0x0002);
    }

    #[test]
    fn apply_of_an_empty_plan_sends_nothing() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut state = g502_stored();
        let fake = flash_responder(mouse, g502_writable_flash(), false, None);
        state
            .apply(
                &mut Hidpp20::new(&mut node, DEVICE_INDEX_WIRED),
                CommitPlan::default(),
            )
            .unwrap();
        assert!(fake.join().unwrap().requests.is_empty());
        assert_eq!(state, g502_stored());
    }

    #[test]
    fn a_failed_write_stops_before_the_select() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        let plan = state.plan(&device).unwrap();

        let fake = flash_responder(mouse, g502_writable_flash(), false, Some(0));
        let result = state.apply(&mut Hidpp20::new(&mut node, DEVICE_INDEX_WIRED), plan);
        let log = fake.join().unwrap();

        assert!(result.is_err(), "{result:?}");
        assert_eq!(functions_after_wake(&log), [0x06, 0x07]);
        assert_eq!(state, g502_stored(), "nothing went through");
    }

    #[test]
    fn a_write_that_went_through_stays_remembered_when_a_later_one_fails() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut state = g502_stored();
        let mut device = device_from(&state);
        for at in [0, 2] {
            device.profiles[at].resolutions[0]
                .set_dpi(Dpi::Single(200))
                .unwrap();
        }
        let plan = state.plan(&device).unwrap();
        let first = plan.writes[0].1.clone();

        // Chunk 16 is the second sector's first.
        let fake = flash_responder(mouse, g502_writable_flash(), false, Some(16));
        let result = state.apply(&mut Hidpp20::new(&mut node, DEVICE_INDEX_WIRED), plan);
        let log = fake.join().unwrap();

        assert!(result.is_err(), "{result:?}");
        assert_eq!(state.profiles[0].bytes, first, "it's in flash");
        assert_eq!(state.profiles[2].bytes, g502_stored().profiles[2].bytes);
        assert!(
            !functions_after_wake(&log).contains(&0x03),
            "no select after a failure"
        );
        assert_eq!(state.running, 0x0001);
        assert_eq!(state.dpi_index, 1);
    }

    // --- commit, through the backend ---

    #[test]
    fn an_onboard_commit_that_wont_plan_is_refused_and_sends_nothing() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let quiet = silent(mouse);
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        device.profiles[2].disabled = false;
        let result = backend(Some(state), Vec::new()).commit(&mut device, &mut node);

        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
        assert!(quiet.join().unwrap(), "nothing sent, not even the wake");
        assert!(device.is_dirty(), "still staged");
    }

    #[test]
    fn a_clean_onboard_device_commits_as_a_no_op() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let quiet = silent(mouse);
        let state = g502_stored();
        let mut device = device_from(&state);
        backend(Some(state), Vec::new())
            .commit(&mut device, &mut node)
            .unwrap();
        assert!(quiet.join().unwrap());
    }

    #[test]
    fn a_dirty_but_unchanged_onboard_device_sends_nothing_and_comes_back_clean() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let quiet = silent(mouse);
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].is_dirty = true;
        backend(Some(state), Vec::new())
            .commit(&mut device, &mut node)
            .unwrap();
        assert!(quiet.join().unwrap());
        assert!(!device.is_dirty());
    }

    #[test]
    fn an_onboard_dpi_change_commits_to_flash() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let state = g502_stored();
        let mut device = device_from(&state);
        device.profiles[0].resolutions[0]
            .set_dpi(Dpi::Single(200))
            .unwrap();
        let mut backend = backend(Some(state), Vec::new());

        let fake = flash_responder(mouse, g502_writable_flash(), false, None);
        backend.commit(&mut device, &mut node).unwrap();
        let log = fake.join().unwrap();

        assert_eq!(log.requests[0][2], 0x00, "woken first");
        assert_eq!(log.flash[0].1[3..5], [0xc8, 0x00]);
        assert!(verify_sector(&log.flash[0].1).is_ok());
        assert_eq!(
            backend.onboard.unwrap().profiles[0].bytes,
            log.flash[0].1,
            "the backend remembers what it wrote"
        );
        assert!(!device.is_dirty());
    }

    #[test]
    fn a_profile_switch_alone_is_committed() {
        let _serial = serial();
        let (mut node, mouse) = fake_node();
        let mut state = g502_stored();
        state.profiles[1].enabled = true;
        let mut device = device_from(&state);
        device.set_active_profile(1).unwrap();
        assert!(!device.is_dirty(), "switching marks nothing dirty");
        let mut backend = backend(Some(state), Vec::new());

        let fake = flash_responder(mouse, g502_writable_flash(), false, None);
        backend.commit(&mut device, &mut node).unwrap();
        let log = fake.join().unwrap();

        assert_eq!(functions_after_wake(&log), [0x03, 0x0c]);
        assert_eq!(backend.onboard.unwrap().running, 0x0002);
    }
}
