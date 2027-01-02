//! Tests that need real hardware, all `#[ignore]`d. Needs the dev udev rule.
//!
//! ```text
//! cargo test --test hardware -- --ignored --nocapture
//! ```

#![cfg(feature = "udev")]

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use libpipsqueak::descriptor::ReportDescriptor;
use libpipsqueak::driver::ProbeContext;
use libpipsqueak::driver::Unlisted;
use libpipsqueak::driver::aerox::{self, Aerox, AeroxDriver};
use libpipsqueak::driver::c18::{C18, Command, NUM_RESOLUTIONS, OP_SET_DPI_STAGE};
use libpipsqueak::driver::corsair_bragi::{self, CorsairBragi, CorsairBragiDriver};
use libpipsqueak::driver::corsair_nxp::{self, CorsairNxp, CorsairNxpDriver};
use libpipsqueak::driver::hidpp20::{
    DEVICE_INDEX_WIRED, DIRECTORY_SECTOR, FEATURE_ADJUSTABLE_DPI, FEATURE_COLOR_LED_EFFECTS,
    FEATURE_DEVICE_FW_VERSION, FEATURE_FEATURE_SET, FEATURE_ONBOARD_PROFILES, FEATURE_REPORT_RATE,
    FEATURE_ROOT, Hidpp20, Hidpp20Driver, Message, OnboardInfo, OnboardMode, ProfileHeader,
    ProfileLayout, parse_directory, patch_profile, profile_from_sector, verify_sector, write_crc,
};
use libpipsqueak::driver::keychron::{
    BaseInfo, Channel, DPI_MAX, DPI_STEP, Dialect, INFO_DPI_COUNT, Keychron, KeychronDriver,
    OP_GET_BASE_INFO, OP_GET_BUTTON, REPORT_RATES, Request, decode_button,
};
use libpipsqueak::driver::razer::{self, Exchange, Razer, RazerDriver};
use libpipsqueak::driver::receiver::{
    BOLT_PAIRING_INFO, BOLT_RECEIVERS, DEVICE_KIND_MOUSE, Pairing, REG_RECEIVER_INFO,
    paired_devices, read_long_register,
};
use libpipsqueak::enumerate::{HotplugEvent, Monitor, enumerate};
use libpipsqueak::hid::HID_MAX_DESCRIPTOR_SIZE;
use libpipsqueak::{
    ActionType, BusType, ButtonAction, Context, DeviceDb, DeviceType, Dpi, Driver, DriverRegistry,
    Error, HidrawDevice, SpecialAction,
};

/// Vendor and product of the development device.
const G502: (u16, u16) = (0x046d, 0xc08b);

/// G903 LIGHTSPEED w/ HERO on its cable. Not in any `.device` file here.
const G903_WIRED: (u16, u16) = (0x046d, 0xc091);

/// From sysfs: `syspath/device` is the HID device that owns the descriptor.
fn report_descriptor(syspath: &Path) -> Option<Vec<u8>> {
    std::fs::read(syspath.join("device/report_descriptor")).ok()
}

/// By the bytes, not through the parser: the tests asserting with this are
/// checking `is_hidpp_descriptor`, so it can't be the oracle. `06 00 ff`
/// (page 0xff00) with `85 10` (report 0x10), or Bluetooth LE's `06 43 ff`
/// with `85 11`. The boot-mouse node has neither.
fn speaks_hidpp(descriptor: &[u8]) -> bool {
    let has = |needle: &[u8]| descriptor.windows(needle.len()).any(|w| w == needle);
    (has(&[0x06, 0x00, 0xff]) && has(&[0x85, 0x10]))
        || (has(&[0x06, 0x43, 0xff]) && has(&[0x85, 0x11]))
}

/// Every USB node belonging to `vendor:product`, from sysfs, so the ones the
/// dev rule keeps closed are counted too.
fn nodes_for(vendor: u16, product: u16) -> Vec<PathBuf> {
    enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| usb_ids(&node.syspath) == Some((vendor, product)))
        .map(|node| node.devnode)
        .collect()
}

/// `None`, with a note, when the node exists but we may not open it: the dev
/// rule grants each mouse's config interface only. Any other error fails.
fn open_unless_denied(path: &Path) -> Option<HidrawDevice> {
    match HidrawDevice::open(path) {
        Ok(dev) => Some(dev),
        Err(Error::Io { ref source, .. })
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            println!(
                "// skipping {}: no permission, the dev rule opens the config interface only",
                path.display()
            );
            None
        }
        Err(err) => panic!("{}: {err}", path.display()),
    }
}

/// The one node for `vendor:product` that speaks HID++.
fn hidpp_node(vendor: u16, product: u16) -> Option<PathBuf> {
    enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .find(|node| {
            let Ok(dev) = HidrawDevice::open(&node.devnode) else {
                return false;
            };
            let info = dev.info();
            if (info.vendor, info.product) != (vendor, product) {
                return false;
            }
            report_descriptor(&node.syspath).is_some_and(|d| speaks_hidpp(&d))
        })
        .map(|node| node.devnode)
}

#[test]
#[ignore = "requires real hardware"]
fn enumerate_finds_nodes_and_they_are_sorted() {
    let nodes = enumerate().expect("enumerate failed");
    assert!(!nodes.is_empty(), "no hidraw nodes on this system");

    let paths: Vec<_> = nodes.iter().map(|n| &n.devnode).collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "enumerate must return a deterministic order");

    for node in &nodes {
        assert!(node.devnode.starts_with("/dev/"), "{:?}", node.devnode);
        assert!(node.syspath.starts_with("/sys/"), "{:?}", node.syspath);
    }
}

#[test]
#[ignore = "requires real hardware"]
fn every_node_reports_a_plausible_identity() {
    for node in enumerate().unwrap() {
        let Ok(dev) = HidrawDevice::open(&node.devnode) else {
            continue; // no permission for this one; not what we are testing
        };

        let info = dev.info();
        assert_eq!(dev.path(), node.devnode);
        assert!(
            matches!(
                info.bus,
                BusType::Usb | BusType::Bluetooth | BusType::Unknown
            ),
            "{:?}",
            info.bus
        );
        assert!(
            !info.name.is_empty(),
            "{} reported an empty HID name",
            node.devnode.display()
        );
        assert!(
            !info.name.contains('\0'),
            "{} name was not truncated at the NUL",
            node.devnode.display()
        );
        assert!(
            !info.phys.contains('\0'),
            "{} phys was not truncated at the NUL",
            node.devnode.display()
        );
    }
}

#[test]
#[ignore = "requires the G502"]
fn one_physical_mouse_presents_several_hidraw_nodes() {
    // The database can't tell these apart; only probing can.
    let nodes = nodes_for(G502.0, G502.1);
    assert!(
        nodes.len() > 1,
        "expected more than one node for the G502, found {nodes:?}"
    );
    println!("G502 nodes: {nodes:?}");
}

#[test]
#[ignore = "requires the G502"]
fn exactly_one_g502_node_declares_the_hidpp_collection() {
    let all = nodes_for(G502.0, G502.1);
    assert!(!all.is_empty(), "the G502 was not found");

    // From sysfs: opening would only ever find the one node the rule grants.
    let hidpp: Vec<_> = enumerate()
        .unwrap()
        .into_iter()
        .filter(|node| {
            usb_ids(&node.syspath) == Some(G502)
                && report_descriptor(&node.syspath).is_some_and(|d| speaks_hidpp(&d))
        })
        .map(|node| node.devnode)
        .collect();

    assert_eq!(
        hidpp.len(),
        1,
        "expected exactly one HID++ node out of {all:?}, got {hidpp:?}"
    );
    println!("HID++ node: {}", hidpp[0].display());
}

#[test]
#[ignore = "requires the G502"]
fn the_mouse_answers_a_hidpp_protocol_ping() {
    let _guard = hidpp_lock();
    let path = hidpp_node(G502.0, G502.1).expect("no HID++ node found for the G502");
    println!("pinging {}", path.display());

    // Root feature, getProtocolVersion, swid 0x0a. The last byte comes back
    // echoed, which marks a reply as ours.
    const PING: u8 = 0x5a;
    let request = [0x10u8, 0xff, 0x00, 0x1a, 0x00, 0x00, PING];

    // The read blocks, so it runs on a thread we can abandon.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = HidrawDevice::open(&path).and_then(|mut dev| {
            dev.write_output_report(&request)?;
            let mut buf = [0u8; 20];
            let n = dev.read_input_report(&mut buf)?;
            Ok(buf[..n].to_vec())
        });
        let _ = tx.send(result);
    });

    let reply = match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(reply)) => reply,
        Ok(Err(err)) => panic!("hidraw error: {err}"),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("no reply within 2s — wrong node, or the device is asleep")
        }
        // A panicking worker drops the sender, which shows up as Disconnected.
        // Don't report that as a timeout.
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("the worker thread panicked; its message is above")
        }
    };

    println!("reply: {reply:02x?}");

    // A G502 answers a short (0x10) ping with a long (0x11) report, so size the
    // read from the reply's report ID, never the request's.
    assert!(
        matches!(reply[0], 0x10 | 0x11),
        "unexpected report id: {reply:02x?}"
    );
    let expected_len = if reply[0] == 0x10 { 7 } else { 20 };
    assert_eq!(
        reply.len(),
        expected_len,
        "report {:#04x} should be {expected_len} bytes: {reply:02x?}",
        reply[0]
    );

    assert_eq!(reply[1], 0xff, "expected the wired device index");
    assert_ne!(
        reply[2], 0x8f,
        "device answered with a HID++ 1.0 error: {reply:02x?}"
    );
    assert_ne!(
        reply[2], 0xff,
        "device answered with a HID++ 2.0 error: {reply:02x?}"
    );
    assert_eq!(reply[2], 0x00, "reply should come from the root feature");
    assert_eq!(reply[3], 0x1a, "function and software id should be echoed");
    assert_eq!(reply[6], PING, "ping byte should be echoed back");

    let (major, minor) = (reply[4], reply[5]);
    println!("HID++ version {major}.{minor}");
    assert!(
        major >= 2,
        "expected HID++ 2.0 or later, got {major}.{minor}"
    );
}

#[test]
#[ignore = "requires real hardware"]
fn the_report_descriptor_filter_rejects_a_plain_mouse_interface() {
    // At least one node must fail the HID++ check, or the filter matches everything.
    let nodes = enumerate().unwrap();
    let descriptors: Vec<_> = nodes
        .iter()
        .filter_map(|n| report_descriptor(&n.syspath))
        .collect();

    assert!(!descriptors.is_empty(), "no descriptors readable");
    assert!(
        descriptors.iter().any(|d| !speaks_hidpp(d)),
        "every node claimed to speak HID++, which cannot be right"
    );
}

#[test]
#[ignore = "unplug and replug the mouse within 30s"]
fn the_monitor_sees_the_mouse_come_and_go() {
    fn saw(seen: &[(HotplugEvent, PathBuf)], kind: HotplugEvent) -> bool {
        seen.iter().any(|(k, _)| *k == kind)
    }

    let mut monitor = Monitor::new().expect("monitor should open");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut seen: Vec<(HotplugEvent, PathBuf)> = Vec::new();

    eprintln!("unplug the mouse, then plug it back in...");
    while std::time::Instant::now() < deadline {
        while let Some((kind, node)) = monitor.poll_event() {
            eprintln!("{kind:?} {}", node.devnode.display());
            seen.push((kind, node.devnode));
        }

        // Stop when both kinds have arrived, not on a count: one unplug gives
        // several Removed events.
        if saw(&seen, HotplugEvent::Removed) && saw(&seen, HotplugEvent::Added) {
            break;
        }

        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(
        !seen.is_empty(),
        "no hotplug events in 30s — did you unplug it?"
    );
    assert!(
        saw(&seen, HotplugEvent::Removed),
        "expected a Removed event, got {seen:?}"
    );
    assert!(
        saw(&seen, HotplugEvent::Added),
        "expected an Added event, got {seen:?}"
    );

    // Node numbers can change across a replug, so they aren't asserted.
    eprintln!("{} events total", seen.len());
    assert!(
        seen.iter().any(|(k, _)| *k == HotplugEvent::Added),
        "expected an Added event, got {seen:?}"
    );
}
// =========================================================== Hidpp20 ======
//
// Vectors captured from a wired G502 HERO.

/// Found by descriptor, not name: this mouse has been `hidraw1` and `hidraw4`.
fn g502_hidpp_device() -> HidrawDevice {
    let path = hidpp_node(G502.0, G502.1).expect("no HID++ node found for the G502");
    HidrawDevice::open(&path).expect("data/udev/70-pipsqueak-dev.rules should grant access")
}

#[test]
#[ignore = "requires the G502"]
fn request_round_trips_the_protocol_version() {
    let _guard = hidpp_lock();
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    // The ping byte proves the reply is ours, not a stray notification.
    const PING: u8 = 0x5a;
    let request = Message::short(DEVICE_INDEX_WIRED, 0x00, 1, &[0x00, 0x00, PING]).unwrap();

    let reply = hidpp
        .request(&request)
        .expect("the G502 answers a protocol ping");

    assert!(!reply.is_error(), "got an error reply: {reply:02x?}");
    assert_eq!(reply.device_index, DEVICE_INDEX_WIRED);
    assert_eq!(reply.feature_index, 0x00, "from the root feature");
    // `request` stamps a fresh software ID on the way out, so the reply
    // carries that, not the 0x0a `Message::short` packed.
    assert_eq!(reply.function & 0xf0, 0x10, "function 1 echoed");
    assert_ne!(
        reply.function & 0x0f,
        0,
        "a software ID, not a notification's 0"
    );
    assert_eq!(reply.params[2], PING, "our ping byte, echoed");

    let (major, minor) = (reply.params[0], reply.params[1]);
    println!("HID++ {major}.{minor}");
    assert!(
        major >= 2,
        "expected HID++ 2.0 or later, got {major}.{minor}"
    );
}

#[test]
#[ignore = "requires the G502"]
fn request_accepts_a_long_reply_to_a_short_request() {
    let _guard = hidpp_lock();
    // A 7-byte request always gets a 20-byte reply here.
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    let request = Message::short(DEVICE_INDEX_WIRED, 0x00, 1, &[0, 0, 0x5a]).unwrap();
    assert_eq!(request.params.len(), 3);

    let reply = hidpp.request(&request).unwrap();

    println!(
        "sent {:#04x}, got {:#04x}",
        request.report_id, reply.report_id
    );
    assert_eq!(
        reply.params.len(),
        Message::param_len(reply.report_id).unwrap(),
        "the reply's params must match its own report id"
    );
}

#[test]
#[ignore = "requires the G502"]
fn request_surfaces_a_device_error_rather_than_timing_out() {
    let _guard = hidpp_lock();
    // Function 0x0f doesn't exist on the root feature. The device answers
    //     11 ff ff 00 fa 07 ...
    // byte 2 error marker, 3 failed feature index, 4 failed function|swid,
    // 5 error code 7 (invalid function id). The swid sits in params[0], not in
    // `function`, so a matcher that misses this waits for a timeout instead.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut dev = g502_hidpp_device();
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        let request = Message::short(DEVICE_INDEX_WIRED, 0x00, 0x0f, &[]).unwrap();
        let _ = tx.send(hidpp.request(&request).map_err(|err| err.to_string()));
    });

    match rx.recv_timeout(Duration::from_secs(5)) {
        // Flip these two arms if `request` returns `Ok` with `is_error()` instead of `Err`.
        Ok(Ok(reply)) => panic!("expected an error, got {reply:02x?}"),
        Ok(Err(message)) => println!("rejected as: {message}"),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("blocked for 5s on an error the device sent immediately")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("the worker thread panicked; its message is above")
        }
    }
}

#[test]
#[ignore = "requires the G502"]
fn feature_index_resolves_the_features_this_mouse_implements() {
    let _guard = hidpp_lock();
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    // Indices move with firmware, so only non-zero is asserted. This G502 gave:
    //   FeatureSet 1, FwVersion 3, AdjustableDpi 10, ReportRate 11,
    //   ColorLedEffects 2, OnboardProfiles 12.
    for (feature, name) in [
        (FEATURE_FEATURE_SET, "FeatureSet"),
        (FEATURE_DEVICE_FW_VERSION, "DeviceFwVersion"),
        (FEATURE_ADJUSTABLE_DPI, "AdjustableDpi"),
        (FEATURE_REPORT_RATE, "ReportRate"),
        (FEATURE_COLOR_LED_EFFECTS, "ColorLedEffects"),
        (FEATURE_ONBOARD_PROFILES, "OnboardProfiles"),
    ] {
        let index = hidpp
            .feature_index(feature)
            .unwrap_or_else(|err| panic!("{name} ({feature:#06x}) lookup failed: {err}"))
            .unwrap_or_else(|| panic!("{name} ({feature:#06x}) should be implemented"));

        println!("{name:18} {feature:#06x} -> index {index}");
        assert_ne!(index, 0, "{name}: index 0 means not implemented");
    }
}

#[test]
#[ignore = "requires the G502"]
fn feature_index_is_none_for_a_feature_the_device_lacks() {
    let _guard = hidpp_lock();
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    // Both answer `11 ff 00 0a 00 00 00`: index 0, not implemented. 0x1b04 is
    // real but missing here; 0xdead isn't a feature. Neither is an error.
    for feature in [0x1b04u16, 0x0020, 0xdead] {
        assert_eq!(
            hidpp.feature_index(feature).unwrap(),
            None,
            "{feature:#06x} should resolve to None, not an error"
        );
    }
}

#[test]
#[ignore = "requires the G502"]
fn the_root_feature_resolves_to_index_zero() {
    let _guard = hidpp_lock();
    // getFeature(0x0000) answers index 0 version 1; a missing feature answers
    // index 0 version 0. So `feature_index` short-circuits the root feature
    // instead of asking.
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    assert_eq!(hidpp.feature_index(FEATURE_ROOT).unwrap(), Some(0));
}

#[test]
#[ignore = "requires the G502"]
fn request_fails_rather_than_hanging_on_a_node_that_never_answers() {
    let _guard = hidpp_lock();
    // The other node is the boot mouse: no report IDs, so no 0x10. write(2)
    // still succeeds and nothing ever answers. This forces the timeout, and it's
    // how probe rejects the wrong node.
    let hidpp = hidpp_node(G502.0, G502.1).expect("no HID++ node found");
    let plain = nodes_for(G502.0, G502.1)
        .into_iter()
        .find(|path| *path != hidpp)
        .expect("the G502 should present a second, non-HID++ node");
    // Opened here, not on the thread: a refused open would otherwise come back
    // as "gave up" and pass.
    let Some(mut dev) = open_unless_denied(&plain) else {
        return;
    };

    println!("probing {} (expected to be silent)", plain.display());

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        let result = Message::short(DEVICE_INDEX_WIRED, 0x00, 1, &[0, 0, 0x5a])
            .and_then(|request| hidpp.request(&request));
        let _ = tx.send(result.map_err(|err| err.to_string()));
    });

    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Err(message)) => println!("gave up as: {message}"),
        Ok(Ok(reply)) => panic!("the boot-mouse interface should not speak HID++: {reply:02x?}"),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "`request` blocked for 5s — it needs a deadline, and \
             `HidrawDevice` needs a poll-based read to give it one"
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("the worker thread panicked; its message is above")
        }
    }
}

// ================================================= HID++ feature layer ======
//
// Captures for 0x2201 AdjustableDpi and 0x8060 ReportRate, run against every
// Logitech HID++ mouse reachable (the G502 wired, MX mice over Bluetooth, a
// dj child node, or a receiver slot). Each prints its exchanges as Rust literals to paste into the
// unit tests. Function numbers are literals on purpose: these pin the wire,
// not our constants.
//
// Every fd on a node sees every reply, so tests here hold `hidpp_lock`.

static HIDPP: Mutex<()> = Mutex::new(());

fn hidpp_lock() -> MutexGuard<'static, ()> {
    HIDPP.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Receivers speak HID++ 1.0 themselves; their paired mice are reached
/// through them, by slot.
const LOGITECH_RECEIVERS: [u16; 6] = [0xc52b, 0xc534, 0xc539, 0xc53f, 0xc547, 0xc548];

/// One mouse to talk to: a node, and the device index that reaches it there.
struct Target {
    slug: String,
    path: PathBuf,
    index: u8,
}

/// Every attached Logitech HID++ mouse. A mouse with its own node (wired,
/// Bluetooth, or a dj child) is used directly. A receiver's HID++ node is
/// asked about slots 1..=6, for kernels where `hid-logitech-dj` doesn't claim
/// it (Bolt `c548` on 7.3). With dj bound, a mouse can appear both ways.
fn hidpp_targets() -> Vec<Target> {
    let mut targets = Vec::new();
    for node in enumerate().expect("enumerate should work on a live system") {
        let Ok(mut dev) = HidrawDevice::open(&node.devnode) else {
            let id = report_descriptor(&node.syspath).filter(|d| speaks_hidpp(d));
            if id.is_some()
                && std::fs::read_to_string(node.syspath.join("device/uevent"))
                    .is_ok_and(|u| u.contains("0000046D"))
            {
                println!(
                    "// skipping {}: HID++ but no permission (udev rule?)",
                    node.devnode.display()
                );
            }
            continue;
        };
        let info = dev.info().clone();
        if info.vendor != 0x046d
            || !report_descriptor(&node.syspath).is_some_and(|d| speaks_hidpp(&d))
        {
            continue;
        }
        if LOGITECH_RECEIVERS.contains(&info.product) {
            for slot in 0x01..=0x06u8 {
                let result = wake(&mut dev, slot, &node.devnode);
                let mut hidpp = Hidpp20::new(&mut dev, slot);
                match result {
                    Ok(reply) => {
                        let (major, minor) = (reply.params[0], reply.params[1]);
                        let name = device_name(&mut hidpp)
                            .unwrap_or_else(|| format!("RECEIVER_{:04X}_SLOT{slot}", info.product));
                        println!(
                            "// {} slot {slot}: {name}, HID++ {major}.{minor}",
                            node.devnode.display()
                        );
                        targets.push(Target {
                            slug: slug(&name),
                            path: node.devnode.clone(),
                            index: slot,
                        });
                    }
                    // Empty, or paired but asleep: HID++ 1.0 error from the receiver.
                    Err(err) => println!("// {} slot {slot}: {err}", node.devnode.display()),
                }
            }
        } else {
            // A dj child of a Unifying receiver gets its own node, and stays
            // silent while the mouse sleeps. Skip it like an asleep slot.
            match reply_device_index(&mut dev) {
                Some(index) => targets.push(Target {
                    slug: slug(&info.name),
                    path: node.devnode,
                    index,
                }),
                None => println!(
                    "// {}: no answer to the ping; asleep?",
                    node.devnode.display()
                ),
            }
        }
    }
    targets
}

/// Whether the node's descriptor has `85 10`, the short HID++ report. By the
/// bytes, as `speaks_hidpp` is. A Bluetooth LE mouse has only `85 11`, and
/// drops a short report without an error. A descriptor that can't be read
/// counts as having it, as every node did before Bluetooth.
fn has_short_report(dev: &HidrawDevice) -> bool {
    match dev.report_descriptor() {
        Ok(d) => d.windows(2).any(|w| w == [0x85, 0x10]),
        Err(_) => true,
    }
}

/// `Hidpp20` on a node, long-only where the node has no short report.
fn hidpp_on(dev: &mut HidrawDevice, index: u8) -> Hidpp20<'_> {
    let long_only = !has_short_report(dev);
    let mut hidpp = Hidpp20::new(dev, index);
    hidpp.long_only = long_only;
    hidpp
}

/// Ping `index` until it answers. A Bolt mouse dozes after about 2 s idle
/// and then takes 520-570 ms over its first request (measured on the MX
/// Master 3S), past `REQUEST_TIMEOUT`; the ping after that takes ~15 ms.
/// A paired mouse with no radio link (receiver just plugged in, or asleep
/// long enough to drop it) gets HID++ 1.0 error 4, CONNECT_FAIL, at once;
/// give it a moment and retry.
fn wake(dev: &mut HidrawDevice, index: u8, path: &Path) -> libpipsqueak::Result<Message> {
    let mut hidpp = hidpp_on(dev, index);
    let ping = Message::short(index, 0x00, 1, &[0x00, 0x00, 0x5a]).unwrap();
    let mut result = hidpp.request(&ping);
    for _ in 0..2 {
        match result {
            Err(Error::Timeout { .. }) => {
                println!("// {} index {index}: timed out, retrying", path.display());
            }
            Err(Error::Hidpp10 { code: 4, .. }) => {
                println!(
                    "// {} index {index}: not linked yet, retrying",
                    path.display()
                );
                std::thread::sleep(Duration::from_millis(500));
            }
            _ => break,
        }
        result = hidpp.request(&ping);
    }
    result
}

/// Open a target and wake it, right before use. `hidpp_targets` pings
/// everything first, and by the time a loop reaches a Bolt mouse it may have
/// dozed off again.
fn open_awake(path: &Path, index: u8, slug: &str) -> HidrawDevice {
    let mut dev = HidrawDevice::open(path).expect("open");
    wake(&mut dev, index, path).unwrap_or_else(|err| panic!("{slug} stopped answering: {err}"));
    dev
}

/// 0x0005 DeviceName: function 0 is the length, function 1 a chunk from an
/// offset. Only to name receiver slots; `None` if the mouse lacks it.
fn device_name(hidpp: &mut Hidpp20) -> Option<String> {
    let index = hidpp.device_index;
    let f = hidpp.feature_index(0x0005).ok()??;
    let len = usize::from(
        hidpp
            .request(&Message::short(index, f, 0x00, &[]).ok()?)
            .ok()?
            .params[0],
    );
    let mut name = Vec::with_capacity(len);
    while name.len() < len {
        let chunk = hidpp
            .request(&Message::short(index, f, 0x01, &[name.len() as u8]).ok()?)
            .ok()?;
        let take = (len - name.len()).min(chunk.params.len());
        if take == 0 {
            break;
        }
        name.extend_from_slice(&chunk.params[..take]);
    }
    Some(String::from_utf8_lossy(&name).into_owned())
}

/// "Logitech G502 HERO Gaming Mouse" -> "G502_HERO", for constant names.
fn slug(name: &str) -> String {
    name.split_whitespace()
        .map(|w| w.to_ascii_uppercase())
        .filter(|w| !matches!(w.as_str(), "LOGITECH" | "GAMING" | "MOUSE"))
        .map(|w| {
            w.chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// `const NAME: [u8; N] = [0x.., ..];`, ready to paste.
fn literal(name: &str, bytes: &[u8]) -> String {
    let body: Vec<_> = bytes.iter().map(|b| format!("{b:#04x}")).collect();
    format!(
        "const {name}: [u8; {}] = [{}];",
        bytes.len(),
        body.join(", ")
    )
}

/// The device index this node's replies carry: `0xff` wired and over
/// Bluetooth, maybe a slot for a dj child. A raw ping, because `request`
/// drops a reply whose index differs from the one it sent.
fn reply_device_index(dev: &mut HidrawDevice) -> Option<u8> {
    const PING: u8 = 0x5a;
    let mut ping = vec![0x10, DEVICE_INDEX_WIRED, 0x00, 0x1a, 0x00, 0x00, PING];
    if !has_short_report(dev) {
        ping[0] = 0x11;
        ping.resize(20, 0);
    }
    dev.write_output_report(&ping).expect("write the ping");
    let mut buf = [0u8; 20];
    for _ in 0..1024 {
        let n = match dev.read_input_report_timeout(&mut buf, Duration::from_secs(2)) {
            Ok(n) => n,
            Err(Error::Timeout { .. }) => return None,
            Err(err) => panic!("reading the ping reply: {err}"),
        };
        let r = &buf[..n];
        if n >= 7 && matches!(r[0], 0x10 | 0x11) && r[2] == 0x00 && r[3] == 0x1a && r[6] == PING {
            return Some(r[1]);
        }
    }
    panic!("no ping reply among 1024 reports");
}

/// Send one exchange through `request` and print both sides as literals.
fn capture(hidpp: &mut Hidpp20, name: &str, feature: u8, function: u8, params: &[u8]) -> Message {
    let request = Message::short(hidpp.device_index, feature, function, params).unwrap();
    let reply = hidpp
        .request(&request)
        .unwrap_or_else(|err| panic!("{name}: {err}"));
    println!(
        "{}",
        literal(&format!("{name}_REQUEST"), &request.to_bytes())
    );
    println!("{}", literal(&format!("{name}_REPLY"), &reply.to_bytes()));
    reply
}

#[test]
#[ignore = "requires a Logitech HID++ mouse"]
fn capture_dpi_and_report_rate_from_every_hidpp_mouse() {
    let _guard = hidpp_lock();
    let targets = hidpp_targets();
    assert!(!targets.is_empty(), "no Logitech HID++ mouse reachable");

    for Target { slug, path, index } in targets {
        println!(
            "\n// ---- {slug} at {}, device index {index:#04x}",
            path.display()
        );
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);

        let dpi = hidpp.feature_index(FEATURE_ADJUSTABLE_DPI).unwrap();
        let rate = hidpp.feature_index(FEATURE_REPORT_RATE).unwrap();
        println!("// AdjustableDpi {dpi:?}, ReportRate {rate:?}");

        if let Some(f) = dpi {
            let count = capture(&mut hidpp, &format!("{slug}_SENSOR_COUNT"), f, 0x00, &[]);
            assert!(count.params[0] >= 1, "{slug}: no sensors");

            let list = capture(&mut hidpp, &format!("{slug}_DPI_LIST"), f, 0x01, &[0x00]);
            assert_eq!(list.params[0], 0x00, "{slug}: sensor index echoed");

            let current = capture(&mut hidpp, &format!("{slug}_SENSOR_DPI"), f, 0x02, &[0x00]);
            assert_eq!(current.params[0], 0x00, "{slug}: sensor index echoed");
            let now = u16::from_be_bytes([current.params[1], current.params[2]]);
            assert_ne!(now, 0, "{slug}: current DPI of 0");
        }
        if let Some(f) = rate {
            let list = capture(&mut hidpp, &format!("{slug}_RATE_LIST"), f, 0x00, &[]);
            assert_ne!(list.params[0], 0, "{slug}: no supported intervals");

            let now = capture(&mut hidpp, &format!("{slug}_RATE"), f, 0x01, &[]);
            let ms = now.params[0];
            assert!(
                ms >= 1 && list.params[0] & (1 << (ms - 1)) != 0,
                "{slug}: current interval {ms} ms isn't in its own list {:#010b}",
                list.params[0]
            );
        }
    }
}

#[test]
#[ignore = "requires a Logitech HID++ mouse"]
fn capture_device_name_and_kind_from_every_hidpp_mouse() {
    // 0x0005 DeviceName: what an unlisted mouse says it is.
    let _guard = hidpp_lock();
    let targets = hidpp_targets();
    assert!(!targets.is_empty(), "no Logitech HID++ mouse reachable");

    for Target { slug, path, index } in targets {
        println!(
            "\n// ---- {slug} at {}, device index {index:#04x}",
            path.display()
        );
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(0x0005).unwrap() else {
            println!("// no DeviceName");
            continue;
        };
        println!("// DeviceName at index {f:#04x}");
        let feature = capture(
            &mut hidpp,
            &format!("{slug}_GET_FEATURE_NAME"),
            0x00,
            0x00,
            &[0x00, 0x05],
        );
        assert_eq!(feature.params[0], f);
        let count = capture(&mut hidpp, &format!("{slug}_NAME_COUNT"), f, 0x00, &[]);
        let len = count.params[0];
        let mut offset = 0u8;
        while offset < len {
            capture(
                &mut hidpp,
                &format!("{slug}_NAME_AT_{offset}"),
                f,
                0x01,
                &[offset],
            );
            offset = offset.saturating_add(16);
        }
        let kind = capture(&mut hidpp, &format!("{slug}_KIND"), f, 0x02, &[]);
        println!("// kind {}", kind.params[0]);
    }
}

/// One HID++ 1.0 long register read (`0x83`) addressed to the receiver itself
/// (`0xff`), raw: `Message` only knows 2.0 function numbers. Returns the whole
/// reply, which is `11 ff 83 <reg> <sub> ...` or the error `10 ff 8f 83 <reg> <code> ..`.
fn receiver_register(dev: &mut HidrawDevice, register: u8, sub: u8) -> Vec<u8> {
    dev.write_output_report(&[0x10, 0xff, 0x83, register, sub, 0x00, 0x00])
        .expect("write the register read");
    let mut buf = [0u8; 20];
    for _ in 0..1024 {
        let n = dev
            .read_input_report_timeout(&mut buf, Duration::from_millis(500))
            .expect("no answer from the receiver");
        let r = &buf[..n];
        let ours = r.len() >= 5
            && r[1] == 0xff
            && ((r[2] == 0x83 && r[3] == register && r[4] == sub)
                || (r[2] == 0x8f && r[3] == 0x83 && r[4] == register));
        if ours {
            return r.to_vec();
        }
    }
    panic!("no register reply among 1024 reports");
}

/// Two ways to learn which mouse is in a slot, captured side by side:
///  - ask the receiver: register 0xB5 holds pairing info per slot. Bolt and
///    Unifying number the sub-registers differently, so both are tried.
///  - ask the mouse: 0x0003 DeviceFwVersion function 0, getDeviceInfo, which
///    lists the model's PIDs per transport.
///
/// The receiver works with the mouse asleep; the mouse works on any transport.
#[test]
#[ignore = "requires a Logitech receiver with a paired mouse"]
fn capture_what_identifies_the_mouse_in_each_receiver_slot() {
    let _guard = hidpp_lock();
    let receivers: Vec<_> = enumerate()
        .unwrap()
        .into_iter()
        .filter(|n| report_descriptor(&n.syspath).is_some_and(|d| speaks_hidpp(&d)))
        .filter_map(|n| HidrawDevice::open(&n.devnode).ok().map(|d| (n.devnode, d)))
        .filter(|(_, d)| {
            d.info().vendor == 0x046d && LOGITECH_RECEIVERS.contains(&d.info().product)
        })
        .collect();
    assert!(!receivers.is_empty(), "no Logitech receiver reachable");

    for (path, mut dev) in receivers {
        let pid = dev.info().product;
        println!("\n// ---- receiver {pid:04x} at {}", path.display());
        for slot in 1..=6u8 {
            let bolt = receiver_register(&mut dev, 0xb5, 0x50 + slot);
            let unifying = receiver_register(&mut dev, 0xb5, 0x20 + slot - 1);
            println!(
                "{}",
                literal(
                    &format!("R{pid:04X}_SLOT{slot}_B5_{:02X}", 0x50 + slot),
                    &bolt
                )
            );
            println!(
                "{}",
                literal(
                    &format!("R{pid:04X}_SLOT{slot}_B5_{:02X}", 0x20 + slot - 1),
                    &unifying
                )
            );
        }
    }

    for Target { slug, path, index } in hidpp_targets() {
        if index == DEVICE_INDEX_WIRED {
            continue;
        }
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(FEATURE_DEVICE_FW_VERSION).unwrap() else {
            println!("// {slug}: no 0x0003");
            continue;
        };
        println!("\n// ---- {slug}, slot {index}, 0x0003 at {f:#04x}");
        capture(&mut hidpp, &format!("{slug}_DEVICE_INFO"), f, 0x00, &[]);
    }
}

/// Decides whether 0x2201/0x8060 writes are enough or 0x8100 has to come
/// first. Read-only. 0x8100 function 2 is getOnboardMode: 1 onboard, 2 host.
#[test]
#[ignore = "requires a Logitech HID++ mouse"]
fn report_the_onboard_mode_of_every_hidpp_mouse() {
    let _guard = hidpp_lock();
    for Target { slug, path, index } in hidpp_targets() {
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(FEATURE_ONBOARD_PROFILES).unwrap() else {
            println!("{slug}: no OnboardProfiles, so 0x2201/0x8060 own the settings");
            continue;
        };
        let reply = capture(&mut hidpp, &format!("{slug}_ONBOARD_MODE"), f, 0x02, &[]);
        let mode = match reply.params[0] {
            1 => "onboard",
            2 => "host",
            _ => "unknown",
        };
        println!("{slug}: mode {:#04x} ({mode})", reply.params[0]);
    }
}

/// Writer: moves DPI to 800 (1600 if already there), reads back, restores.
/// Volatile RAM only, and restored even if the middle fails.
#[test]
#[ignore = "writes DPI to every Logitech HID++ mouse, then restores it"]
fn set_sensor_dpi_takes_effect_and_restores() {
    let _guard = hidpp_lock();
    for Target { slug, path, index } in hidpp_targets() {
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(FEATURE_ADJUSTABLE_DPI).unwrap() else {
            println!("{slug}: no AdjustableDpi");
            continue;
        };
        let get = |h: &mut Hidpp20| {
            let r = h
                .request(&Message::short(index, f, 0x02, &[0x00]).unwrap())
                .unwrap();
            u16::from_be_bytes([r.params[1], r.params[2]])
        };
        let original = get(&mut hidpp);
        let target: u16 = if original == 800 { 1600 } else { 800 };

        let set =
            Message::short(index, f, 0x03, &[0x00, (target >> 8) as u8, target as u8]).unwrap();
        let echoed = hidpp.request(&set);
        let read_back = get(&mut hidpp);

        let restore = Message::short(
            index,
            f,
            0x03,
            &[0x00, (original >> 8) as u8, original as u8],
        )
        .unwrap();
        hidpp.request(&restore).expect("restore the original DPI");
        assert_eq!(get(&mut hidpp), original, "{slug}: DPI not restored");

        // The G502 replies with zeroed params, not the echo the spec suggests,
        // so the read-back is the only proof. Printed, not asserted, per mouse.
        let echoed = echoed.unwrap_or_else(|err| panic!("{slug}: setSensorDpi refused: {err}"));
        println!(
            "{}",
            literal(&format!("{slug}_SET_DPI_REQUEST"), &set.to_bytes())
        );
        println!(
            "{}",
            literal(&format!("{slug}_SET_DPI_REPLY"), &echoed.to_bytes())
        );
        println!("{slug}: {original} -> {target}, read back {read_back}");
        assert_eq!(
            read_back, target,
            "{slug}: getSensorDpi didn't see the write"
        );
    }
}

/// Writer, and an experiment: the G502 may refuse 0x8060 writes in onboard
/// mode. Prints which; fails only if the original rate isn't restored.
#[test]
#[ignore = "writes the report rate to every Logitech HID++ mouse, then restores it"]
fn set_report_rate_in_the_current_mode() {
    let _guard = hidpp_lock();
    for Target { slug, path, index } in hidpp_targets() {
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(FEATURE_REPORT_RATE).unwrap() else {
            println!("{slug}: no ReportRate");
            continue;
        };
        let flags = hidpp
            .request(&Message::short(index, f, 0x00, &[]).unwrap())
            .unwrap()
            .params[0];
        let get = |h: &mut Hidpp20| {
            h.request(&Message::short(index, f, 0x01, &[]).unwrap())
                .unwrap()
                .params[0]
        };
        let original = get(&mut hidpp);
        let Some(target) = (1..=8u8).find(|&ms| ms != original && flags & (1 << (ms - 1)) != 0)
        else {
            println!("{slug}: only one supported interval ({flags:#010b})");
            continue;
        };

        let set = Message::short(index, f, 0x02, &[target]).unwrap();
        let outcome = hidpp.request(&set);
        let read_back = get(&mut hidpp);
        if read_back != original {
            hidpp
                .request(&Message::short(index, f, 0x02, &[original]).unwrap())
                .expect("restore the original rate");
        }
        assert_eq!(get(&mut hidpp), original, "{slug}: rate not restored");

        println!(
            "{}",
            literal(&format!("{slug}_SET_RATE_REQUEST"), &set.to_bytes())
        );
        match outcome {
            Ok(reply) => {
                println!(
                    "{}",
                    literal(&format!("{slug}_SET_RATE_REPLY"), &reply.to_bytes())
                );
                println!("{slug}: {original} ms -> {target} ms accepted, read back {read_back} ms");
            }
            Err(err) => println!("{slug}: {original} ms -> {target} ms refused: {err}"),
        }
    }
}

// ------------------------------------------------- Hidpp20 driver, G502 ---
//
// The driver end to end. Expected values are the captures above, decoded by
// hand: 100..=25600 by 50, rates 125/250/500/1000 Hz.

/// Raw `getSensorDpi(0)` through `request`, independent of the driver.
fn g502_raw_dpi(dev: &mut HidrawDevice) -> u16 {
    let mut hidpp = Hidpp20::new(dev, DEVICE_INDEX_WIRED);
    let f = hidpp
        .feature_index(FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .unwrap();
    let r = hidpp
        .request(&Message::short(DEVICE_INDEX_WIRED, f, 0x02, &[0x00]).unwrap())
        .unwrap();
    u16::from_be_bytes([r.params[1], r.params[2]])
}

#[test]
#[ignore = "requires the G502"]
fn hidpp20_methods_read_what_the_captures_show() {
    let _guard = hidpp_lock();
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    let features = hidpp.features().unwrap();
    let dpi = features.adjustable_dpi.expect("the G502 has 0x2201");
    let rate = features.report_rate.expect("the G502 has 0x8060");

    assert_eq!(hidpp.sensor_count(dpi).unwrap(), 1);
    assert_eq!(
        hidpp.sensor_dpi_list(dpi, 0).unwrap(),
        (100..=25600).step_by(50).collect::<Vec<u32>>()
    );
    let current = hidpp.sensor_dpi(dpi, 0).unwrap();
    assert_eq!(current.sensor, 0);
    assert_eq!(current.default, 1000);
    assert_eq!(hidpp.report_rates(rate).unwrap(), vec![125, 250, 500, 1000]);
    assert!([125, 250, 500, 1000].contains(&hidpp.report_rate(rate).unwrap()));
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver"]
fn hidpp20_methods_work_through_a_receiver_slot() {
    // Same methods, a receiver node, device index = slot. Captured: 0x2201 at
    // some index, no 0x8060, 200..=8000 by 50.
    let _guard = hidpp_lock();
    // Found by wpid in the pairing table, not by name: reading the name is
    // itself a string of HID++ requests that a dozing mouse can garble.
    let slot = wake_mx_master_3s();
    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, slot);

    let features = hidpp.features().unwrap();
    assert_eq!(features.report_rate, None, "the MX Master 3S has no 0x8060");
    let dpi = features
        .adjustable_dpi
        .expect("the MX Master 3S has 0x2201");

    assert_eq!(hidpp.sensor_count(dpi).unwrap(), 1);
    assert_eq!(
        hidpp.sensor_dpi_list(dpi, 0).unwrap(),
        (200..=8000).step_by(50).collect::<Vec<u32>>()
    );
    assert_eq!(hidpp.sensor_dpi(dpi, 0).unwrap().default, 1000);

    let state = hidpp.read_state(&features).unwrap();
    assert!(state.dpi.is_some());
    assert_eq!(state.report_rate, None);
    assert!(state.report_rates.is_empty());
}

#[test]
#[ignore = "requires the G502 in onboard mode"]
fn hidpp20_set_report_rate_is_refused_in_onboard_mode() {
    // Captured: `10 ff 0b 2a 02` answers error 2, INVALID_ARGUMENT, and the
    // rate doesn't move. If this starts passing a write, the mode changed.
    let _guard = hidpp_lock();
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    let rate = hidpp.feature_index(FEATURE_REPORT_RATE).unwrap().unwrap();
    let before = hidpp.report_rate(rate).unwrap();
    let target = if before == 500 { 1000 } else { 500 };

    let result = hidpp.set_report_rate(rate, target);
    if result.is_ok() {
        hidpp.set_report_rate(rate, before).expect("restore");
    }
    assert!(
        matches!(result, Err(Error::Hidpp { code: 2, .. })),
        "expected INVALID_ARGUMENT, got {result:?}"
    );
    assert_eq!(hidpp.report_rate(rate).unwrap(), before);
}

#[test]
#[ignore = "requires the G502"]
fn hidpp20_probe_claims_only_the_hidpp_node_and_reads_it() {
    let _guard = hidpp_lock();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db
        .find(BusType::Usb, G502.0, G502.1)
        .expect("a .device entry for the G502");

    let nodes = nodes_for(G502.0, G502.1);
    assert!(
        !nodes.is_empty(),
        "no hidraw node for the G502; is it plugged in?"
    );
    let mut claimed = Vec::new();
    for path in nodes {
        let Some(mut dev) = open_unless_denied(&path) else {
            continue;
        };
        match Hidpp20Driver.probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        }) {
            Ok(result) => claimed.push((path, result.device)),
            Err(err @ Error::ProbeFailed { .. }) => println!("{}: {err}", path.display()),
            Err(err) => panic!("{}: {err}", path.display()),
        }
    }
    assert_eq!(
        claimed.len(),
        1,
        "claimed {:?}",
        claimed.iter().map(|c| &c.0).collect::<Vec<_>>()
    );
    let (path, device) = claimed.pop().unwrap();
    assert_eq!(
        Some(path.clone()),
        hidpp_node(G502.0, G502.1),
        "claimed the wrong node"
    );

    let raw_dpi = g502_raw_dpi(&mut HidrawDevice::open(&path).unwrap());

    assert_eq!(device.name, "Logitech G502 Hero");
    assert_eq!(device.driver, "hidpp20");
    assert_eq!(device.devnode.as_deref(), Some(path.as_path()));
    assert_eq!(device.profiles.len(), 5, "one per directory entry");

    let profile = device.active_profile().expect("one is running");
    assert_eq!(profile.index, 0, "sector 1 is the running one");
    assert_eq!(profile.resolutions.len(), 5);
    let active = profile.resolutions.iter().find(|r| r.is_active).unwrap();
    assert_eq!(
        active.dpi,
        Dpi::Single(u32::from(raw_dpi)),
        "the slot it's on is what the sensor runs at"
    );
    assert_eq!(profile.resolutions[0].dpis.len(), 511);
    assert_eq!(profile.buttons.len(), 11);
    assert_eq!(profile.leds.len(), 2, "0x8070 is there, so LEDs are");
    assert_eq!(profile.report_rates, vec![125, 250, 500, 1000]);
    assert!(profile.report_rates.contains(&profile.report_rate));
}

/// The G502's running sector 1, as the first reselect run read it: DPI
/// 1200/2400/3200/6400 and an unused fifth slot, default 2400. The backstop
/// for `restore_g502_sector_1`, and what both G502 write tests insist on
/// finding before they write.
const G502_SECTOR_1_KNOWN_GOOD: [u8; 256] = [
    0x01, 0x01, 0x00, 0xb0, 0x04, 0x60, 0x09, 0x80, 0x0c, 0x00, 0x19, 0x00, 0x00, 0xff, 0xff, 0xff,
    0xff, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x80, 0x01, 0x00, 0x01, 0x80, 0x01, 0x00, 0x02, 0x80, 0x01, 0x00, 0x04, 0x80, 0x01, 0x00, 0x08,
    0x80, 0x01, 0x00, 0x10, 0x90, 0x07, 0xff, 0xff, 0x90, 0x04, 0xff, 0xff, 0x90, 0x03, 0xff, 0xff,
    0x90, 0x0a, 0xff, 0xff, 0x90, 0x02, 0xff, 0xff, 0x90, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x1f, 0x40, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x32, 0x9a,
];

#[test]
fn the_known_good_g502_sector_1_is_the_profile_its_tests_plan_on() {
    // No hardware: a typo in the backstop should fail here, not on restore.
    assert!(verify_sector(&G502_SECTOR_1_KNOWN_GOOD).is_ok());
    let header = ProfileHeader::parse(&G502_SECTOR_1_KNOWN_GOOD).unwrap();
    assert_eq!(header.dpis, [1200, 2400, 3200, 6400, 0]);
    assert_eq!(header.default_dpi, 1);
}

/// Panics before anything is written, printing what's there, unless the G502
/// is running sector 1 and it still holds the backstop.
fn assert_g502_sector_1_is_known_good(running: u16, current: &[u8]) {
    assert_eq!(running, 1, "sector 1 isn't running; refusing");
    if current != G502_SECTOR_1_KNOWN_GOOD {
        println!("{}", literal("G502_SECTOR_1_KNOWN_GOOD", current));
        panic!("the G502's sector 1 changed since its capture; update the backstop before writing");
    }
}

#[test]
#[ignore = "writes to the G502's flash: changes the running profile's active DPI, then puts it back"]
fn an_onboard_g502_commits_a_dpi_change_to_flash_and_puts_it_back() {
    // Stage 6. This used to assert Unsupported; with saving written it would
    // have saved the change and left it there.
    let _guard = hidpp_lock();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db.find(BusType::Usb, G502.0, G502.1).unwrap();
    let path = hidpp_node(G502.0, G502.1).expect("no HID++ node found for the G502");
    let mut dev = HidrawDevice::open(&path).unwrap();

    // Before anything is staged: the running sector, whole, CRC-valid and
    // still the backstop, so a restore that dies can be redone.
    let (f, size, running) = {
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        hidpp.wake().unwrap();
        let f = hidpp
            .feature_index(FEATURE_ONBOARD_PROFILES)
            .unwrap()
            .expect("0x8100");
        let size = hidpp.onboard_info(f).unwrap().sector_size;
        assert_eq!(
            hidpp.onboard_mode(f).unwrap(),
            OnboardMode::Onboard,
            "in host mode commit writes the sensor, not flash; refusing"
        );
        (f, size, hidpp.current_profile_sector(f).unwrap())
    };
    let read_running = |dev: &mut HidrawDevice| {
        Hidpp20::new(dev, DEVICE_INDEX_WIRED).read_sector(f, running, size)
    };
    let before = read_running(&mut dev)
        .expect("the running sector reads with a valid crc; refusing to write");
    assert_g502_sector_1_is_known_good(running, &before);

    let mut result = Hidpp20Driver
        .probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        })
        .expect("probe");
    let active = result
        .device
        .active_profile()
        .map(|p| p.index)
        .expect("the running profile is in the directory");
    // Still read-only. The restore commits the original back through
    // patch_profile, so the profile has to patch back to exactly what's
    // stored, unused slots and all.
    assert_eq!(
        patch_profile(&before, result.device.profile(active).unwrap()).unwrap(),
        before,
        "the probed profile patches back to the stored bytes; refusing"
    );
    let profile = result.device.profile_mut(active).unwrap();
    let slot = profile
        .resolutions
        .iter()
        .position(|r| r.is_active)
        .unwrap();
    assert!(
        !profile.resolutions[slot].is_disabled,
        "running on an unused slot; refusing"
    );
    // The stored value, not the sensor's: putting this back has to give
    // the stored bytes back exactly.
    let Dpi::Single(original) = profile.resolutions[slot].dpi else {
        panic!("the format keeps one value per slot");
    };
    let target = if original == 800 { 1600 } else { 800 };
    profile.resolutions[slot]
        .set_dpi(Dpi::Single(target))
        .unwrap();

    // Armed before the commit: a panic anywhere from here puts the sector
    // back, and reselects it so the sensor goes back too.
    let mut restore = RestoreSector {
        path,
        sector: running,
        bytes: before.clone(),
        done: false,
        backstop: "G502_SECTOR_1_KNOWN_GOOD: run restore_g502_sector_1",
        reselect: true,
    };
    result
        .backend
        .commit(&mut result.device, &mut dev)
        .expect("commit");

    let stored = read_running(&mut dev).expect("a valid crc after the write");
    assert_eq!(
        u32::from(ProfileHeader::parse(&stored).unwrap().dpis[slot]),
        target,
        "in flash"
    );
    assert_eq!(
        u32::from(g502_raw_dpi(&mut dev)),
        target,
        "and running at it now"
    );
    assert!(!result.device.is_dirty());

    // Put back through commit too, so the mouse reloads the profile and
    // the sensor goes back along with the flash.
    result.device.profile_mut(active).unwrap().resolutions[slot]
        .set_dpi(Dpi::Single(original))
        .unwrap();
    result
        .backend
        .commit(&mut result.device, &mut dev)
        .expect("commit the original back");
    assert_eq!(read_running(&mut dev).unwrap(), before, "byte for byte");
    // Only now: if the commit put back the wrong bytes, the guard fixes it.
    restore.done = true;
    assert_eq!(u32::from(g502_raw_dpi(&mut dev)), original);
}

#[test]
#[ignore = "writes to the G502's flash: changes slot 0 in running sector 1, reselects it, then puts both back"]
fn a_write_to_the_g502s_running_profile_reaches_the_sensor_by_itself() {
    // The G903's stage 5a, on the G502, with the same answers on first run:
    // the sensor took the new value at memoryWriteEnd, before any select, and
    // a reselect of the running sector after that kept value and slot. So
    // commit's reselect isn't needed on either mouse but does no harm. Slot 0
    // isn't the default (1), so a select that fell back to the default would
    // show. Not answered: whether a select reloads from flash (the write
    // already had).
    let _guard = hidpp_lock();
    let path = hidpp_node(G502.0, G502.1).expect("no HID++ node found for the G502");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    let f = hidpp
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .expect("0x8100");

    // Everything up to the write only reads.
    let info = hidpp.onboard_info(f).unwrap();
    assert_eq!(info, G502_ONBOARD, "the mouse this was planned against");
    let size = info.sector_size;
    assert_eq!(
        hidpp.onboard_mode(f).unwrap(),
        OnboardMode::Onboard,
        "in host mode flash isn't what's running; refusing"
    );
    let running = hidpp.current_profile_sector(f).unwrap();
    let directory = hidpp.read_sector(f, DIRECTORY_SECTOR, size).unwrap();
    let entry = parse_directory(&directory)
        .into_iter()
        .find(|e| e.sector == running)
        .expect("the running sector is in the directory, not a factory one");
    assert!(entry.enabled, "the running profile is enabled");
    let before = hidpp
        .read_sector(f, running, size)
        .expect("the running sector reads with a valid crc; refusing to write");
    assert_g502_sector_1_is_known_good(running, &before);
    let dpi_f = hidpp
        .feature_index(FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .unwrap();
    assert!(
        hidpp.sensor_dpi_list(dpi_f, 0).unwrap().contains(&800),
        "800 DPI is one the sensor offers"
    );
    let (live_before, slot_before) = running_at(&mut hidpp, f);

    // Slot 0 is bytes 3-4: 1200, b0 04. 800 is 20 03, so both bytes move.
    assert_eq!(before[3..5], [0xb0, 0x04]);
    let mut changed = before.clone();
    changed[3..5].copy_from_slice(&[0x20, 0x03]);
    write_crc(&mut changed).unwrap();

    hidpp.set_current_dpi_index(f, 0).unwrap();
    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (1200, 0),
        "on slot 0 before the write"
    );

    // Armed before the write: a panic anywhere from here puts the sector
    // back and reselects it.
    let mut restore = RestoreSector {
        path,
        sector: running,
        bytes: before.clone(),
        done: false,
        backstop: "G502_SECTOR_1_KNOWN_GOOD: run restore_g502_sector_1",
        reselect: true,
    };
    hidpp
        .write_sector(f, running, &changed)
        .expect("write the changed sector");

    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (800, 0),
        "the write alone reached the sensor"
    );

    // What commit sends after rewriting the running profile.
    hidpp.set_current_profile(f, running).unwrap();
    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (800, 0),
        "a reselect of the running sector keeps the slot"
    );

    assert_eq!(hidpp.current_profile_sector(f).unwrap(), running);
    assert_eq!(
        hidpp.read_sector(f, DIRECTORY_SECTOR, size).unwrap(),
        directory,
        "the directory didn't move"
    );

    // Done here, where a failure fails the test, not left to the guard.
    // write_sector reads back, so the bytes are proven when it returns.
    hidpp
        .write_sector(f, running, &before)
        .expect("put the running sector back");
    hidpp.set_current_profile(f, running).unwrap();
    restore.done = true;
    hidpp.set_current_dpi_index(f, slot_before).unwrap();
    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (live_before, slot_before),
        "running as it was"
    );
}

#[test]
#[ignore = "writes to the G502's flash: puts running sector 1 back to its known-good bytes"]
fn restore_g502_sector_1() {
    // The backstop for the G502 write tests. Doesn't check sector 1's
    // contents: it's run when they're wrong.
    let _guard = hidpp_lock();
    let path = hidpp_node(G502.0, G502.1).expect("no HID++ node found for the G502");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    let f = hidpp
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .expect("0x8100");
    assert_eq!(hidpp.onboard_info(f).unwrap(), G502_ONBOARD);
    assert_eq!(hidpp.onboard_mode(f).unwrap(), OnboardMode::Onboard);
    assert_eq!(hidpp.current_profile_sector(f).unwrap(), 1, "sector 1 runs");
    let directory = hidpp
        .read_sector(f, DIRECTORY_SECTOR, G502_ONBOARD.sector_size)
        .unwrap();
    assert!(
        parse_directory(&directory)
            .into_iter()
            .any(|e| e.sector == 1 && e.enabled),
        "sector 1 is enabled"
    );
    hidpp
        .write_sector(f, 1, &G502_SECTOR_1_KNOWN_GOOD)
        .expect("write the known-good bytes");
    hidpp.set_current_profile(f, 1).expect("reselect it");
    println!("sector 1 restored, read back and reselected");
}

#[test]
#[ignore = "requires the G502"]
fn an_unchanged_onboard_g502_commits_as_a_no_op() {
    let _guard = hidpp_lock();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db.find(BusType::Usb, G502.0, G502.1).unwrap();
    let mut dev = g502_hidpp_device();
    let mut result = Hidpp20Driver
        .probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        })
        .expect("probe");
    result
        .backend
        .commit(&mut result.device, &mut dev)
        .expect("nothing to save");
}

#[test]
#[ignore = "requires the G502"]
fn hidpp20_reload_drops_a_staged_change_and_rereads_flash() {
    // Onboard, so the profiles are what's stored; a live 0x2201 write (or a
    // DPI button press) doesn't reach flash and so doesn't show here. Stage a
    // change, reload: the Device must match a fresh read again.
    let _guard = hidpp_lock();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db.find(BusType::Usb, G502.0, G502.1).unwrap();
    let mut dev = g502_hidpp_device();
    let mut result = Hidpp20Driver
        .probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        })
        .expect("probe");
    let stored = result.device.profiles.clone();
    let res = result
        .device
        .profile_mut(0)
        .unwrap()
        .resolution_mut(0)
        .unwrap();
    let staged = if res.dpi == Dpi::Single(1200) {
        2400
    } else {
        1200
    };
    res.set_dpi(Dpi::Single(staged)).unwrap();
    assert!(result.device.is_dirty());

    result
        .backend
        .reload(&mut result.device, &mut dev)
        .expect("reload");

    assert!(!result.device.is_dirty(), "reload drops staged changes");
    // `Profile` has no `PartialEq`; its Debug output covers every field.
    assert_eq!(
        format!("{:?}", result.device.profiles),
        format!("{stored:?}"),
        "what flash holds, again"
    );
}

// ===================================================== Bolt receiver ======
//
// Set up as captured: an MX Master 3S in slot 1, slots 2-6 empty. The
// pairing tests work with the mouse asleep; the probe tests wake it first.

/// The Bolt receiver's HID++ node. It has four; only one declares report 0x10.
fn bolt_receiver_path() -> PathBuf {
    enumerate()
        .unwrap()
        .into_iter()
        .filter(|n| report_descriptor(&n.syspath).is_some_and(|d| speaks_hidpp(&d)))
        .find(|n| {
            HidrawDevice::open(&n.devnode).is_ok_and(|d| {
                d.info().vendor == 0x046d && BOLT_RECEIVERS.contains(&d.info().product)
            })
        })
        .map(|n| n.devnode)
        .expect("no Bolt receiver reachable (plugged in? udev rule?)")
}

/// The MX Master 3S's slot, awake. Its slot comes from the Bolt's pairing
/// table, which answers while it sleeps, and only that slot is pinged: a
/// full `hidpp_targets` scan takes long enough (other receivers, asleep
/// mice) for it to doze off again before the test starts.
fn wake_mx_master_3s() -> u8 {
    let path = bolt_receiver_path();
    let mut dev = HidrawDevice::open(&path).expect("open the Bolt");
    let slot = paired_devices(&mut dev)
        .expect("read the Bolt's pairings")
        .into_iter()
        .find(|p| p.wpid == 0xb034)
        .expect("no MX Master 3S paired to the Bolt")
        .slot;
    wake(&mut dev, slot, &path).unwrap_or_else(|err| {
        panic!("MX Master 3S in slot {slot} not answering ({err}); wiggle it")
    });
    slot
}

#[test]
#[ignore = "requires a Bolt receiver"]
fn read_long_register_returns_the_captured_pairing() {
    let _guard = hidpp_lock();
    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    let reply = read_long_register(&mut dev, REG_RECEIVER_INFO, BOLT_PAIRING_INFO + 1).unwrap();
    // Byte 5's high nibble is link state and has read 0x4_ and 0x0_ on the
    // same pairing, so only the kind nibble is pinned.
    assert_eq!(&reply[..5], &[0x11, 0xff, 0x83, 0xb5, 0x51]);
    assert_eq!(reply[5] & 0x0f, 0x02);
    assert_eq!(&reply[6..8], &[0x34, 0xb0]);
}

#[test]
#[ignore = "requires a Bolt receiver"]
fn read_long_register_returns_an_error_reply_rather_than_failing() {
    // The error is data for the caller to decode; `parse_bolt_pairing` turns
    // this one into "empty slot".
    let _guard = hidpp_lock();
    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    let reply = read_long_register(&mut dev, REG_RECEIVER_INFO, BOLT_PAIRING_INFO + 2).unwrap();
    assert_eq!(reply, [0x10, 0xff, 0x8f, 0x83, 0xb5, 0x08, 0x00]);
}

#[test]
#[ignore = "requires a Bolt receiver with an MX Master 3S in slot 1"]
fn paired_devices_lists_the_mx_master_3s_alone() {
    let _guard = hidpp_lock();
    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    assert_eq!(
        paired_devices(&mut dev).unwrap(),
        vec![Pairing {
            slot: 1,
            wpid: 0xb034,
            kind: DEVICE_KIND_MOUSE
        }]
    );
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver"]
fn hidpp20_probe_through_a_bolt_slot() {
    // Same driver, the receiver's node, slot 1. Wired probe would ask the
    // receiver itself (0xff) for 0x2201 and get nothing useful.
    let _guard = hidpp_lock();
    let slot = wake_mx_master_3s();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db
        .find(BusType::Usb, 0x046d, 0xb034)
        .expect("the wpid finds the MX Master 3S entry");
    let path = bolt_receiver_path();
    let mut dev = HidrawDevice::open(&path).unwrap();

    let result = Hidpp20Driver
        .probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: Some(slot),
        })
        .expect("probe");
    let device = result.device;
    assert_eq!(device.name, "Logitech MX Master 3S");
    assert_eq!(device.devnode.as_deref(), Some(path.as_path()));
    let profile = &device.profiles[0];
    assert_eq!(profile.resolutions[0].dpis.len(), 157, "200..=8000 by 50");
    assert!(profile.report_rates.is_empty(), "no 0x8060");
    assert_eq!(device.profiles.len(), 1, "no 0x8100: the synthetic one");
    assert!(profile.leds.is_empty());
    let actions: Vec<_> = profile.buttons.iter().map(|b| b.action.clone()).collect();
    assert_eq!(
        actions,
        [
            ButtonAction::Button(1),
            ButtonAction::Button(2),
            ButtonAction::Button(3),
            ButtonAction::Button(4),
            ButtonAction::Button(5),
            ButtonAction::Unknown, // gesture button: software's to define
            ButtonAction::Special(SpecialAction::RatchetModeSwitch),
        ],
        "0x1b04's seven physical controls, none remapped"
    );
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver"]
fn context_add_receiver_adds_the_mx_master_3s() {
    let _guard = hidpp_lock();
    wake_mx_master_3s();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let path = bolt_receiver_path();

    let added = ctx.add_receiver(&path).expect("add_receiver");
    assert_eq!(added.len(), 1, "one paired mouse");
    let device = ctx.devices()[added[0]].device();
    assert_eq!(device.name, "Logitech MX Master 3S");
    assert_eq!(device.devnode.as_deref(), Some(path.as_path()));
    // The mouse's wireless PID on the receiver's bus, not the receiver's c548.
    assert_eq!(
        (device.model.bus, device.model.vendor, device.model.product),
        (BusType::Usb, 0x046d, 0xb034)
    );
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver"]
fn a_receiver_device_commits_and_reloads_through_its_slot() {
    // DPI round trip through Context, so the backend's device_index is the
    // slot and not 0xff. Restores the DPI it found.
    let _guard = hidpp_lock();
    wake_mx_master_3s();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let added = ctx
        .add_receiver(bolt_receiver_path())
        .expect("add_receiver");
    let mouse = &mut ctx.devices_mut()[added[0]];

    let Dpi::Single(original) = mouse.device().profiles[0].resolutions[0].dpi else {
        panic!("one sensor, one DPI");
    };
    let target = if original == 800 { 1600 } else { 800 };
    let set = |mouse: &mut libpipsqueak::ManagedDevice, dpi: u32| {
        mouse
            .device_mut()
            .profile_mut(0)
            .unwrap()
            .resolution_mut(0)
            .unwrap()
            .set_dpi(Dpi::Single(dpi))
            .unwrap();
        mouse.commit()
    };

    let committed = set(mouse, target);
    let reloaded = mouse.reload();
    let seen = mouse.device().profiles[0].resolutions[0].dpi;
    set(mouse, original).expect("restore");

    committed.expect("commit");
    reloaded.expect("reload");
    assert_eq!(seen, Dpi::Single(target));
}

// ---------------------------------------------------- a dozing mouse ---
//
// The MX Master 3S dozes after about 2 s idle, and then takes 520-570 ms to
// answer, past REQUEST_TIMEOUT. These wake it, leave it alone for longer
// than that, and then do what the daemon would. Don't touch the mouse while
// they run: moving it keeps it awake and they pass without testing anything.

/// Comfortably past the ~2 s it takes the MX to doze.
const DOZE: Duration = Duration::from_secs(4);

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver; don't touch it"]
fn wake_brings_a_dozing_mx_master_3s_back() {
    let _guard = hidpp_lock();
    let slot = wake_mx_master_3s();
    std::thread::sleep(DOZE);

    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    let version = Hidpp20::new(&mut dev, slot).wake().expect("wake");
    assert_eq!(version, (4, 5), "the MX Master 3S speaks HID++ 4.5");
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver; don't touch it"]
fn add_receiver_finds_a_mx_master_3s_that_has_dozed_off() {
    // The bug: add_receiver skipped it, because the probe's first request
    // timed out.
    let _guard = hidpp_lock();
    wake_mx_master_3s();
    std::thread::sleep(DOZE);

    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let added = ctx
        .add_receiver(bolt_receiver_path())
        .expect("add_receiver");
    assert_eq!(added.len(), 1, "the MX was skipped as asleep");
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver, switched off"]
fn add_receiver_leaves_a_switched_off_mx_master_3s_waiting() {
    let _guard = hidpp_lock();
    let path = bolt_receiver_path();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let added = ctx.add_receiver(&path).expect("add_receiver");
    assert!(added.is_empty(), "it answered: switch it off first");

    let waiting = ctx.take_waiting();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0].path, path);
    assert!(waiting[0].slot.is_some(), "{waiting:?}");

    // Still off, so the retry says the same.
    let result = ctx.retry(&waiting[0]);
    assert!(matches!(result, Err(Error::NotLinked(_))), "{result:?}");
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver; don't touch it"]
fn a_dozing_receiver_device_still_commits_and_reloads() {
    // Someone changes the DPI in a settings app without moving the mouse.
    // commit and reload each start with the mouse asleep. Restores the DPI.
    let _guard = hidpp_lock();
    wake_mx_master_3s();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let added = ctx
        .add_receiver(bolt_receiver_path())
        .expect("add_receiver");
    let mouse = &mut ctx.devices_mut()[added[0]];

    let Dpi::Single(original) = mouse.device().profiles[0].resolutions[0].dpi else {
        panic!("one sensor, one DPI");
    };
    let target = if original == 800 { 1600 } else { 800 };
    let set = |mouse: &mut libpipsqueak::ManagedDevice, dpi: u32| {
        mouse
            .device_mut()
            .profile_mut(0)
            .unwrap()
            .resolution_mut(0)
            .unwrap()
            .set_dpi(Dpi::Single(dpi))
            .unwrap();
        mouse.commit()
    };

    std::thread::sleep(DOZE);
    let committed = set(mouse, target);
    std::thread::sleep(DOZE);
    let reloaded = mouse.reload();
    let seen = mouse.device().profiles[0].resolutions[0].dpi;

    // Restore awake: the cleanup shouldn't depend on the fix under test.
    wake_mx_master_3s();
    set(mouse, original).expect("restore");

    committed.expect("commit after a doze");
    reloaded.expect("reload after a doze");
    assert_eq!(seen, Dpi::Single(target));
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver"]
fn find_device_and_remove_devnode_on_a_real_receiver() {
    let _guard = hidpp_lock();
    wake_mx_master_3s();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let path = bolt_receiver_path();
    let added = ctx.add_receiver(&path).expect("add_receiver");

    assert_eq!(ctx.devices()[added[0]].slot(), Some(1));
    assert_eq!(ctx.find_device(&path, Some(1)), Some(added[0]));
    assert_eq!(ctx.find_device(&path, None), None);

    assert!(ctx.remove_devnode(&path));
    assert!(ctx.devices().is_empty());
}

#[test]
#[ignore = "requires an MX Master 3S on a Bolt receiver"]
fn probe_all_routes_the_bolt_to_add_receiver_once() {
    // Four Bolt nodes, one of them HID++. The mouse should come from that
    // one, at slot 1, and a second probe_all should add nothing.
    let _guard = hidpp_lock();
    wake_mx_master_3s();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    ctx.probe_all().expect("probe_all");

    let mice: Vec<_> = ctx
        .devices()
        .iter()
        .filter(|d| d.device().name == "Logitech MX Master 3S")
        .collect();
    assert_eq!(mice.len(), 1, "the MX once, from the HID++ node only");
    assert_eq!(mice[0].slot(), Some(1));
    assert_eq!(
        mice[0].device().devnode.as_deref(),
        Some(bolt_receiver_path().as_path())
    );

    let before = ctx.devices().len();
    assert_eq!(ctx.probe_all().expect("second probe_all"), 0);
    assert_eq!(ctx.devices().len(), before);
}

#[test]
#[ignore = "requires the G502"]
fn a_wired_device_has_no_slot_and_is_found_without_one() {
    let _guard = hidpp_lock();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let node = hidpp_node(G502.0, G502.1).expect("the G502's HID++ node; is it plugged in?");
    let index = ctx.add_hidraw(&node).expect("add_hidraw");

    assert_eq!(ctx.devices()[index].slot(), None);
    assert_eq!(ctx.find_device(&node, None), Some(index));
    assert_eq!(ctx.find_device(&node, Some(1)), None);
}

// ====================================================== Zelotes C-18 ======

/// The Zelotes C-18, a SOAI rebadge.
const C18: (u16, u16) = (0x12c9, 0x2003);

/// From sysfs, without opening the node, so it works before the udev rule.
fn usb_ids(syspath: &Path) -> Option<(u16, u16)> {
    let read = |name: &str| {
        std::fs::read_to_string(syspath.join("device/../..").join(name))
            .ok()
            .and_then(|text| u16::from_str_radix(text.trim(), 16).ok())
    };
    Some((read("idVendor")?, read("idProduct")?))
}

/// `06 00 ff` (vendor 0xFF00), `95 40` (count 64), `91 02` Output, `b1 02` Feature.
fn speaks_c18_config(descriptor: &[u8]) -> bool {
    let has = |needle: &[u8]| descriptor.windows(needle.len()).any(|w| w == needle);
    has(&[0x06, 0x00, 0xff]) && has(&[0x95, 0x40]) && has(&[0x91, 0x02]) && has(&[0xb1, 0x02])
}

/// Every C-18 node with its report descriptor, found without opening a node.
fn c18_descriptors() -> Vec<(PathBuf, Vec<u8>)> {
    enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| usb_ids(&node.syspath) == Some(C18))
        .filter_map(|node| report_descriptor(&node.syspath).map(|d| (node.devnode, d)))
        .collect()
}

#[test]
#[ignore = "requires the Zelotes C-18"]
fn the_c18_presents_three_nodes() {
    // Three interfaces, same bus/vid/pid, so probing has to pick.
    let nodes = c18_descriptors();

    assert!(
        !nodes.is_empty(),
        "no {:04x}:{:04x} nodes found — is the C-18 plugged in?",
        C18.0,
        C18.1
    );
    for (devnode, _) in &nodes {
        println!("{}", devnode.display());
    }
    assert_eq!(
        nodes.len(),
        3,
        "expected three nodes, found {}",
        nodes.len()
    );
}

#[test]
#[ignore = "requires the Zelotes C-18"]
fn exactly_one_c18_node_is_the_configuration_interface() {
    let nodes = c18_descriptors();
    assert!(!nodes.is_empty(), "the C-18 was not found");

    let config: Vec<&PathBuf> = nodes
        .iter()
        .filter(|(_, descriptor)| speaks_c18_config(descriptor))
        .map(|(devnode, _)| devnode)
        .collect();

    assert_eq!(
        config.len(),
        1,
        "expected one configuration interface, found {config:?}"
    );
    println!("config interface: {}", config[0].display());
}

#[test]
#[ignore = "requires the Zelotes C-18"]
fn the_c18_does_not_speak_hidpp() {
    // Why it needs its own driver: 64-byte reports with no report ID, where
    // HID++ needs 0x10 or 0x11.
    for (devnode, descriptor) in c18_descriptors() {
        assert!(
            !speaks_hidpp(&descriptor),
            "{} declares a HID++ collection",
            devnode.display()
        );
    }
}

#[test]
#[ignore = "requires the Zelotes C-18 and the udev rule"]
fn the_c18_configuration_interface_can_be_opened() {
    // Needs the udev rule, so a failure here means "install the rule".
    let (devnode, _) = c18_descriptors()
        .into_iter()
        .find(|(_, descriptor)| speaks_c18_config(descriptor))
        .expect("no C-18 configuration interface found");

    let dev = HidrawDevice::open(&devnode).unwrap_or_else(|err| {
        panic!(
            "cannot open {}: {err}\n  install the dev rule:\n    \
             sudo install -m 644 data/udev/70-pipsqueak-dev.rules /etc/udev/rules.d/\n    \
             sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=hidraw",
            devnode.display()
        )
    });

    let info = dev.info();
    println!(
        "{:04x}:{:04x} {:?} at {:?}",
        info.vendor, info.product, info.name, info.phys
    );

    assert_eq!((info.vendor, info.product), C18);
    assert_eq!(info.bus, BusType::Usb);
}

/// Found by descriptor, not name: this mouse has been `hidraw14` and `hidraw12`.
fn c18_config_device() -> HidrawDevice {
    let (devnode, _) = c18_descriptors()
        .into_iter()
        .find(|(_, descriptor)| speaks_c18_config(descriptor))
        .expect("no C-18 configuration interface found — is it plugged in?");

    HidrawDevice::open(&devnode).unwrap_or_else(|err| {
        panic!(
            "cannot open {}: {err}\n  install the dev rule:\n    \
             sudo install -m 644 data/udev/70-pipsqueak-dev.rules /etc/udev/rules.d/",
            devnode.display()
        )
    })
}

/// The C-18 probed through a `Context`, as the daemon does it.
fn probed_c18() -> (Context, usize) {
    let (devnode, _) = c18_descriptors()
        .into_iter()
        .find(|(_, descriptor)| speaks_c18_config(descriptor))
        .expect("no C-18 configuration interface found — is it plugged in?");
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let index = ctx.add_hidraw(&devnode).expect("add_hidraw");
    (ctx, index)
}

/// `KEY_A` from `<linux/input-event-codes.h>`.
const KEY_A: u32 = 30;

#[test]
#[ignore = "requires the Zelotes C-18 and the udev rule"]
fn every_c18_button_takes_a_key() {
    // The driver encodes keys; Piper can only bind one if ActionTypes says so.
    let (mut ctx, index) = probed_c18();
    let key = ActionType::Key as u32;

    for profile in &ctx.devices()[index].device().profiles {
        for button in &profile.buttons {
            assert!(
                button.action_types.contains(&key),
                "profile {} button {}: action types {:?}",
                profile.index,
                button.index,
                button.action_types
            );
        }
    }
    let button = ctx.devices_mut()[index]
        .device_mut()
        .profile_mut(0)
        .and_then(|p| p.button_mut(0))
        .unwrap();
    button
        .set_action(ButtonAction::Key(KEY_A))
        .expect("stage KEY_A on button 0");
}

#[test]
#[ignore = "requires the Zelotes C-18, and SETS profile 1 to 1000 Hz on DPI stage 1"]
fn a_c18_commit_clears_what_it_wrote() {
    // Probe's defaults are 1000 Hz and stage 1, so this rewrites them as the
    // driver already believes them to be.
    let (mut ctx, index) = probed_c18();
    let managed = &mut ctx.devices_mut()[index];
    managed
        .device_mut()
        .profile_mut(0)
        .unwrap()
        .set_report_rate(1000)
        .unwrap();
    assert!(managed.device().is_dirty());

    managed.commit().expect("commit");

    assert!(
        !managed.device().is_dirty(),
        "still dirty after a commit that went through"
    );
}

#[test]
#[ignore = "requires the Zelotes C-18, and CHANGES its active DPI stage"]
fn the_mouse_accepts_a_dpi_stage_transaction() {
    // Three 8-byte Feature reports, nothing else. No readback, so passing only
    // proves the writes were accepted (path, checksums, 1-based profiles).
    // Watch the cursor speed with --nocapture. Leaves the mouse on stage 3.
    let mut dev = c18_config_device();
    let mut c18 = C18::new(&mut dev);

    for stage in [1u8, NUM_RESOLUTIONS as u8, 3] {
        eprintln!("profile 1, DPI stage {stage} of {NUM_RESOLUTIONS}");

        c18.begin().expect("begin");
        c18.send_command(Command::new(OP_SET_DPI_STAGE, 1, stage))
            .unwrap_or_else(|err| panic!("set stage {stage}: {err}"));
        c18.select_and_commit(0).expect("select and commit");

        std::thread::sleep(Duration::from_millis(600));
    }
}

#[test]
#[ignore = "requires the Zelotes C-18"]
fn a_command_to_the_wrong_interface_is_rejected() {
    // Negative control: interfaces 0 and 1 have no 0xFF00 collection, so the
    // device stalls (upstream saw EPIPE). If every interface passed, the writes
    // above would be going nowhere.
    let wrong: Vec<PathBuf> = c18_descriptors()
        .into_iter()
        .filter(|(_, descriptor)| !speaks_c18_config(descriptor))
        .map(|(devnode, _)| devnode)
        .collect();

    assert_eq!(
        wrong.len(),
        2,
        "expected two non-config interfaces, found {wrong:?}"
    );

    for devnode in wrong {
        let Some(mut dev) = open_unless_denied(&devnode) else {
            continue;
        };

        let result = C18::new(&mut dev).begin();
        eprintln!("{}: {result:?}", devnode.display());

        assert!(
            result.is_err(),
            "{} accepted a C18 command but declares no config collection",
            devnode.display()
        );
    }
}

// ============================================== report descriptors ========

#[test]
#[ignore = "requires real hardware"]
fn the_report_descriptor_ioctl_agrees_with_sysfs() {
    // ioctl vs sysfs, two paths to the same bytes. Catches slicing by the whole
    // 4096-byte array, or by `size` after the call, or not setting `size` first.
    let mut checked = 0;

    for node in enumerate().expect("enumerate") {
        let Some(from_sysfs) = report_descriptor(&node.syspath) else {
            continue; // sysfs entry going away mid-scan
        };
        let Ok(dev) = HidrawDevice::open(&node.devnode) else {
            continue; // no permission for this one; not what we are testing
        };

        let from_ioctl = dev
            .report_descriptor()
            .unwrap_or_else(|err| panic!("{}: {err}", node.devnode.display()));

        assert_eq!(
            from_ioctl.len(),
            from_sysfs.len(),
            "{}: ioctl gave {} bytes, sysfs {}",
            node.devnode.display(),
            from_ioctl.len(),
            from_sysfs.len()
        );
        assert_eq!(
            from_ioctl,
            from_sysfs,
            "{} descriptors differ\n  ioctl: {:02x?}\n  sysfs: {:02x?}",
            node.devnode.display(),
            from_ioctl,
            from_sysfs
        );

        println!(
            "{}: {} bytes agree",
            node.devnode.display(),
            from_ioctl.len()
        );
        checked += 1;
    }

    assert!(
        checked >= 2,
        "only {checked} nodes were readable — install the dev rule, or this \
         proves very little"
    );
}

#[test]
#[ignore = "requires real hardware"]
fn descriptors_are_never_empty_and_fit_the_kernel_limit() {
    for node in enumerate().expect("enumerate") {
        let Ok(dev) = HidrawDevice::open(&node.devnode) else {
            continue;
        };

        let descriptor = dev.report_descriptor().expect("report_descriptor");

        // The kernel needs a descriptor to bind hid-generic at all.
        assert!(
            !descriptor.is_empty(),
            "{} returned an empty descriptor",
            node.devnode.display()
        );
        assert!(
            descriptor.len() <= HID_MAX_DESCRIPTOR_SIZE,
            "{} returned {} bytes, over the kernel's limit",
            node.devnode.display(),
            descriptor.len()
        );
    }
}

#[test]
#[ignore = "requires the Zelotes C-18"]
fn the_c18_config_interface_is_identifiable_through_the_ioctl() {
    // `speaks_c18` works from the ioctl (no syspath), so check it against the
    // bytes the driver actually sees.
    let dev = c18_config_device();
    let descriptor = dev.report_descriptor().expect("report_descriptor");

    println!("{} bytes: {:02x?}", descriptor.len(), descriptor);

    assert!(
        speaks_c18_config(&descriptor),
        "the config interface should satisfy the C18 predicate"
    );
    assert!(
        !speaks_hidpp(&descriptor),
        "the C-18 must not look like a HID++ device"
    );

    // The real walker against the naive byte search.
    assert!(
        C18::speaks_c18(&dev).expect("speaks_c18"),
        "C18::speaks_c18 disagrees with the byte search on the live descriptor"
    );
}

#[test]
#[ignore = "requires the G502"]
fn the_g502_hidpp_node_is_identifiable_through_the_ioctl() {
    // The same loop closed for `Hidpp20Driver::probe`.
    let dev = g502_hidpp_device();
    let descriptor = dev.report_descriptor().expect("report_descriptor");

    println!("{} bytes: {:02x?}", descriptor.len(), descriptor);

    assert!(
        speaks_hidpp(&descriptor),
        "the vendor node should satisfy the HID++ predicate"
    );
    assert!(
        !speaks_c18_config(&descriptor),
        "a HID++ device must not look like a C-18"
    );

    // This node also has 0xFF00, so only the report IDs separate it from the
    // C-18's config node. Catches `is_unnumbered` weakening into "no report 1".
    assert!(
        !C18::speaks_c18(&dev).expect("speaks_c18"),
        "C18::speaks_c18 claimed the G502's HID++ node"
    );

    let parsed = ReportDescriptor::parse(&descriptor).expect("parse");
    assert!(
        parsed.has_usage_page(0xff00) && parsed.has_report(0x10),
        "pages {:04x?} reports {:02x?}",
        parsed.usage_pages(),
        parsed.report_ids()
    );
}

// ============================================== Logitech MX Vertical ======

/// The child device's IDs behind a Unifying receiver. The receiver itself
/// (`046d:c52b`) has no device file, so it's skipped as `UnknownDevice`.
const MX_VERTICAL: (u16, u16) = (0x046d, 0x407b);

/// Which `device_index` comes back through `hid-logitech-dj`? Wired is `0xff`.
/// `is_reply_to` rejects a mismatched index, so a wrong guess looks like a
/// timeout. Doesn't use `request`: this decides what `request` must accept.
#[test]
#[ignore = "requires an MX Vertical on a Unifying receiver"]
fn the_mx_vertical_reveals_which_device_index_its_replies_carry() {
    let _guard = hidpp_lock();
    let path = hidpp_node(MX_VERTICAL.0, MX_VERTICAL.1)
        .expect("no HID++ node for 046d:407b — is the mouse paired and awake?");
    println!("pinging {}", path.display());

    // getProtocolVersion; the echoed last byte marks the reply as ours.
    const PING: u8 = 0x5a;
    let request = [0x10u8, DEVICE_INDEX_WIRED, 0x00, 0x1a, 0x00, 0x00, PING];

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = HidrawDevice::open(&path).and_then(|mut dev| {
            dev.write_output_report(&request)?;
            let mut buf = [0u8; 20];
            let n = dev.read_input_report(&mut buf)?;
            Ok(buf[..n].to_vec())
        });
        let _ = tx.send(result);
    });

    let reply = match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(reply)) => reply,
        Ok(Err(err)) => panic!("hidraw error: {err}"),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "no reply in 3s to a device_index of {DEVICE_INDEX_WIRED:#04x}. The dj driver \
             is not rewriting it, so HID++ has to go through the receiver node \
             (046d:c52b) with the mouse addressed at one of indices 1..=6"
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("the worker thread panicked; its message is above")
        }
    };

    println!("reply: {reply:02x?}");
    println!("  report id    {:#04x}", reply[0]);
    println!("  device index {:#04x}  <-- the answer", reply[1]);
    println!("  feature index{:#04x}", reply[2]);
    println!("  function     {:#04x}", reply[3]);

    assert!(
        matches!(reply[0], 0x10 | 0x11),
        "unexpected report id: {reply:02x?}"
    );

    // `request` sizes its read from the reply's report ID, so check it here too.
    let expected_len = if reply[0] == 0x10 { 7 } else { 20 };
    assert_eq!(reply.len(), expected_len, "report {:#04x}", reply[0]);

    assert_ne!(reply[2], 0x8f, "HID++ 1.0 error: {reply:02x?}");
    assert_ne!(reply[2], 0xff, "HID++ 2.0 error: {reply:02x?}");

    // The echoed ping byte is the only proof this answers *our* request.
    assert_eq!(
        reply[6], PING,
        "the ping byte was not echoed, so this is not our reply: {reply:02x?}"
    );

    // Either answer is fine; it decides whether probe needs receiver enumeration.
    assert!(
        reply[1] == DEVICE_INDEX_WIRED || (0x01..=0x06).contains(&reply[1]),
        "device index {:#04x} is neither wired nor a receiver slot: {reply:02x?}",
        reply[1]
    );
    if reply[1] == DEVICE_INDEX_WIRED {
        println!("\n=> dj rewrites the index; 0xff works and probe needs no receiver support");
    } else {
        println!(
            "\n=> paired at slot {:#04x}; probe must discover the index, and \
             `is_reply_to` must be given the real one",
            reply[1]
        );
    }
}

// ========================================================== Keychron ======
//
// The writers put back what they change, with the raw setters, even when an
// assertion fails. Close the configurator first, or its requests and ours share
// the node and confuse each other's replies.
//
// Every fd on the node sees every reply, and the driver doesn't drain its fd
// before a request, so two tests talking at once can take each other's. Each
// one holds `keychron_lock` for the whole test.

const M5_8K: (u16, u16) = (0x3434, 0xd048);

static KEYCHRON: Mutex<()> = Mutex::new(());

/// Bind it to `_lock`, not `_`: `_` drops it on the spot.
fn keychron_lock() -> MutexGuard<'static, ()> {
    // A failed test poisons it. The next one should still run.
    KEYCHRON.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Picks with the driver's own `speaks_keychron`, so every test below also
/// checks it against the real five nodes. Four of them share the vid/pid.
fn m5_8k_device() -> HidrawDevice {
    let path = enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .find(|node| {
            let Ok(dev) = HidrawDevice::open(&node.devnode) else {
                return false;
            };
            let info = dev.info();
            if (info.vendor, info.product) != M5_8K {
                return false;
            }
            match Keychron::speaks_keychron(&dev) {
                // EightK exactly: a OneK answer on an M5 is a detection bug.
                Ok(dialect) => {
                    println!("{}: {dialect:?}", node.devnode.display());
                    dialect == Some(Dialect::EightK)
                }
                // Printed, not panicked: a bad node shouldn't hide the right one.
                Err(err) => {
                    println!("{}: {err}", node.devnode.display());
                    false
                }
            }
        })
        .map(|node| node.devnode)
        .expect("no M5 8K config node (page 0xffc1, report 0xb3)");
    println!("config node: {}", path.display());
    HidrawDevice::open(&path).expect("data/udev/70-pipsqueak-dev.rules should grant access")
}

/// The live version of the unit test: of every node with the M5 8K's vid/pid,
/// `speaks_keychron` names exactly one, as 8K, and errors on none.
#[test]
#[ignore = "requires the M5 8K"]
fn keychron_speaks_keychron_claims_one_node() {
    let _lock = keychron_lock();
    let mut claimed = Vec::new();
    let mut seen = 0;
    for node in enumerate().expect("enumerate") {
        let Ok(dev) = HidrawDevice::open(&node.devnode) else {
            continue;
        };
        let info = dev.info();
        if (info.vendor, info.product) != M5_8K {
            continue;
        }
        seen += 1;
        let dialect = Keychron::speaks_keychron(&dev)
            .unwrap_or_else(|err| panic!("{}: {err}", node.devnode.display()));
        println!("{}: {dialect:?}", node.devnode.display());
        if let Some(found) = dialect {
            assert_eq!(found, Dialect::EightK, "{}", node.devnode.display());
            claimed.push(node.devnode);
        }
    }
    assert_eq!(seen, 5, "the M5 8K wired has five nodes");
    assert_eq!(claimed.len(), 1, "claimed {claimed:?}");
}

#[test]
#[ignore = "requires the M5 8K"]
fn keychron_descriptor_reads_back() {
    let _lock = keychron_lock();
    let mut dev = m5_8k_device();
    let desc = Keychron::new(&mut dev, Dialect::EightK)
        .descriptor()
        .expect("descriptor");
    println!("{desc:?}");

    assert_eq!((desc.vendor, desc.product), M5_8K);
    assert_eq!(desc.firmware, (1, 0, 4), "new firmware is news; recapture");
}

/// Settings move, so this checks shape, not values.
#[test]
#[ignore = "requires the M5 8K"]
fn keychron_base_info_reads_back() {
    let _lock = keychron_lock();
    let mut dev = m5_8k_device();
    let mut mouse = Keychron::new(&mut dev, Dialect::EightK);

    let raw = mouse
        .request(&Request::new(Channel::Long, OP_GET_BASE_INFO, &[]).unwrap())
        .expect("raw base info");
    println!("raw: {:02x?}", &raw[..53]);
    let info = BaseInfo::parse(&raw).expect("parse");
    println!("{info:?}");

    assert!(info.active_profile < 5);
    assert!(info.polling_wired < 6 && info.polling_wireless < 6);
    assert!(usize::from(info.active_dpi) < usize::from(raw[16]));
    for dpi in info.dpi {
        assert!((50..=26_000).contains(&dpi) && dpi % 50 == 0, "{dpi}");
    }
    assert!(
        (1..=3).contains(&info.lift_off),
        "only 1, 2 and 3 have been seen; got {}",
        info.lift_off
    );
    // Hypothesis from two captures: the polling byte's low nibble repeats the
    // active DPI index. A failure here is news, not a driver bug.
    assert_eq!(raw[2] & 0x0f, info.active_dpi, "low nibble vs active DPI");
}

/// Indices 0x00..=0x0f. The configurator only ever touched eight of them;
/// this shows what the rest answer, or that they don't.
#[test]
#[ignore = "requires the M5 8K"]
fn keychron_button_walk() {
    let _lock = keychron_lock();
    const SEEN: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x08, 0x09, 0x0a, 0x0b];
    let mut dev = m5_8k_device();
    let mut mouse = Keychron::new(&mut dev, Dialect::EightK);

    for index in 0x00..=0x0f {
        let request = Request::new(Channel::Long, OP_GET_BUTTON, &[index]).unwrap();
        match mouse.request(&request) {
            Ok(reply) => println!("{index:#04x}: {:02x?}", &reply[..8]),
            Err(err) => {
                println!("{index:#04x}: {err}");
                assert!(
                    !SEEN.contains(&index),
                    "{index:#04x} answered the configurator"
                );
            }
        }
    }
}

/// Base info, plus the stage count at `[16]`, which `BaseInfo` doesn't keep.
fn keychron_dpi(dev: &mut HidrawDevice) -> (BaseInfo, usize) {
    let raw = Keychron::new(dev, Dialect::EightK)
        .request(&Request::new(Channel::Long, OP_GET_BASE_INFO, &[]).unwrap())
        .expect("base info");
    let info = BaseInfo::parse(&raw).expect("parse");
    (info, usize::from(raw[INFO_DPI_COUNT]))
}

/// Sends the original table back when dropped, so a failed assertion doesn't
/// leave the mouse on test values. Owns the node so it outlives the panic.
struct RestoreDpi {
    dev: HidrawDevice,
    levels: Vec<u16>,
    active: u8,
}

impl Drop for RestoreDpi {
    fn drop(&mut self) {
        match Keychron::new(&mut self.dev, Dialect::EightK).set_dpi(&self.levels, self.active) {
            Ok(()) => println!("restored {:?}, active {}", self.levels, self.active),
            // Panicking while already unwinding aborts and hides the first failure.
            Err(err) => eprintln!(
                "RESTORE FAILED, set {:?} active {} by hand: {err}",
                self.levels, self.active
            ),
        }
    }
}

/// Moves one non-active stage by one step, reads it back, restores, reads
/// again.
#[test]
#[ignore = "requires the M5 8K; writes DPI, then restores it"]
fn keychron_set_dpi_round_trips() {
    let _lock = keychron_lock();
    let mut dev = m5_8k_device();
    let (before, count) = keychron_dpi(&mut dev);
    let original = before.dpi[..count].to_vec();
    let active = before.active_dpi;
    println!("before: {original:?}, active {active}");

    // Not the active stage, if there's another, so the cursor speed holds.
    let target = (0..count)
        .rev()
        .find(|&i| i != usize::from(active))
        .unwrap_or(0);
    let mut changed = original.clone();
    let step = DPI_STEP as u16;
    changed[target] = if u32::from(changed[target]) + DPI_STEP <= DPI_MAX {
        changed[target] + step
    } else {
        changed[target] - step
    };
    println!("sending: {changed:?}, active {active}");

    let mut guard = RestoreDpi {
        dev,
        levels: original.clone(),
        active,
    };
    Keychron::new(&mut guard.dev, Dialect::EightK)
        .set_dpi(&changed, active)
        .expect("set_dpi acked");

    let (after, after_count) = keychron_dpi(&mut guard.dev);
    println!("after:  {:?}, active {}", after.dpi, after.active_dpi);
    assert_eq!(after_count, count, "stage count");
    assert_eq!(&after.dpi[..count], changed.as_slice(), "levels");
    assert_eq!(after.active_dpi, active, "active stage");
    // We padded with copies of the last level; check they were stored as sent.
    for (slot, &dpi) in after.dpi.iter().enumerate().skip(count) {
        assert_eq!(dpi, changed[count - 1], "unused slot {slot}");
    }

    drop(guard);
    let (restored, restored_count) = keychron_dpi(&mut m5_8k_device());
    assert_eq!(restored_count, count, "stage count after restore");
    assert_eq!(
        &restored.dpi[..count],
        original.as_slice(),
        "levels after restore"
    );
    assert_eq!(restored.active_dpi, active, "active stage after restore");
}

/// The M5 8K's 2.4G dongle. Its config node is byte-identical to the wired one.
const ULTRA_LINK_8K: (u16, u16) = (0x3434, 0xd028);

/// Probes every node with the M5 8K's vid/pid, wired or through the Ultra-Link,
/// as the daemon will: one is claimed, the rest are `ProbeFailed`. Then checks
/// the claimed device against base info read separately. Read-only.
#[test]
#[ignore = "requires the M5 8K, by cable or through the Ultra-Link 8K"]
fn keychron_probe_claims_the_config_node_and_reads_it() {
    let _lock = keychron_lock();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let nodes = enumerate().expect("enumerate");
    let present = |id: (u16, u16)| {
        nodes.iter().any(|n| {
            HidrawDevice::open(&n.devnode).is_ok_and(|d| (d.info().vendor, d.info().product) == id)
        })
    };
    // Wired first: with both plugged in, the cable is the one under test.
    let (model, name) = [
        (M5_8K, "Keychron M5 8K"),
        (ULTRA_LINK_8K, "Keychron Ultra-Link 8K"),
    ]
    .into_iter()
    .find(|&(id, _)| present(id))
    .expect("neither the M5 8K nor the Ultra-Link 8K is connected");
    println!("probing {name} ({:04x}:{:04x})", model.0, model.1);
    let entry = db
        .find(BusType::Usb, model.0, model.1)
        .expect("a .device entry for it");

    let mut claimed = Vec::new();
    for node in nodes {
        let Ok(mut dev) = HidrawDevice::open(&node.devnode) else {
            continue;
        };
        if (dev.info().vendor, dev.info().product) != model {
            continue;
        }
        match KeychronDriver.probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        }) {
            Ok(result) => claimed.push((node.devnode, result.device)),
            Err(err @ Error::ProbeFailed { .. }) => println!("{}: {err}", node.devnode.display()),
            Err(err) => panic!("{}: {err}", node.devnode.display()),
        }
    }
    assert_eq!(
        claimed.len(),
        1,
        "claimed {:?}",
        claimed.iter().map(|c| &c.0).collect::<Vec<_>>()
    );
    let (path, device) = claimed.pop().unwrap();
    println!("claimed {}", path.display());

    let (info, count) = keychron_dpi(&mut HidrawDevice::open(&path).expect("reopen"));

    assert_eq!(device.name, name);
    assert_eq!(device.driver, "keychron");
    assert_eq!(device.devnode.as_deref(), Some(path.as_path()));
    assert_eq!(device.profiles.len(), 5);

    let active: Vec<_> = device.profiles.iter().filter(|p| p.is_active).collect();
    assert_eq!(active.len(), 1, "one active profile");
    let profile = active[0];
    assert_eq!(profile.index, u32::from(info.active_profile));
    assert_eq!(
        profile.report_rate,
        REPORT_RATES[usize::from(info.polling_wired)]
    );

    let dpis: Vec<u32> = profile.resolutions.iter().map(|r| r.dpi.x()).collect();
    let expected: Vec<u32> = info.dpi[..count].iter().map(|&d| u32::from(d)).collect();
    assert_eq!(dpis, expected, "resolutions vs base info");
    let active_res: Vec<u32> = profile
        .resolutions
        .iter()
        .filter(|r| r.is_active)
        .map(|r| r.index)
        .collect();
    assert_eq!(active_res, vec![u32::from(info.active_dpi)]);

    assert_eq!(
        profile.buttons.len(),
        9,
        "the Buttons= line in its .device file"
    );
    for button in &profile.buttons {
        println!("button {}: {:?}", button.index, button.action);
    }
}

// ------------------------------------------------- Keychron, through Context ---
//
// The path pipsqueakd takes: database, registry, `probe_all`, `ManagedDevice`.
// Cable or Ultra-Link, whichever is connected.
//
// Order matters, because the driver's fd keeps every reply it hasn't read:
//
//   1. find the node, read the originals raw, arm the restore
//   2. build the Context, stage, commit, reload, check the Device
//   3. check again with a raw read on a fresh fd
//
// A raw read before step 2 would leave its reply queued on the driver's fd,
// and `reload` would take that stale reply for its own. Checking raw as well
// as through `reload` means a bug in our read path can't hide one in commit,
// and restoring raw means a broken commit can't block its own cleanup.

fn keychron_context() -> Context {
    let mut ctx = Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    // probe_all reaches the Logitech mice and the Bolt's pairing table too.
    // Register reads carry no software ID, so without the lock a concurrent
    // receiver test can take this probe's replies for its own.
    let _guard = hidpp_lock();
    ctx.probe_all().expect("probe_all");
    ctx
}

/// The one device `probe_all` handed to the keychron driver.
fn claimed_keychron(ctx: &mut Context) -> &mut libpipsqueak::ManagedDevice {
    let mut found = ctx
        .devices_mut()
        .iter_mut()
        .filter(|d| d.device().driver == "keychron");
    let mouse = found
        .next()
        .expect("nothing claimed: no M5 8K or Ultra-Link, no access, or not registered");
    assert!(found.next().is_none(), "claimed more than one");
    mouse
}

/// The claimed config node. Its Context, and its fd, are gone on return.
fn keychron_path() -> PathBuf {
    let mut ctx = keychron_context();
    let path = claimed_keychron(&mut ctx)
        .device()
        .devnode
        .clone()
        .expect("a probed device has a node");
    println!("config node: {}", path.display());
    path
}

/// Fresh fd each time, so nothing queued elsewhere can answer for it.
fn raw<T>(path: &Path, f: impl FnOnce(&mut Keychron<'_>) -> libpipsqueak::Result<T>) -> T {
    let mut dev = HidrawDevice::open(path).expect("reopen the config node");
    f(&mut Keychron::new(&mut dev, Dialect::EightK)).expect("raw request")
}

fn raw_info(path: &Path) -> (BaseInfo, usize) {
    keychron_dpi(&mut HidrawDevice::open(path).expect("reopen the config node"))
}

/// Runs `restore` raw on a fresh fd when dropped. Declare it before the
/// Context, so it drops after, once the driver's fd is closed.
struct Restore<F: FnMut(&mut Keychron<'_>) -> libpipsqueak::Result<()>> {
    path: PathBuf,
    what: String,
    restore: F,
}

impl<F: FnMut(&mut Keychron<'_>) -> libpipsqueak::Result<()>> Drop for Restore<F> {
    fn drop(&mut self) {
        let result = HidrawDevice::open(&self.path)
            .and_then(|mut dev| (self.restore)(&mut Keychron::new(&mut dev, Dialect::EightK)));
        match result {
            Ok(()) => println!("restored {}", self.what),
            // Panicking while already unwinding aborts and hides the first failure.
            Err(err) => eprintln!("RESTORE FAILED, put back {} by hand: {err}", self.what),
        }
    }
}

/// The original DPI table, for restoring.
fn dpi_restore(path: &Path) -> Restore<impl FnMut(&mut Keychron<'_>) -> libpipsqueak::Result<()>> {
    let (info, count) = raw_info(path);
    let levels = info.dpi[..count].to_vec();
    let active = info.active_dpi;
    println!("before: {levels:?}, active {active}");
    Restore {
        path: path.to_owned(),
        what: format!("DPI {levels:?}, active {active}"),
        restore: move |m| m.set_dpi(&levels, active),
    }
}

/// The registry knows the driver, and `probe_all` skips the four nodes that
/// aren't the config node instead of failing on them. Read-only.
#[test]
#[ignore = "requires the M5 8K, by cable or through the Ultra-Link 8K"]
fn keychron_probe_all_claims_exactly_one_device() {
    let _lock = keychron_lock();
    let mut ctx = keychron_context();
    let mouse = claimed_keychron(&mut ctx);
    let device = mouse.device();
    println!("{} on {:?}", device.name, device.devnode);

    assert!(
        ["Keychron M5 8K", "Keychron Ultra-Link 8K"].contains(&device.name.as_str()),
        "{}",
        device.name
    );
    assert_eq!(device.profiles.len(), 5);
    assert_eq!(device.profiles.iter().filter(|p| p.is_active).count(), 1);
    assert!(!device.is_dirty(), "a fresh probe has nothing staged");
}

/// 1000 and 500 Hz are both harmless for a moment, and one of them differs
/// from whatever the mouse is on.
#[test]
#[ignore = "requires the M5 8K; writes the report rate, then restores it"]
fn keychron_commit_writes_the_report_rate() {
    let _lock = keychron_lock();
    let path = keychron_path();
    let (info, _) = raw_info(&path);
    let before_index = info.polling_wired;
    let before = REPORT_RATES[usize::from(before_index)];
    let after = if before == 1000 { 500 } else { 1000 };
    println!("{before} Hz -> {after} Hz");
    let _restore = Restore {
        path: path.clone(),
        what: format!("{before} Hz"),
        restore: move |m| m.set_report_rate(before_index),
    };

    let mut ctx = keychron_context();
    let mouse = claimed_keychron(&mut ctx);
    let index = mouse.device().active_profile().expect("one active").index;
    mouse
        .device_mut()
        .profile_mut(index)
        .unwrap()
        .set_report_rate(after)
        .expect("stage");
    mouse.commit().expect("commit");
    assert!(!mouse.device().is_dirty(), "commit clears what it wrote");

    mouse.reload().expect("reload");
    assert_eq!(
        mouse.device().active_profile().unwrap().report_rate,
        after,
        "after reload"
    );

    // Over the Ultra-Link nobody has checked which polling byte moves.
    // A failure here through the dongle is news, not necessarily a bug.
    let (info, _) = raw_info(&path);
    println!(
        "raw: wired {} wireless {}",
        info.polling_wired, info.polling_wireless
    );
    assert_eq!(
        REPORT_RATES[usize::from(info.polling_wired)],
        after,
        "raw base info"
    );
}

/// One non-active stage moves by one step, so the cursor speed holds. The
/// whole table goes out; the other stages must come back unchanged.
#[test]
#[ignore = "requires the M5 8K; writes DPI, then restores it"]
fn keychron_commit_writes_one_dpi_stage() {
    let _lock = keychron_lock();
    let path = keychron_path();
    let _restore = dpi_restore(&path);
    let (info, count) = raw_info(&path);
    let mut expected = info.dpi[..count].to_vec();
    let target = (0..count)
        .rev()
        .find(|&i| i != usize::from(info.active_dpi))
        .unwrap_or(0);
    expected[target] = if u32::from(expected[target]) + DPI_STEP <= DPI_MAX {
        expected[target] + 50
    } else {
        expected[target] - 50
    };
    println!("stage {target} -> {}", expected[target]);

    let mut ctx = keychron_context();
    let mouse = claimed_keychron(&mut ctx);
    let index = mouse.device().active_profile().expect("one active").index;
    mouse
        .device_mut()
        .profile_mut(index)
        .unwrap()
        .resolution_mut(target as u32)
        .unwrap()
        .set_dpi(Dpi::Single(u32::from(expected[target])))
        .expect("stage");
    mouse.commit().expect("commit");

    mouse.reload().expect("reload");
    let dpis: Vec<u32> = mouse
        .device()
        .active_profile()
        .unwrap()
        .resolutions
        .iter()
        .map(|r| r.dpi.x())
        .collect();
    assert_eq!(
        dpis,
        expected.iter().map(|&d| u32::from(d)).collect::<Vec<_>>(),
        "after reload"
    );

    let (after, after_count) = raw_info(&path);
    assert_eq!(after_count, count, "stage count");
    assert_eq!(&after.dpi[..count], expected.as_slice(), "raw levels");
    assert_eq!(after.active_dpi, info.active_dpi, "active stage");
}

/// `set_active_resolution` dirties the profile and no resolution, so only
/// commit's comparison against the cached base info notices it.
#[test]
#[ignore = "requires the M5 8K; moves the active DPI stage, then restores it"]
fn keychron_commit_moves_the_active_dpi_stage() {
    let _lock = keychron_lock();
    let path = keychron_path();
    let (info, count) = raw_info(&path);
    if count < 2 {
        println!("one DPI stage, nowhere to move; skipped");
        return;
    }
    let _restore = dpi_restore(&path);
    let target = (usize::from(info.active_dpi) + 1) % count;
    println!("active stage {} -> {target}", info.active_dpi);

    let mut ctx = keychron_context();
    let mouse = claimed_keychron(&mut ctx);
    let index = mouse.device().active_profile().expect("one active").index;
    let profile = mouse.device_mut().profile_mut(index).unwrap();
    profile.set_active_resolution(target as u32).expect("stage");
    assert!(
        profile.resolutions.iter().all(|r| !r.is_dirty),
        "the case under test: no resolution is dirty"
    );
    mouse.commit().expect("commit");

    mouse.reload().expect("reload");
    let active: Vec<u32> = mouse
        .device()
        .active_profile()
        .unwrap()
        .resolutions
        .iter()
        .filter(|r| r.is_active)
        .map(|r| r.index)
        .collect();
    assert_eq!(active, vec![target as u32], "after reload");

    let (after, _) = raw_info(&path);
    assert_eq!(usize::from(after.active_dpi), target, "raw active stage");
    assert_eq!(after.dpi[..count], info.dpi[..count], "levels untouched");
}

/// Device button 3 is the back side button: the fourth entry of `Buttons=`,
/// wire slot `0x03`. Change one and the other has to follow, or commit remaps
/// one button and the restore puts back another. Swapped between Back and
/// Forward, so it's still a sensible button for the moment it's wrong.
#[test]
#[ignore = "requires the M5 8K; remaps the back button, then restores it"]
fn keychron_commit_writes_a_button() {
    const BUTTON: u32 = 3;
    const SLOT: u8 = 0x03;
    let _lock = keychron_lock();
    let path = keychron_path();
    let original = raw(&path, |m| m.button(SLOT));
    let new = if decode_button(SLOT, original) == ButtonAction::Button(5) {
        ButtonAction::Button(4)
    } else {
        ButtonAction::Button(5)
    };
    println!("slot {SLOT:#04x}: {original:?} -> {new:?}");
    let _restore = Restore {
        path: path.clone(),
        what: format!("slot {SLOT:#04x} as {original:?}"),
        restore: move |m| m.set_button(SLOT, original),
    };

    let mut ctx = keychron_context();
    let mouse = claimed_keychron(&mut ctx);
    let index = mouse.device().active_profile().expect("one active").index;
    mouse
        .device_mut()
        .profile_mut(index)
        .unwrap()
        .button_mut(BUTTON)
        .unwrap()
        .set_action(new.clone())
        .expect("stage");
    mouse.commit().expect("commit");

    mouse.reload().expect("reload");
    let button = mouse
        .device()
        .active_profile()
        .unwrap()
        .button(BUTTON)
        .unwrap();
    assert_eq!(button.action, new, "after reload");

    let after = raw(&path, |m| m.button(SLOT));
    println!("raw: {after:?}");
    assert_eq!(decode_button(SLOT, after), new, "raw readback");
}

/// Immediate, no commit. Visible: the mouse takes on the other profile's DPI
/// and rate until the restore.
#[test]
#[ignore = "requires the M5 8K; switches profile, then switches back"]
fn keychron_set_active_profile_switches_now() {
    let _lock = keychron_lock();
    let path = keychron_path();
    let (info, _) = raw_info(&path);
    let original = info.active_profile;
    let target = (original + 1) % 5;
    println!("profile {original} -> {target}");
    let _restore = Restore {
        path: path.clone(),
        what: format!("profile {original}"),
        restore: move |m| m.set_active_profile(original),
    };

    let mut ctx = keychron_context();
    let mouse = claimed_keychron(&mut ctx);
    mouse.set_active_profile(u32::from(target)).expect("switch");

    let device = mouse.device();
    let active = device.active_profile().expect("one active");
    assert_eq!(active.index, u32::from(target));
    assert!(
        !active.disabled && !active.resolutions.is_empty(),
        "the new one is read in"
    );
    assert!(
        device.profile(u32::from(original)).unwrap().disabled,
        "the old one is a placeholder now"
    );
    assert!(!device.is_dirty(), "nothing left to commit");

    let (after, _) = raw_info(&path);
    assert_eq!(after.active_profile, target, "raw active profile");
}

// ================================================================ Keychron M6 ======
//
// The 1K dialect: feature reports on page 0x8C. Everything here sends getters
// only, so nothing is written. Close the configurator first.

const M6: (u16, u16) = (0x3434, 0xd03f);

/// Page 0x8C and feature report 0x51. Page alone isn't enough: the M5 8K's
/// 2.4G bridge is also on 0x8C, with only B1/B2.
fn m6_config_node() -> HidrawDevice {
    let path = enumerate()
        .expect("enumerate")
        .into_iter()
        .find(|node| {
            let Ok(dev) = HidrawDevice::open(&node.devnode) else {
                return false;
            };
            (dev.info().vendor, dev.info().product) == M6
                && dev
                    .report_descriptor()
                    .and_then(|d| ReportDescriptor::parse(&d))
                    .is_ok_and(|d| d.has_usage_page(0x008c) && d.has_report(0x51))
        })
        .map(|node| node.devnode)
        .expect("no M6 config node (page 0x8c, feature report 0x51)");
    println!("config node: {}", path.display());
    HidrawDevice::open(&path).expect("data/udev/70-pipsqueak-dev.rules should grant access")
}

/// SET_FEATURE `[report, args..]` padded to `len`, then GET_FEATURE into a
/// buffer bigger than any report, so `n` is what the kernel really returns.
fn feature_round_trip(dev: &mut HidrawDevice, report: u8, len: usize, args: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; len + 1];
    out[0] = report;
    out[1..=args.len()].copy_from_slice(args);
    let written = dev.set_feature_report(&out).expect("SET_FEATURE");

    let mut buf = [0u8; 1100];
    buf[0] = report;
    let n = dev.get_feature_report(&mut buf).expect("GET_FEATURE");
    println!(
        "SET {report:02x} {:02x?}: wrote {written}; GET: {n} bytes {:02x?}",
        args,
        &buf[..n]
    );
    buf[..n].to_vec()
}

/// Step 0 of the 1K transport: what hidraw itself returns, which WebHID hid.
/// Lengths, whether GET right after SET carries the answer, and whether the
/// answer is still there on a second GET with no SET in between.
#[test]
#[ignore = "requires the M6"]
fn keychron_1k_feature_reports_answer_in_place() {
    let _lock = keychron_lock();
    let mut dev = m6_config_node();

    let descriptor = feature_round_trip(&mut dev, 0x51, 20, &[0x06]);
    assert_eq!(descriptor.first(), Some(&0x51), "report ID first");
    assert_eq!(
        descriptor.get(1),
        Some(&0x06),
        "the answer echoes the opcode"
    );

    let base_info = feature_round_trip(&mut dev, 0x51, 20, &[0x07]);
    assert_eq!(
        base_info.get(1),
        Some(&0x07),
        "the answer echoes the opcode"
    );
    let info = BaseInfo::parse(&base_info[1..]).expect("the shared parser reads it");
    println!("{info:?}");

    let button = feature_round_trip(&mut dev, 0x52, 64, &[0x62, 0x01]);
    assert_eq!(
        button.get(1..3),
        Some(&[0x62, 0x01][..]),
        "opcode and index echoed"
    );

    // No SET first: is the last answer still sitting in the report?
    let mut again = [0u8; 1100];
    again[0] = 0x52;
    let n = dev.get_feature_report(&mut again).expect("second GET");
    println!(
        "GET 52 again, no SET: {n} bytes {:02x?}",
        &again[..n.min(12)]
    );
}

/// The live version of the unit test: of the M6's nodes, `config_dialect` names
/// exactly one, as 1K. Descriptors only; nothing is sent.
#[test]
#[ignore = "requires the M6"]
fn keychron_1k_config_dialect_picks_one_node() {
    let _lock = keychron_lock();
    let mut seen = 0;
    let mut found = Vec::new();
    for node in enumerate().expect("enumerate") {
        let Ok(dev) = HidrawDevice::open(&node.devnode) else {
            continue;
        };
        if (dev.info().vendor, dev.info().product) != M6 {
            continue;
        }
        seen += 1;
        let bytes = dev.report_descriptor().expect("HIDIOCGRDESC");
        let descriptor = ReportDescriptor::parse(&bytes).expect("parses");
        let dialect = Keychron::config_dialect(&descriptor);
        println!("{}: {dialect:?}", node.devnode.display());
        if let Some(dialect) = dialect {
            found.push((node.devnode, dialect));
        }
    }
    assert_eq!(seen, 3, "the wired M6 has three nodes");
    assert_eq!(found.len(), 1, "claimed {found:?}");
    assert_eq!(found[0].1, Dialect::OneK);
}

// --- Context::add_node: one node, as hotplug hands it over ---

#[test]
#[ignore = "requires a Bolt receiver with the MX Master 3S"]
fn add_node_on_the_bolt_adds_its_paired_mouse() {
    let _guard = hidpp_lock();
    let slot = wake_mx_master_3s();
    let path = bolt_receiver_path();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();

    let indices = ctx.add_node(&path).expect("add_node on the Bolt");
    let mx: Vec<_> = indices
        .iter()
        .map(|&i| &ctx.devices()[i])
        .filter(|d| d.device().name == "Logitech MX Master 3S")
        .collect();
    assert_eq!(mx.len(), 1, "the MX once");
    assert_eq!(mx[0].slot(), Some(slot));
    assert_eq!(mx[0].device().devnode.as_deref(), Some(path.as_path()));
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn add_node_on_the_g502_adds_one_wired_device() {
    let _guard = hidpp_lock();
    let path = hidpp_node(G502.0, G502.1).expect("G502 plugged in?");
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();

    let indices = ctx.add_node(&path).expect("add_node on the G502");
    assert_eq!(indices.len(), 1);
    let d = &ctx.devices()[indices[0]];
    assert_eq!(d.slot(), None);
    assert_eq!(d.device().devnode.as_deref(), Some(path.as_path()));
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_g502_nodes_without_hidpp_are_not_claimed_by_add_node() {
    // The mouse's other node: same IDs, no vendor collection.
    let _guard = hidpp_lock();
    let hidpp = hidpp_node(G502.0, G502.1).expect("G502 plugged in?");
    let other = nodes_for(G502.0, G502.1)
        .into_iter()
        .find(|n| *n != hidpp)
        .expect("the G502's second node");
    // add_node's own open error would satisfy the assert below.
    if open_unless_denied(&other).is_none() {
        return;
    }
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();

    assert!(ctx.add_node(&other).map_or(true, |i| i.is_empty()));
    assert!(ctx.devices().is_empty());
}

// --- unlisted devices: the hidpp20 claim ---

const NAME_G502: &str = "G502 HERO Gaming Mouse";
const NAME_MX_MASTER_3S: &str = "MX Master 3S";
/// Captured over 0x0005: 45 bytes, three chunks.
const NAME_G903: &str = "G903 LIGHTSPEED Wireless Gaming Mouse w/ HERO";

fn mouse_named(name: &str) -> Unlisted {
    Unlisted {
        name: name.to_string(),
        device_type: DeviceType::Mouse,
    }
}

/// Drivers, but no `.device` files: everything is unlisted.
fn empty_db_context() -> Context {
    Context::new(DeviceDb::new(), DriverRegistry::with_builtin())
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_hidpp20_claim_takes_the_g502_by_what_it_says() {
    let _guard = hidpp_lock();
    let path = hidpp_node(G502.0, G502.1).expect("G502 plugged in?");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let found = Hidpp20Driver::claim(&mut dev, None).expect("claim");
    assert_eq!(found, Some(mouse_named(NAME_G502)));
}

#[test]
#[ignore = "requires a Bolt receiver with the MX Master 3S"]
fn the_hidpp20_claim_asks_the_slot_not_the_receiver() {
    let _guard = hidpp_lock();
    let slot = wake_mx_master_3s();
    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    let found = Hidpp20Driver::claim(&mut dev, Some(slot)).expect("claim");
    assert_eq!(found, Some(mouse_named(NAME_MX_MASTER_3S)));
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_hidpp20_claim_passes_over_a_node_without_hidpp() {
    let _guard = hidpp_lock();
    let hidpp = hidpp_node(G502.0, G502.1).expect("G502 plugged in?");
    let other = nodes_for(G502.0, G502.1)
        .into_iter()
        .find(|n| *n != hidpp)
        .expect("the G502's second node");
    let Some(mut dev) = open_unless_denied(&other) else {
        return;
    };
    assert_eq!(Hidpp20Driver::claim(&mut dev, None).expect("claim"), None);
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn an_unlisted_g502_is_probed_under_its_own_name() {
    // Needs `claims_unlisted` overridden to call `claim`.
    let _guard = hidpp_lock();
    let path = hidpp_node(G502.0, G502.1).expect("G502 plugged in?");
    let mut ctx = empty_db_context();

    let indices = ctx.add_node(&path).expect("add_node with no .device file");
    assert_eq!(indices.len(), 1);
    let d = ctx.devices()[indices[0]].device();
    assert_eq!(d.name, NAME_G502);
    assert_eq!(d.device_type, DeviceType::Mouse);
    assert_eq!(d.driver, "hidpp20");
    assert_eq!((d.model.vendor, d.model.product), (0x046d, 0xc08b));
    assert!(!d.profiles.is_empty(), "probed, not just named");
}

#[test]
#[ignore = "requires a Bolt receiver with the MX Master 3S"]
fn an_unlisted_mouse_behind_the_bolt_is_probed_under_its_own_name() {
    // Needs the claimant tried in `add_receiver` too.
    let _guard = hidpp_lock();
    let slot = wake_mx_master_3s();
    let mut ctx = empty_db_context();

    let indices = ctx
        .add_node(bolt_receiver_path())
        .expect("add_node on the Bolt");
    let mx: Vec<_> = indices
        .iter()
        .map(|&i| &ctx.devices()[i])
        .filter(|d| d.slot() == Some(slot))
        .collect();
    assert_eq!(mx.len(), 1, "the MX's slot, once");
    let d = mx[0].device();
    assert_eq!(
        d.name, NAME_MX_MASTER_3S,
        "the mouse's name, not the receiver's"
    );
    assert_eq!(d.device_type, DeviceType::Mouse);
    assert_eq!(
        d.model.product, 0xb034,
        "the wireless PID, not the receiver's"
    );
}

#[test]
#[ignore = "requires a G903 LIGHTSPEED on its cable"]
fn the_hidpp20_claim_takes_the_g903_by_what_it_says() {
    let _guard = hidpp_lock();
    let path = hidpp_node(G903_WIRED.0, G903_WIRED.1).expect("G903 plugged in by cable?");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let found = Hidpp20Driver::claim(&mut dev, None).expect("claim");
    assert_eq!(found, Some(mouse_named(NAME_G903)));
}

#[test]
#[ignore = "requires a G903 LIGHTSPEED on its cable"]
fn an_unlisted_g903_is_probed_under_its_own_name() {
    // A mouse nobody wrote a test against before it was plugged in.
    let _guard = hidpp_lock();
    let path = hidpp_node(G903_WIRED.0, G903_WIRED.1).expect("G903 plugged in by cable?");
    let mut ctx = empty_db_context();

    let indices = ctx.add_node(&path).expect("add_node with no .device file");
    assert_eq!(indices.len(), 1);
    let d = ctx.devices()[indices[0]].device();
    assert_eq!(d.name, NAME_G903);
    assert_eq!(d.device_type, DeviceType::Mouse);
    assert_eq!(d.driver, "hidpp20");
    assert_eq!((d.model.vendor, d.model.product), (0x046d, 0xc091));
    assert!(!d.profiles.is_empty(), "probed, not just named");
    println!(
        "{}: {} profile(s), {} resolution(s), {} button(s), {} LED(s)",
        d.name,
        d.profiles.len(),
        d.profiles[0].resolutions.len(),
        d.profiles[0].buttons.len(),
        d.profiles[0].leds.len(),
    );
}

#[test]
#[ignore = "requires a Logitech HID++ mouse"]
fn list_every_feature_each_hidpp_mouse_implements() {
    // 0x0001 FeatureSet: fn0 getCount, fn1 getFeatureID(index) →
    // [id hi, id lo, type flags, version]. Index 0 is Root, not counted.
    let _guard = hidpp_lock();
    let targets = hidpp_targets();
    assert!(!targets.is_empty(), "no Logitech HID++ mouse reachable");

    for Target { slug, path, index } in targets {
        println!(
            "\n// ---- {slug} at {}, device index {index:#04x}",
            path.display()
        );
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let set = hidpp
            .feature_index(0x0001)
            .unwrap()
            .expect("FeatureSet is mandatory");
        let count = hidpp
            .request(&Message::short(index, set, 0x00, &[]).unwrap())
            .unwrap()
            .params[0];
        for i in 1..=count {
            let r = hidpp
                .request(&Message::short(index, set, 0x01, &[i]).unwrap())
                .unwrap();
            let id = u16::from_be_bytes([r.params[0], r.params[1]]);
            println!(
                "// {i:#04x}: {id:#06x} v{} flags {:#04x}",
                r.params[3], r.params[2]
            );
        }
    }
}

#[test]
#[ignore = "requires a Logitech HID++ mouse with onboard profiles"]
fn capture_onboard_profiles_description_from_every_hidpp_mouse() {
    // 0x8100 OnboardProfiles, read-only: fn0 getProfilesDescription,
    // fn2 getMode, fn4 getCurrentProfile, fn11 getCurrentDpiIndex.
    let _guard = hidpp_lock();
    let targets = hidpp_targets();
    assert!(!targets.is_empty(), "no Logitech HID++ mouse reachable");

    for Target { slug, path, index } in targets {
        println!(
            "\n// ---- {slug} at {}, device index {index:#04x}",
            path.display()
        );
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(0x8100).unwrap() else {
            println!("// no OnboardProfiles");
            continue;
        };
        println!("// OnboardProfiles at index {f:#04x}");
        capture(
            &mut hidpp,
            &format!("{slug}_PROFILES_DESCRIPTION"),
            f,
            0x00,
            &[],
        );
        capture(&mut hidpp, &format!("{slug}_PROFILES_MODE"), f, 0x02, &[]);
        capture(&mut hidpp, &format!("{slug}_CURRENT_PROFILE"), f, 0x04, &[]);
        capture(
            &mut hidpp,
            &format!("{slug}_CURRENT_DPI_INDEX"),
            f,
            0x0b,
            &[],
        );
    }
}

/// What `getProfilesDescription` said on capture. Same values as the unit
/// vectors; here they check the parse against the live mouse.
const G502_ONBOARD: OnboardInfo = OnboardInfo {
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
};
const G903_ONBOARD: OnboardInfo = OnboardInfo {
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
};

/// Reads 0x8100's layout, mode and running sector from a wired mouse.
fn read_onboard(product: u16) -> (OnboardInfo, OnboardMode, u16) {
    let path = hidpp_node(0x046d, product).expect("mouse plugged in by cable?");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    let f = hidpp
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .expect("0x8100");
    let info = hidpp.onboard_info(f).expect("onboard_info");
    let mode = hidpp.onboard_mode(f).expect("onboard_mode");
    let sector = hidpp
        .current_profile_sector(f)
        .expect("current_profile_sector");
    (info, mode, sector)
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_g502_describes_its_onboard_memory() {
    let _guard = hidpp_lock();
    let (info, mode, sector) = read_onboard(G502.1);
    assert_eq!(info, G502_ONBOARD);
    println!("G502: {mode:?}, running sector {sector:#06x}");
    assert!(
        (1..=u16::from(info.profile_count)).contains(&sector),
        "a writable profile's sector"
    );
}

#[test]
#[ignore = "requires a G903 LIGHTSPEED on its cable"]
fn the_g903_describes_its_onboard_memory() {
    let _guard = hidpp_lock();
    let (info, mode, sector) = read_onboard(G903_WIRED.1);
    assert_eq!(info, G903_ONBOARD);
    println!("G903: {mode:?}, running sector {sector:#06x}");
    assert!(
        (1..=u16::from(info.profile_count)).contains(&sector),
        "a writable profile's sector"
    );
}

#[test]
#[ignore = "requires a Logitech HID++ mouse with onboard profiles"]
fn capture_onboard_sectors_from_every_hidpp_mouse() {
    // 0x8100 fn5 memoryRead, read-only: [sector BE 2, offset BE 2] -> 16
    // bytes. Four params, so a long request. Sector 0x0000 is the directory;
    // then the running profile's sector.
    let _guard = hidpp_lock();
    let targets = hidpp_targets();
    assert!(!targets.is_empty(), "no Logitech HID++ mouse reachable");

    for Target { slug, path, index } in targets {
        println!(
            "\n// ---- {slug} at {}, device index {index:#04x}",
            path.display()
        );
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let Some(f) = hidpp.feature_index(FEATURE_ONBOARD_PROFILES).unwrap() else {
            println!("// no OnboardProfiles");
            continue;
        };
        let info = hidpp.onboard_info(f).unwrap();
        let size = usize::from(info.sector_size);
        let running = hidpp.current_profile_sector(f).unwrap();

        for sector in [0x0000, running] {
            let mut bytes = Vec::with_capacity(size + 16);
            let mut offset = 0usize;
            while offset < size {
                // Past the end is error 2, so the last read on a 255-byte
                // sector starts at size - 16 and keeps only what's new.
                let at = offset.min(size - 16);
                let [s_hi, s_lo] = sector.to_be_bytes();
                let [o_hi, o_lo] = (at as u16).to_be_bytes();
                let request = Message::long(index, f, 0x05, &[s_hi, s_lo, o_hi, o_lo]).unwrap();
                let reply = hidpp
                    .request(&request)
                    .unwrap_or_else(|err| panic!("sector {sector:#06x} at {at:#06x}: {err}"));
                if offset == 0 || at != offset {
                    let name = format!("{slug}_SECTOR_{sector:04X}_AT_{at}");
                    println!(
                        "{}",
                        literal(&format!("{name}_REQUEST"), &request.to_bytes())
                    );
                    println!("{}", literal(&format!("{name}_REPLY"), &reply.to_bytes()));
                }
                bytes.extend_from_slice(&reply.params[offset - at..16]);
                offset += 16;
            }
            println!(
                "// sector {sector:#06x}: read {} bytes of {size}",
                bytes.len()
            );
            println!(
                "{}",
                literal(&format!("{slug}_SECTOR_{sector:04X}"), &bytes)
            );
        }
    }
}

/// The directory and the running profile, each read whole and CRC-checked.
fn read_both_sectors(product: u16) -> (OnboardInfo, Vec<u8>, u16, Vec<u8>) {
    let path = hidpp_node(0x046d, product).expect("mouse plugged in by cable?");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    let f = hidpp
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .expect("0x8100");
    let info = hidpp.onboard_info(f).unwrap();
    let directory = hidpp
        .read_sector(f, DIRECTORY_SECTOR, info.sector_size)
        .expect("directory");
    let running = hidpp.current_profile_sector(f).unwrap();
    let profile = hidpp
        .read_sector(f, running, info.sector_size)
        .expect("running profile");
    (info, directory, running, profile)
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_g502_directory_and_running_profile_read_whole() {
    let _guard = hidpp_lock();
    let (info, directory, running, profile) = read_both_sectors(G502.1);
    assert_eq!(directory.len(), usize::from(info.sector_size));
    assert_eq!(profile.len(), usize::from(info.sector_size));
    assert_eq!(directory[..2], [0x00, 0x01], "first entry is sector 1");
    println!(
        "G502 running sector {running:#06x}, CRC {:02x?}",
        &profile[254..]
    );
}

#[test]
#[ignore = "requires a G903 LIGHTSPEED on its cable"]
fn the_g903_directory_and_running_profile_read_whole() {
    // 255-byte sectors: the read at 0xf0 would be refused.
    let _guard = hidpp_lock();
    let (info, directory, running, profile) = read_both_sectors(G903_WIRED.1);
    assert_eq!(info.sector_size, 255);
    assert_eq!(directory.len(), 255);
    assert_eq!(profile.len(), 255);
    assert_eq!(directory[..2], [0x00, 0x01], "first entry is sector 1");
    println!(
        "G903 running sector {running:#06x}, CRC {:02x?}",
        &profile[253..]
    );
}

/// Directory and running profile, parsed, plus what 0x8060 and 0x2201 say
/// the mouse can do, to check the stored values against.
fn check_stored_profile(product: u16) {
    let path = hidpp_node(0x046d, product).expect("mouse plugged in by cable?");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    hidpp.wake().unwrap();
    let f = hidpp
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .expect("0x8100");
    let info = hidpp.onboard_info(f).unwrap();
    let directory = hidpp
        .read_sector(f, DIRECTORY_SECTOR, info.sector_size)
        .unwrap();
    let running = hidpp.current_profile_sector(f).unwrap();
    let profile = hidpp.read_sector(f, running, info.sector_size).unwrap();

    let entries = parse_directory(&directory);
    assert_eq!(entries.len(), usize::from(info.profile_count));
    let entry = entries
        .iter()
        .find(|e| e.sector == running)
        .expect("the running sector is in the directory");
    assert!(entry.enabled, "the running profile is enabled");

    let header = ProfileHeader::parse(&profile).unwrap();
    println!("{header:?}");
    let rate = hidpp.feature_index(FEATURE_REPORT_RATE).unwrap().unwrap();
    assert!(
        hidpp
            .report_rates(rate)
            .unwrap()
            .contains(&header.report_rate),
        "a rate 0x8060 offers"
    );
    assert!(usize::from(header.default_dpi) < header.dpis.len());
    assert!(usize::from(header.switched_dpi) < header.dpis.len());
    let dpi = hidpp
        .feature_index(FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .unwrap();
    let supported = hidpp.sensor_dpi_list(dpi, 0).unwrap();
    assert_ne!(
        header.dpis[usize::from(header.default_dpi)],
        0,
        "the default slot is one in use"
    );
    // 0 is an unused slot, not a DPI.
    for stored in header.dpis.into_iter().filter(|&d| d != 0) {
        assert!(
            supported.contains(&u32::from(stored)),
            "{stored} DPI is one the sensor offers"
        );
    }
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_g502_running_profile_holds_settings_the_mouse_supports() {
    let _guard = hidpp_lock();
    check_stored_profile(G502.1);
}

#[test]
#[ignore = "requires a G903 LIGHTSPEED on its cable"]
fn the_g903_running_profile_holds_settings_the_mouse_supports() {
    let _guard = hidpp_lock();
    check_stored_profile(G903_WIRED.1);
}

// ================================================== SteelSeries Aerox 5 ======

const AEROX5: (u16, u16) = (0x1038, 0x1850);

/// Every Aerox 5 node with its report descriptor, found without opening a node.
fn aerox_descriptors() -> Vec<(PathBuf, Vec<u8>)> {
    enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| usb_ids(&node.syspath) == Some(AEROX5))
        .filter_map(|node| report_descriptor(&node.syspath).map(|d| (node.devnode, d)))
        .collect()
}

fn aerox_config_node() -> PathBuf {
    aerox_descriptors()
        .into_iter()
        .find(|(_, d)| Aerox::is_config_node(&ReportDescriptor::parse(d).unwrap()))
        .map(|(devnode, _)| devnode)
        .expect("no Aerox 5 config node; is it plugged in?")
}

#[test]
#[ignore = "requires the Aerox 5"]
fn the_aerox_presents_four_nodes() {
    let nodes = aerox_descriptors();
    for (devnode, _) in &nodes {
        println!("{}", devnode.display());
    }
    assert_eq!(nodes.len(), 4, "boot mouse, keyboard, 0xff00, config");
}

#[test]
#[ignore = "requires the Aerox 5"]
fn exactly_one_aerox_node_is_the_config_interface() {
    let config: Vec<PathBuf> = aerox_descriptors()
        .into_iter()
        .filter(|(_, d)| Aerox::is_config_node(&ReportDescriptor::parse(d).unwrap()))
        .map(|(devnode, _)| devnode)
        .collect();
    assert_eq!(config.len(), 1, "found {config:?}");
    println!("config interface: {}", config[0].display());
}

#[test]
#[ignore = "requires the Aerox 5 and the udev rule"]
fn aerox_probe_claims_the_config_node_without_writing() {
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db
        .find(BusType::Usb, AEROX5.0, AEROX5.1)
        .expect("a .device entry for the Aerox 5");

    let path = aerox_config_node();
    let mut dev = HidrawDevice::open(&path).unwrap_or_else(|err| {
        panic!(
            "cannot open {}: {err}; is the rule installed?",
            path.display()
        )
    });
    let result = AeroxDriver
        .probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        })
        .expect("probe the config node");

    let d = result.device;
    assert_eq!(d.name, "SteelSeries Aerox 5");
    assert_eq!(d.driver, "aerox");
    assert_eq!(d.devnode.as_deref(), Some(path.as_path()));
    assert_eq!(d.profiles.len(), 1);
    assert_eq!(d.profiles[0].leds.len(), aerox::NUM_LEDS);
}

#[test]
#[ignore = "writes to the Aerox 5: watch the LEDs dim for 3s, then come back"]
fn an_aerox_brightness_commit_reaches_the_mouse() {
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db.find(BusType::Usb, AEROX5.0, AEROX5.1).expect("entry");
    let mut dev = HidrawDevice::open(aerox_config_node()).expect("open; is the rule installed?");
    let mut probed = AeroxDriver
        .probe(ProbeContext {
            entry,
            hidraw: &mut dev,
            slot: None,
        })
        .expect("probe");

    for brightness in [77, 255] {
        for led in &mut probed.device.profiles[0].leds {
            led.set_brightness(brightness).unwrap();
        }
        probed
            .backend
            .commit(&mut probed.device, &mut dev)
            .expect("commit");
        assert!(!probed.device.is_dirty());
        std::thread::sleep(Duration::from_secs(3));
    }
}

#[test]
#[ignore = "requires a Logitech HID++ mouse with onboard profiles"]
fn every_profile_sector_reads_with_a_valid_crc() {
    // Read-only. Disabled profiles too, and the first factory copy, which is
    // where a mouse falls back to when a writable sector is bad.
    let _guard = hidpp_lock();
    for product in [G502.1, G903_WIRED.1] {
        let Some(path) = hidpp_node(0x046d, product) else {
            continue;
        };
        let mut dev = HidrawDevice::open(&path).unwrap();
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        hidpp.wake().unwrap();
        let f = hidpp
            .feature_index(FEATURE_ONBOARD_PROFILES)
            .unwrap()
            .unwrap();
        let info = hidpp.onboard_info(f).unwrap();
        let mut sectors: Vec<u16> = (1..=u16::from(info.profile_count)).collect();
        sectors.push(0x0101);
        for sector in sectors {
            match hidpp.read_sector(f, sector, info.sector_size) {
                Ok(bytes) => println!(
                    "// {product:04x} sector {sector:#06x}: ok, header {:02x?}",
                    &bytes[..13]
                ),
                Err(err) => println!("// {product:04x} sector {sector:#06x}: {err}"),
            }
        }
    }
}

#[test]
#[ignore = "requires a Bolt receiver with the MX Master 3S"]
fn capture_reprog_controls_from_the_mx_master_3s() {
    // 0x1b04 ReprogControlsV4, read-only: fn0 getCount, fn1 getCidInfo(i),
    // fn2 getCidReporting(cid).
    let _guard = hidpp_lock();
    let slot = wake_mx_master_3s();
    let mut dev = HidrawDevice::open(bolt_receiver_path()).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, slot);
    let f = hidpp.feature_index(0x1b04).unwrap().expect("0x1b04");
    println!("// ReprogControlsV4 at index {f:#04x}");
    let count = capture(&mut hidpp, "MX_REPROG_COUNT", f, 0x00, &[]).params[0];
    for i in 0..count {
        let info = capture(&mut hidpp, &format!("MX_CID_INFO_{i}"), f, 0x01, &[i]);
        let p = &info.params;
        let cid = u16::from_be_bytes([p[0], p[1]]);
        let report = capture(
            &mut hidpp,
            &format!("MX_CID_REPORTING_{i}"),
            f,
            0x02,
            &[p[0], p[1]],
        );
        let r = &report.params;
        println!(
            "// {i}: cid {cid:#06x} tid {:#06x} flags {:#04x} pos {} group {} gmask {:#04x} flags2 {:#04x} | reporting flags {:#04x} remap {:#06x}",
            u16::from_be_bytes([p[2], p[3]]),
            p[4],
            p[5],
            p[6],
            p[7],
            p[8],
            r[2],
            u16::from_be_bytes([r[3], r[4]]),
        );
    }
}

/// Probes `product` with no `.device` file and reads 0x8100's view of what's
/// running, to check the probed profiles against.
fn probe_onboard(product: u16) -> (libpipsqueak::Device, u16, u8) {
    let path = hidpp_node(0x046d, product).expect("mouse plugged in by cable?");
    let mut ctx = empty_db_context();
    let indices = ctx.add_node(&path).expect("add_node");
    let device = ctx.devices()[indices[0]].device().clone();
    let mut dev = HidrawDevice::open(&path).unwrap();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    let f = hidpp
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .unwrap();
    let running = hidpp.current_profile_sector(f).unwrap();
    let dpi = hidpp.current_dpi_index(f).unwrap();
    (device, running, dpi)
}

#[test]
#[ignore = "requires a wired G502 HERO"]
fn the_g502_probes_as_its_stored_profiles() {
    let _guard = hidpp_lock();
    let (d, running, dpi) = probe_onboard(G502.1);
    assert_eq!(d.profiles.len(), 5);
    let active: Vec<_> = d.profiles.iter().filter(|p| p.is_active).collect();
    assert_eq!(active.len(), 1, "exactly one running");
    assert_eq!(u16::try_from(active[0].index).unwrap() + 1, running);
    let on: Vec<_> = active[0]
        .resolutions
        .iter()
        .filter(|r| r.is_active)
        .collect();
    assert_eq!(on.len(), 1);
    assert_eq!(on[0].index, u32::from(dpi), "on the slot 0x8100 says");
    for p in &d.profiles {
        assert_eq!(p.buttons.len(), 11, "profile {}", p.index);
        assert_eq!(p.leds.len(), 2, "profile {}", p.index);
        assert_eq!(
            p.buttons[..5]
                .iter()
                .map(|b| b.action.clone())
                .collect::<Vec<_>>(),
            (1..=5).map(ButtonAction::Button).collect::<Vec<_>>(),
            "profile {}: the five mouse buttons",
            p.index
        );
    }
}

#[test]
#[ignore = "requires a G903 LIGHTSPEED on its cable"]
fn the_g903_probes_as_its_stored_profiles() {
    let _guard = hidpp_lock();
    let (d, running, dpi) = probe_onboard(G903_WIRED.1);
    assert_eq!(d.profiles.len(), 5);
    let active = d.active_profile().expect("one running");
    assert_eq!(u16::try_from(active.index).unwrap() + 1, running);
    let on = active.resolutions.iter().find(|r| r.is_active).unwrap();
    assert_eq!(on.index, u32::from(dpi));
    assert_eq!(active.buttons.len(), 12);
    assert_eq!(
        active.buttons[11].action,
        ButtonAction::Special(SpecialAction::ProfileCycleUp),
        "the button under the mouse"
    );
    assert_eq!(active.leds.len(), 2, "0x8071 is there, so LEDs are");
    assert_eq!(active.angle_snapping, 0);
}

// ====================================================== flash writes ======
//
// The G903's sector 5 is the write plan's test ground: disabled, so the mouse
// never runs it, and with the factory copy at 0x0101 behind it besides.

const G903_SPARE_SECTOR: u16 = 5;

/// Sector 5 as stage 3 read it, CRC valid. The backstop for
/// `restore_g903_sector_5` if a write dies somewhere a `Drop` can't reach:
/// the process killed, the cable pulled.
const G903_SECTOR_5_KNOWN_GOOD: [u8; 255] = [
    0x01, 0x01, 0x00, 0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0x00, 0x19, 0xff, 0xff, 0xff,
    0xff, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x3c, 0x00, 0xf0, 0x00,
    0x80, 0x01, 0x00, 0x01, 0x80, 0x01, 0x00, 0x02, 0x80, 0x01, 0x00, 0x04, 0x80, 0x01, 0x00, 0x08,
    0x80, 0x01, 0x00, 0x10, 0x80, 0x01, 0x00, 0x08, 0x80, 0x01, 0x00, 0x10, 0x90, 0x04, 0x00, 0x00,
    0x90, 0x03, 0x00, 0x00, 0x90, 0x01, 0xff, 0xff, 0x90, 0x02, 0xff, 0xff, 0x90, 0x0a, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x64, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x1f, 0x40, 0x64, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x32, 0x00,
    0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x40, 0x32, 0x00, 0x00, 0xff, 0x45, 0x69,
];

#[test]
fn the_known_good_sector_5_has_a_valid_crc() {
    // No hardware: a typo in the backstop should fail here, not on restore.
    assert!(verify_sector(&G903_SECTOR_5_KNOWN_GOOD).is_ok());
}

/// What a write to sector 5 needs before it happens. Panics, before
/// anything is written, if the mouse isn't the one planned against, or
/// sector 5 is enabled or running. Hands back the directory and the running
/// sector, to check afterwards that neither moved.
fn assert_sector_5_is_spare(hidpp: &mut Hidpp20<'_>, f: u8) -> (Vec<u8>, u16) {
    let info = hidpp.onboard_info(f).unwrap();
    assert_eq!(info, G903_ONBOARD, "the mouse this was planned against");
    let directory = hidpp
        .read_sector(f, DIRECTORY_SECTOR, info.sector_size)
        .unwrap();
    let entry = parse_directory(&directory)
        .into_iter()
        .find(|e| e.sector == G903_SPARE_SECTOR)
        .expect("sector 5 is in the directory");
    assert!(!entry.enabled, "sector 5 is enabled; refusing to write");
    let running = hidpp.current_profile_sector(f).unwrap();
    assert_ne!(running, G903_SPARE_SECTOR, "sector 5 is running; refusing");
    (directory, running)
}

/// The G903's HID++ node, awake, and its 0x8100 index.
fn open_g903() -> (PathBuf, HidrawDevice, u8) {
    let path = hidpp_node(G903_WIRED.0, G903_WIRED.1).expect("G903 plugged in by cable?");
    let mut dev = HidrawDevice::open(&path).unwrap();
    let f = {
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        hidpp.wake().unwrap();
        hidpp
            .feature_index(FEATURE_ONBOARD_PROFILES)
            .unwrap()
            .expect("0x8100")
    };
    (path, dev, f)
}

/// Writes `bytes` back to `sector` on drop unless `done`, so a panic
/// between a write and its restore still puts the sector back. Opens its
/// own handle: the test's may be mid-request when it unwinds.
struct RestoreSector {
    path: PathBuf,
    sector: u16,
    bytes: Vec<u8>,
    done: bool,
    /// Where to get the bytes if this restore fails too.
    backstop: &'static str,
    /// Select `sector` again after the write, so a running profile's sensor
    /// goes back too. Never for a disabled sector.
    reselect: bool,
}

impl Drop for RestoreSector {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let result = HidrawDevice::open(&self.path).and_then(|mut dev| {
            let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
            hidpp.wake()?;
            let f = hidpp
                .feature_index(FEATURE_ONBOARD_PROFILES)?
                .ok_or(Error::Unsupported("0x8100"))?;
            hidpp.write_sector(f, self.sector, &self.bytes)?;
            if self.reselect {
                hidpp.set_current_profile(f, self.sector)?;
            }
            Ok(())
        });
        match result {
            Ok(()) => println!("restored sector {:#06x}", self.sector),
            // Panicking while already unwinding aborts and hides the first failure.
            Err(err) => eprintln!(
                "RESTORE FAILED for sector {:#06x}: {err}; write back {}",
                self.sector, self.backstop
            ),
        }
    }
}

#[test]
#[ignore = "writes to the G903's flash: rewrites disabled sector 5 with its own bytes"]
fn the_g903_takes_an_unchanged_rewrite_of_a_disabled_sector() {
    // Stage 3. The same bytes back, so even a write that misbehaves leaves
    // nothing different behind.
    let _guard = hidpp_lock();
    let (_, mut dev, f) = open_g903();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    let (directory, running) = assert_sector_5_is_spare(&mut hidpp, f);
    let size = G903_ONBOARD.sector_size;
    let mode = hidpp.onboard_mode(f).unwrap();
    let before = hidpp
        .read_sector(f, G903_SPARE_SECTOR, size)
        .expect("sector 5 reads with a valid crc; refusing to write a bad one back");
    println!("{}", literal("G903_SECTOR_5_BEFORE", &before));

    // Start, 16 chunks (the last 15 bytes and a pad), end, read back.
    hidpp
        .write_sector(f, G903_SPARE_SECTOR, &before)
        .expect("write_sector");

    let after = hidpp
        .read_sector(f, G903_SPARE_SECTOR, size)
        .expect("sector 5 still reads with a valid crc");
    assert_eq!(after, before, "byte for byte");
    assert_eq!(hidpp.current_profile_sector(f).unwrap(), running);
    assert_eq!(hidpp.onboard_mode(f).unwrap(), mode);
    assert_eq!(
        hidpp.read_sector(f, DIRECTORY_SECTOR, size).unwrap(),
        directory,
        "the directory didn't move"
    );
}

#[test]
#[ignore = "writes to the G903's flash: changes disabled sector 5's first DPI slot, then puts it back"]
fn the_g903_stores_a_patched_disabled_sector_and_takes_it_back() {
    // Stage 4. Stage 3 couldn't tell a stored write from one the mouse
    // accepted and dropped; changed bytes reading back can.
    let _guard = hidpp_lock();
    let (path, mut dev, f) = open_g903();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    let (directory, running) = assert_sector_5_is_spare(&mut hidpp, f);
    let size = G903_ONBOARD.sector_size;
    let mode = hidpp.onboard_mode(f).unwrap();
    let before = hidpp.read_sector(f, G903_SPARE_SECTOR, size).unwrap();
    assert_eq!(
        before, G903_SECTOR_5_KNOWN_GOOD,
        "sector 5 changed since stage 3; update the backstop before writing"
    );

    let dpi_f = hidpp
        .feature_index(FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .unwrap();
    let rate_f = hidpp.feature_index(FEATURE_REPORT_RATE).unwrap().unwrap();
    let layout = ProfileLayout {
        button_count: G903_ONBOARD.button_count,
        dpis: hidpp.sensor_dpi_list(dpi_f, 0).unwrap(),
        report_rates: hidpp.report_rates(rate_f).unwrap(),
        has_leds: true,
    };
    assert!(
        layout.dpis.contains(&1000),
        "1000 DPI is one the sensor offers"
    );

    // Through the encoder, so this checks patch_profile against real flash
    // too, not only the fake mouse.
    let mut profile = profile_from_sector(4, &before, &layout).unwrap();
    assert_eq!(profile.resolutions[0].dpi, Dpi::Single(400));
    // 400 to 1000 moves both bytes of the slot: 90 01 to e8 03. (500 would
    // be f4 01, the high byte unchanged.)
    profile.resolutions[0].set_dpi(Dpi::Single(1000)).unwrap();
    let changed = patch_profile(&before, &profile).unwrap();
    let moved: Vec<usize> = (0..changed.len())
        .filter(|&i| changed[i] != before[i])
        .collect();
    assert_eq!(
        moved,
        [3, 4, 253, 254],
        "the slot and the crc, nothing else"
    );
    assert_eq!(changed[3..5], [0xe8, 0x03], "1000, little-endian");

    // Armed before the write: a panic anywhere from here puts sector 5 back.
    let mut restore = RestoreSector {
        path,
        sector: G903_SPARE_SECTOR,
        bytes: before.clone(),
        done: false,
        backstop: "G903_SECTOR_5_KNOWN_GOOD: run restore_g903_sector_5",
        reselect: false,
    };
    hidpp
        .write_sector(f, G903_SPARE_SECTOR, &changed)
        .expect("write the changed sector");

    let stored = hidpp
        .read_sector(f, G903_SPARE_SECTOR, size)
        .expect("the changed sector reads with a valid crc");
    assert_eq!(stored, changed, "the change was stored, not just accepted");
    assert_eq!(ProfileHeader::parse(&stored).unwrap().dpis[0], 1000);
    assert_eq!(hidpp.current_profile_sector(f).unwrap(), running);
    assert_eq!(hidpp.onboard_mode(f).unwrap(), mode);
    assert_eq!(
        hidpp.read_sector(f, DIRECTORY_SECTOR, size).unwrap(),
        directory,
        "the directory didn't move"
    );

    // The restore on the way out is part of the test, so it's done here,
    // where a failure fails the test, not left to the guard.
    hidpp
        .write_sector(f, G903_SPARE_SECTOR, &before)
        .expect("put sector 5 back");
    restore.done = true;
    assert_eq!(
        hidpp.read_sector(f, G903_SPARE_SECTOR, size).unwrap(),
        G903_SECTOR_5_KNOWN_GOOD,
        "sector 5 is as it was"
    );
}

#[test]
#[ignore = "writes to the G903's flash: puts sector 5 back to the bytes stage 3 read"]
fn restore_g903_sector_5() {
    // The backstop. Writes nothing else, and only to a sector still spare.
    let _guard = hidpp_lock();
    let (_, mut dev, f) = open_g903();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    assert_sector_5_is_spare(&mut hidpp, f);
    hidpp
        .write_sector(f, G903_SPARE_SECTOR, &G903_SECTOR_5_KNOWN_GOOD)
        .expect("write the known-good bytes");
    println!("sector 5 restored and read back");
}

// Stage 5: sector 1, the one profile the G903 has enabled and the one it
// runs. Two questions the commit plan leaves open: does rewriting the running
// sector reach the sensor without a reselect, and where does a select leave
// the DPI slot. 5a asks them with raw calls; 5b runs the real commit.

const G903_RUNNING_SECTOR: u16 = 1;

/// Sector 1 as captured for the unit tests (`G903_PROFILE_1`); sector 5 is a
/// byte-for-byte copy of it. The backstop for `restore_g903_sector_1`.
const G903_SECTOR_1_KNOWN_GOOD: [u8; 255] = G903_SECTOR_5_KNOWN_GOOD;

#[test]
fn the_known_good_sector_1_is_the_profile_stage_5_plans_on() {
    // No hardware. 5a's slot and both targets lean on these.
    assert!(verify_sector(&G903_SECTOR_1_KNOWN_GOOD).is_ok());
    let header = ProfileHeader::parse(&G903_SECTOR_1_KNOWN_GOOD).unwrap();
    assert_eq!(header.dpis, [400, 800, 1600, 3200, 6400]);
    assert_eq!(header.default_dpi, 1);
}

/// What a write to sector 1 needs, short of its contents: the mouse planned
/// against, onboard, running sector 1 from an enabled entry. Panics before
/// anything is written otherwise. Hands back the directory, to check
/// afterwards that it didn't move.
fn assert_sector_1_is_running(hidpp: &mut Hidpp20<'_>, f: u8) -> Vec<u8> {
    let info = hidpp.onboard_info(f).unwrap();
    assert_eq!(info, G903_ONBOARD, "the mouse this was planned against");
    assert_eq!(
        hidpp.onboard_mode(f).unwrap(),
        OnboardMode::Onboard,
        "in host mode commit doesn't touch flash"
    );
    assert_eq!(
        hidpp.current_profile_sector(f).unwrap(),
        G903_RUNNING_SECTOR,
        "sector 1 isn't running; refusing"
    );
    let directory = hidpp
        .read_sector(f, DIRECTORY_SECTOR, info.sector_size)
        .unwrap();
    let entry = parse_directory(&directory)
        .into_iter()
        .find(|e| e.sector == G903_RUNNING_SECTOR)
        .expect("sector 1 is in the directory");
    assert!(entry.enabled, "sector 1 is disabled; refusing");
    directory
}

/// Panics, printing what's there, unless sector 1 still holds the backstop.
fn assert_sector_1_is_known_good(hidpp: &mut Hidpp20<'_>, f: u8) {
    let current = hidpp
        .read_sector(f, G903_RUNNING_SECTOR, G903_ONBOARD.sector_size)
        .expect("sector 1 reads with a valid crc; refusing to write");
    if current != G903_SECTOR_1_KNOWN_GOOD {
        println!("{}", literal("G903_SECTOR_1_KNOWN_GOOD", &current));
        panic!("sector 1 changed since its capture; update the backstop before writing");
    }
}

/// What a wired HID++ mouse is running at: the sensor's DPI and 0x8100's slot.
fn running_at(hidpp: &mut Hidpp20<'_>, f: u8) -> (u16, u8) {
    let dpi_f = hidpp
        .feature_index(FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .expect("0x2201");
    let dpi = hidpp.sensor_dpi(dpi_f, 0).unwrap().current;
    (dpi, hidpp.current_dpi_index(f).unwrap())
}

/// A new handle on the G903, for a check after a commit made on another.
/// hidraw hands every open handle a copy of every reply, so one held across
/// the commit would have the commit's queued up in it.
fn g903_fresh(path: &Path) -> (HidrawDevice, u8) {
    let mut dev = HidrawDevice::open(path).unwrap();
    let f = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED)
        .feature_index(FEATURE_ONBOARD_PROFILES)
        .unwrap()
        .expect("0x8100");
    (dev, f)
}

/// Lets the mouse settle after a write or select before it's asked.
fn settle() {
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
#[ignore = "writes to the G903's flash: changes running sector 1's third DPI slot, reselects it, then puts both back"]
fn a_write_to_the_g903s_running_profile_reaches_the_sensor_by_itself() {
    // Stage 5a. First run: the sensor took the new value at memoryWriteEnd,
    // before any select, and a reselect of the running sector after that
    // left both value and slot alone. So commit's reselect isn't needed here
    // but does no harm. Slot 2 isn't the default (1), so a select that fell
    // back to the default would show. Not answered: whether a select reloads
    // from flash (the write already had), or where a switch to another
    // sector leaves the slot (the G903 has one enabled profile).
    let _guard = hidpp_lock();
    let (path, mut dev, f) = open_g903();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    let directory = assert_sector_1_is_running(&mut hidpp, f);
    assert_sector_1_is_known_good(&mut hidpp, f);
    let size = G903_ONBOARD.sector_size;
    let before = G903_SECTOR_1_KNOWN_GOOD.to_vec();
    let (live_before, slot_before) = running_at(&mut hidpp, f);
    println!("running at {live_before} DPI, slot {slot_before}");

    let dpi_f = hidpp
        .feature_index(FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .unwrap();
    assert!(
        hidpp.sensor_dpi_list(dpi_f, 0).unwrap().contains(&1200),
        "1200 DPI is one the sensor offers"
    );

    // Slot 2 is bytes 7-8: 1600, 40 06. 1200 is b0 04, so both bytes move.
    assert_eq!(before[7..9], [0x40, 0x06]);
    let mut changed = before.clone();
    changed[7..9].copy_from_slice(&[0xb0, 0x04]);
    write_crc(&mut changed).unwrap();

    hidpp.set_current_dpi_index(f, 2).unwrap();
    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (1600, 2),
        "on slot 2 before the write"
    );

    // Armed before the write: a panic anywhere from here puts sector 1 back
    // and reselects it.
    let mut restore = RestoreSector {
        path,
        sector: G903_RUNNING_SECTOR,
        bytes: before.clone(),
        done: false,
        backstop: "G903_SECTOR_1_KNOWN_GOOD: run restore_g903_sector_1",
        reselect: true,
    };
    hidpp
        .write_sector(f, G903_RUNNING_SECTOR, &changed)
        .expect("write the changed sector");
    assert_eq!(
        hidpp.read_sector(f, G903_RUNNING_SECTOR, size).unwrap(),
        changed,
        "stored"
    );

    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (1200, 2),
        "the write alone reached the sensor"
    );

    // What commit sends after rewriting the running profile.
    hidpp.set_current_profile(f, G903_RUNNING_SECTOR).unwrap();
    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (1200, 2),
        "a reselect of the running sector keeps the slot"
    );

    assert_eq!(
        hidpp.current_profile_sector(f).unwrap(),
        G903_RUNNING_SECTOR
    );
    assert_eq!(
        hidpp.read_sector(f, DIRECTORY_SECTOR, size).unwrap(),
        directory,
        "the directory didn't move"
    );

    // Done here, where a failure fails the test, not left to the guard.
    hidpp
        .write_sector(f, G903_RUNNING_SECTOR, &before)
        .expect("put sector 1 back");
    hidpp.set_current_profile(f, G903_RUNNING_SECTOR).unwrap();
    restore.done = true;
    hidpp.set_current_dpi_index(f, slot_before).unwrap();
    settle();
    assert_eq!(
        hidpp.read_sector(f, G903_RUNNING_SECTOR, size).unwrap(),
        G903_SECTOR_1_KNOWN_GOOD,
        "sector 1 is as it was"
    );
    assert_eq!(
        running_at(&mut hidpp, f),
        (live_before, slot_before),
        "running as it was"
    );
}

#[test]
#[ignore = "writes to the G903's flash: commits a DPI change to the running profile, then commits it back"]
fn an_onboard_g903_commits_a_dpi_change_to_its_running_profile_and_puts_it_back() {
    // Stage 5b. The real path: Context, plan, apply, flash. 5a showed the
    // write alone moves the sensor, so the live check holds with or without
    // commit's reselect.
    let _guard = hidpp_lock();
    let path = hidpp_node(G903_WIRED.0, G903_WIRED.1).expect("G903 plugged in by cable?");
    let size = G903_ONBOARD.sector_size;
    let (directory, live_before, slot_before) = {
        let (mut dev, f) = g903_fresh(&path);
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        hidpp.wake().unwrap();
        let directory = assert_sector_1_is_running(&mut hidpp, f);
        assert_sector_1_is_known_good(&mut hidpp, f);
        let (live, slot) = running_at(&mut hidpp, f);
        (directory, live, slot)
    };

    let mut ctx = empty_db_context();
    let index = ctx.add_node(&path).expect("add_node")[0];
    let managed = &mut ctx.devices_mut()[index];
    let active = managed
        .device()
        .active_profile()
        .map(|p| p.index)
        .expect("sector 1's profile is active");
    assert_eq!(active, 0, "sector 1 is the first entry");
    let slot = usize::from(slot_before);
    let resolution = &managed.device().profiles[0].resolutions[slot];
    assert!(
        resolution.is_active,
        "probe put the active slot where 0x8100 says"
    );
    // Every stored value differs from 1200 (b0 04) in both bytes; 1000 (e8 03)
    // would share 800's high byte.
    let Dpi::Single(original) = resolution.dpi else {
        panic!("the format keeps one value per slot");
    };
    assert_eq!(
        original,
        u32::from(live_before),
        "the slot holds what the sensor runs at"
    );
    managed.device_mut().profile_mut(0).unwrap().resolutions[slot]
        .set_dpi(Dpi::Single(1200))
        .unwrap();

    // Armed before the commit: a panic anywhere from here puts sector 1 back
    // and reselects it.
    let mut restore = RestoreSector {
        path: path.clone(),
        sector: G903_RUNNING_SECTOR,
        bytes: G903_SECTOR_1_KNOWN_GOOD.to_vec(),
        done: false,
        backstop: "G903_SECTOR_1_KNOWN_GOOD: run restore_g903_sector_1",
        reselect: true,
    };
    managed.commit().expect("commit");
    assert!(!managed.device().is_dirty());

    {
        let (mut dev, f) = g903_fresh(&path);
        let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
        let stored = hidpp
            .read_sector(f, G903_RUNNING_SECTOR, size)
            .expect("a valid crc after the commit");
        let moved: Vec<usize> = (0..253)
            .filter(|&i| stored[i] != G903_SECTOR_1_KNOWN_GOOD[i])
            .collect();
        assert_eq!(
            moved,
            [3 + 2 * slot, 4 + 2 * slot],
            "the slot, and past it only the crc"
        );
        assert_eq!(
            stored[3 + 2 * slot..5 + 2 * slot],
            [0xb0, 0x04],
            "1200, little-endian"
        );
        assert_eq!(
            hidpp.current_profile_sector(f).unwrap(),
            G903_RUNNING_SECTOR
        );
        assert_eq!(
            hidpp.read_sector(f, DIRECTORY_SECTOR, size).unwrap(),
            directory,
            "the directory didn't move"
        );
        settle();
        assert_eq!(
            running_at(&mut hidpp, f),
            (1200, slot_before),
            "running at it now, on the same slot"
        );
    }

    // Put back through commit too, so the sensor goes back with the flash.
    managed.device_mut().profile_mut(0).unwrap().resolutions[slot]
        .set_dpi(Dpi::Single(original))
        .unwrap();
    managed.commit().expect("commit the original back");

    let (mut dev, f) = g903_fresh(&path);
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    assert_eq!(
        hidpp.read_sector(f, G903_RUNNING_SECTOR, size).unwrap(),
        G903_SECTOR_1_KNOWN_GOOD,
        "byte for byte"
    );
    // Only now: if the commit put back the wrong bytes, the guard fixes it.
    restore.done = true;
    settle();
    assert_eq!(
        running_at(&mut hidpp, f),
        (live_before, slot_before),
        "running as it was"
    );
}

#[test]
#[ignore = "writes to the G903's flash: puts running sector 1 back to its known-good bytes"]
fn restore_g903_sector_1() {
    // The backstop for stage 5. Doesn't check sector 1's contents: it's run
    // when they're wrong.
    let _guard = hidpp_lock();
    let (_, mut dev, f) = open_g903();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
    assert_sector_1_is_running(&mut hidpp, f);
    hidpp
        .write_sector(f, G903_RUNNING_SECTOR, &G903_SECTOR_1_KNOWN_GOOD)
        .expect("write the known-good bytes");
    hidpp
        .set_current_profile(f, G903_RUNNING_SECTOR)
        .expect("reselect it");
    println!("sector 1 restored, read back and reselected");
}

// ============================================ host-mode commit, any HID++ ==
//
// Everything plugged in, by cable, receiver slot or dj child, through the
// path pipsqueakd uses: probe_all, stage, commit, reload. Host mode only: there
// commit writes RAM through 0x2201 and 0x8060, so the worst a failure leaves
// is a mouse at the wrong DPI until the next commit or power cycle. A mouse
// in onboard mode would have commit write its flash, so it's left out.

/// Every HID++ mouse plugged in whose commit takes the host path, as
/// indices into `ctx.devices()`, after a `probe_all`. Decided the way
/// `running_onboard` decides: no 0x8100, or 0x8100 in host mode. A device
/// that can't be matched to a mouse that answered is left out too.
fn host_mode_hidpp_mice(ctx: &mut Context) -> Vec<usize> {
    let mut host = Vec::new();
    for Target { slug, path, index } in hidpp_targets() {
        let mut dev = open_awake(&path, index, &slug);
        let mut hidpp = hidpp_on(&mut dev, index);
        let mode = match hidpp.feature_index(FEATURE_ONBOARD_PROFILES) {
            Ok(None) => "no 0x8100",
            Ok(Some(f)) => match hidpp.onboard_mode(f) {
                Ok(OnboardMode::Host) => "0x8100 in host mode",
                Ok(other) => {
                    println!("// {slug}: {other:?}, left out");
                    continue;
                }
                Err(err) => {
                    println!("// {slug}: can't read 0x8100's mode ({err}), left out");
                    continue;
                }
            },
            Err(err) => {
                println!("// {slug}: can't ask for 0x8100 ({err}), left out");
                continue;
            }
        };
        println!("// {slug}: {mode}");
        host.push((path, index));
    }

    ctx.probe_all().expect("probe_all");
    ctx.devices()
        .iter()
        .enumerate()
        .filter(|(_, d)| d.device().driver == "hidpp20")
        .filter(|(_, d)| {
            // A receiver slot has to match its slot; a node of its own has
            // one mouse on it, whatever index reaches it.
            let found = host.iter().any(|(path, index)| {
                d.device().devnode.as_deref() == Some(path.as_path())
                    && d.slot().is_none_or(|slot| slot == *index)
            });
            if !found {
                println!(
                    "// {}: not a host-mode mouse that answered, left out",
                    d.device().name
                );
            }
            found
        })
        .map(|(i, _)| i)
        .collect()
}

/// The active profile's index and its active slot's.
fn active_slot(mouse: &libpipsqueak::ManagedDevice) -> Result<(u32, u32), String> {
    let profile = mouse.device().active_profile().ok_or("no active profile")?;
    let slot = profile
        .resolutions
        .iter()
        .find(|r| r.is_active)
        .ok_or("no active resolution")?;
    Ok((profile.index, slot.index))
}

fn stage_dpi(mouse: &mut libpipsqueak::ManagedDevice, dpi: u32) -> Result<(), String> {
    let (profile, slot) = active_slot(mouse)?;
    mouse
        .device_mut()
        .profile_mut(profile)
        .and_then(|p| p.resolution_mut(slot))
        .and_then(|r| r.set_dpi(Dpi::Single(dpi)))
        .map_err(|err| format!("staging {dpi} DPI: {err}"))
}

/// The active slot's DPI as the mouse reports it: reloaded first, so it's
/// the mouse's word and not what was staged.
fn reloaded_dpi(mouse: &mut libpipsqueak::ManagedDevice) -> Result<Dpi, String> {
    mouse.reload().map_err(|err| format!("reload: {err}"))?;
    let (profile, slot) = active_slot(mouse)?;
    Ok(mouse.device().profiles[profile as usize].resolutions[slot as usize].dpi)
}

/// One mouse's DPI round trip: stage, commit, reload, then the same back.
/// Puts the original back even when the change fails partway.
fn dpi_round_trip(mouse: &mut libpipsqueak::ManagedDevice) -> Result<String, String> {
    let (profile, slot) = active_slot(mouse)?;
    let resolution = &mouse.device().profiles[profile as usize].resolutions[slot as usize];
    let Dpi::Single(original) = resolution.dpi else {
        return Err("per-axis DPI; the host path sets one value".into());
    };
    let Some(target) = [800, 1600, 1000, 1200]
        .into_iter()
        .find(|&d| d != original && (resolution.dpis.is_empty() || resolution.dpis.contains(&d)))
    else {
        return Err(format!("no DPI to move to from {original}"));
    };

    let change = (|| {
        stage_dpi(mouse, target)?;
        mouse.commit().map_err(|err| format!("commit: {err}"))?;
        if mouse.device().is_dirty() {
            return Err("still dirty after commit".to_string());
        }
        match reloaded_dpi(mouse)? {
            Dpi::Single(seen) if seen == target => Ok(()),
            seen => Err(format!("committed {target}, reload saw {seen:?}")),
        }
    })();

    // Back regardless, from a clean reload, so a failed change can't leave a
    // staged value behind for this commit to trip on.
    let restore = (|| {
        mouse
            .reload()
            .map_err(|err| format!("reload before restoring: {err}"))?;
        stage_dpi(mouse, original)?;
        mouse.commit().map_err(|err| format!("commit: {err}"))?;
        match reloaded_dpi(mouse)? {
            Dpi::Single(seen) if seen == original => Ok(()),
            seen => Err(format!("restored {original}, reload saw {seen:?}")),
        }
    })();

    match (change, restore) {
        (Ok(()), Ok(())) => Ok(format!("{original} -> {target} -> {original}")),
        (Err(err), Ok(())) => Err(format!("{err} (put back at {original})")),
        (change, Err(err)) => Err(format!(
            "{}RESTORE FAILED, left off {original}: {err}",
            change.err().map(|e| format!("{e}; ")).unwrap_or_default()
        )),
    }
}

#[test]
#[ignore = "writes DPI to every host-mode HID++ mouse through commit, then puts it back"]
fn every_host_mode_hidpp_mouse_commits_and_reloads_a_dpi_change() {
    // Wakes everything first; a Bolt mouse that dozes off again is commit's
    // and reload's to wake, as a_dozing_receiver_device_still_commits_and_reloads
    // checks for the MX Master 3S.
    let _guard = hidpp_lock();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let mice = host_mode_hidpp_mice(&mut ctx);
    assert!(!mice.is_empty(), "no host-mode HID++ mouse found");

    let mut failed = Vec::new();
    for i in mice {
        let mouse = &mut ctx.devices_mut()[i];
        let name = format!("{} (slot {:?})", mouse.device().name, mouse.slot());
        let rates = mouse
            .device()
            .active_profile()
            .map(|p| p.report_rates.clone())
            .unwrap_or_default();
        match dpi_round_trip(mouse) {
            Ok(trip) => println!("{name}: {trip}; report rates {rates:?}"),
            Err(err) => {
                println!("{name}: FAILED: {err}");
                failed.push(name);
            }
        }
    }
    assert!(failed.is_empty(), "failed on {failed:?}; reasons above");
}

#[test]
#[ignore = "requires a host-mode HID++ mouse; stages a remap and a DPI change, commits neither"]
fn a_host_mode_remap_is_refused_before_anything_is_sent() {
    // The host path refuses a remap before it wakes the mouse. Staged with
    // a DPI change: if the refusal came after the DPI write, the reload
    // would show it.
    let _guard = hidpp_lock();
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let mice = host_mode_hidpp_mice(&mut ctx);
    assert!(!mice.is_empty(), "no host-mode HID++ mouse found");

    let mut checked = 0;
    let mut failed = Vec::new();
    for i in mice {
        let mouse = &mut ctx.devices_mut()[i];
        let name = format!("{} (slot {:?})", mouse.device().name, mouse.slot());
        let Ok((profile, slot)) = active_slot(mouse) else {
            println!("{name}: no active slot, skipped");
            continue;
        };
        let Dpi::Single(original) =
            mouse.device().profiles[profile as usize].resolutions[slot as usize].dpi
        else {
            println!("{name}: per-axis DPI, skipped");
            continue;
        };

        // The first button that takes some other plain button.
        let p = mouse.device_mut().profile_mut(profile).unwrap();
        let remapped = p.buttons.iter_mut().find_map(|b| {
            let other = (1..=5)
                .map(ButtonAction::Button)
                .find(|a| *a != b.action && b.set_action(a.clone()).is_ok())?;
            Some((b.index, other))
        });
        let Some((button, action)) = remapped else {
            println!("{name}: no remappable button (no 0x1b04?), skipped");
            continue;
        };
        let target = if original == 800 { 1600 } else { 800 };
        if let Err(err) = stage_dpi(mouse, target) {
            println!("{name}: {err}, skipped");
            mouse.reload().expect("reload to drop the staged remap");
            continue;
        }
        checked += 1;

        let result = mouse.commit();
        let seen = reloaded_dpi(mouse);
        let outcome = match (&result, &seen) {
            (Err(Error::Unsupported(_)), Ok(Dpi::Single(d))) if *d == original => Ok(()),
            (Err(Error::Unsupported(_)), seen) => Err(format!("refused, but DPI now {seen:?}")),
            (other, _) => Err(format!("commit gave {other:?}, not Unsupported")),
        };
        match outcome {
            Ok(()) => println!(
                "{name}: button {button} -> {action:?} with {target} DPI refused; still {original}"
            ),
            Err(err) => {
                println!("{name}: FAILED: {err}");
                failed.push(name);
                // In case the DPI went through after all. Reloaded first: a
                // remap still staged would get this commit refused too.
                let _ = mouse
                    .reload()
                    .map_err(|err| err.to_string())
                    .and_then(|()| stage_dpi(mouse, original))
                    .and_then(|()| mouse.commit().map_err(|err| err.to_string()));
            }
        }
    }
    assert!(checked > 0, "no mouse had a remappable button to check");
    assert!(failed.is_empty(), "failed on {failed:?}; reasons above");
}

#[test]
#[ignore = "requires a Logitech device; only reads"]
fn report_what_add_node_makes_of_every_logitech_node() {
    // Read-only: probing asks, it doesn't set. A fresh Context per node, so
    // each answer is that node's alone.
    let _guard = hidpp_lock();
    for node in enumerate().expect("enumerate") {
        let Ok(dev) = HidrawDevice::open(&node.devnode) else {
            continue;
        };
        let info = dev.info().clone();
        drop(dev);
        if info.vendor != 0x046d {
            continue;
        }
        let hidpp = report_descriptor(&node.syspath).is_some_and(|d| speaks_hidpp(&d));
        println!(
            "{} {:?} {:04x}:{:04x} {:?}, HID++ collection: {hidpp}",
            node.devnode.display(),
            info.bus,
            info.vendor,
            info.product,
            info.name
        );
        let mut ctx =
            Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
        match ctx.add_node(&node.devnode) {
            Ok(indices) if indices.is_empty() => println!("  add_node: nothing usable"),
            Ok(indices) => {
                for i in indices {
                    let d = &ctx.devices()[i];
                    println!(
                        "  add_node: {:?}, driver {}, slot {:?}",
                        d.device().name,
                        d.device().driver,
                        d.slot()
                    );
                }
            }
            Err(err) => println!("  add_node: {err}"),
        }
    }
}

// ======================================= a sleeping Unifying mouse, timed ==
//
// Each time the MX Vertical and MX Master had dozed off, a ping got HID++ 1.0
// error 9 at once and they had to be moved before they'd answer. Whether wake
// should retry 9 depends on whether one ever turns into an answer on its own.

/// What one raw ping got back.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PingOutcome {
    Answer { major: u8, minor: u8 },
    Hidpp10Error(u8),
    Nothing,
}

/// One mouse being pinged: its node, and what its pings have got so far.
struct Pinged {
    label: &'static str,
    dev: HidrawDevice,
    swid: u8,
    last: Option<PingOutcome>,
    tally: Vec<(PingOutcome, usize)>,
    first_answer: Option<Duration>,
}

impl Pinged {
    /// One raw ping at 0xff, waiting up to `wait` for its answer. Prints
    /// the outcome when it differs from the last one.
    fn ping(&mut self, since: Instant, wait: Duration) {
        self.swid = self.swid % 15 + 1;
        let function = 0x10 | self.swid;
        let sent = since.elapsed();
        self.dev
            .write_output_report(&[0x10, DEVICE_INDEX_WIRED, 0x00, function, 0x00, 0x00, 0x5a])
            .unwrap_or_else(|err| panic!("{}: write the ping: {err}", self.label));
        let deadline = Instant::now() + wait;
        let mut buf = [0u8; 20];
        let mut outcome = PingOutcome::Nothing;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let n = match self.dev.read_input_report_timeout(&mut buf, left) {
                Ok(n) => n,
                Err(Error::Timeout { .. }) => break,
                Err(err) => panic!("{}: reading: {err}", self.label),
            };
            let r = &buf[..n];
            if n < 7 || !matches!(r[0], 0x10 | 0x11) {
                continue;
            }
            if r[2] == 0x00 && r[3] == function && r[6] == 0x5a {
                outcome = PingOutcome::Answer {
                    major: r[4],
                    minor: r[5],
                };
                break;
            }
            if r[2] == 0x8f && r[3] == 0x00 && r[4] == function {
                outcome = PingOutcome::Hidpp10Error(r[5]);
                break;
            }
        }
        if self.last.as_ref() != Some(&outcome) {
            println!("{} +{:>5} ms: {outcome:?}", self.label, sent.as_millis());
        }
        if matches!(outcome, PingOutcome::Answer { .. }) && self.first_answer.is_none() {
            self.first_answer = Some(sent);
        }
        match self.tally.iter_mut().find(|(o, _)| *o == outcome) {
            Some((_, n)) => *n += 1,
            None => self.tally.push((outcome.clone(), 1)),
        }
        self.last = Some(outcome);
    }
}

#[test]
#[ignore = "requires the Unifying mice asleep and left untouched; only reads"]
fn measure_how_a_sleeping_unifying_mouse_answers_pings() {
    // Measures, asserts nothing. An answer at +0 ms means it wasn't asleep.
    // Both mice in turn from one thread, each pinged every 250 ms, so "+5 s"
    // is the same moment for both. Not from two threads: two dj children of
    // one receiver written at once, one write got EPIPE.
    const ROUND: Duration = Duration::from_millis(250);
    let _guard = hidpp_lock();
    let mut mice: Vec<Pinged> = [("MX Vertical", 0x407b), ("MX Master", 0x4041)]
        .into_iter()
        .filter_map(|(label, product)| match hidpp_node(0x046d, product) {
            Some(path) => Some(Pinged {
                label,
                dev: HidrawDevice::open(&path).expect("open"),
                swid: 0,
                last: None,
                tally: Vec::new(),
                first_answer: None,
            }),
            None => {
                println!("{label}: no HID++ node for 046d:{product:04x}");
                None
            }
        })
        .collect();
    assert!(!mice.is_empty(), "no Unifying mouse to measure");
    let wait = ROUND / mice.len() as u32;
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(10) {
        let round = Instant::now();
        for mouse in &mut mice {
            let turn = Instant::now();
            mouse.ping(since, wait);
            std::thread::sleep(wait.saturating_sub(turn.elapsed()));
        }
        std::thread::sleep(ROUND.saturating_sub(round.elapsed()));
    }
    for m in &mice {
        println!(
            "{}: {:?}; first answer {:?}",
            m.label, m.tally, m.first_answer
        );
    }
}

// ============================================================ Razer ======
//
// Reads only: every request has bit 7 set. Runs on whichever Razer mice are
// plugged in, on the cable or through the Pro Click's receiver.

/// The Razer PIDs with a `.device` file.
const RAZER_MICE: [(u16, &str); 4] = [
    (0x0098, "DeathAdder Essential"),
    (0x0099, "Basilisk V3"),
    (0x00c7, "Pro Click V2 Vertical"),
    (0x00c8, "Pro Click V2 Vertical receiver"),
];

/// Every Razer config node present, picked by descriptor from sysfs.
fn razer_config_nodes() -> Vec<(PathBuf, &'static str)> {
    enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter_map(|node| {
            let (vendor, product) = usb_ids(&node.syspath)?;
            if vendor != razer::VENDOR_RAZER {
                return None;
            }
            let (_, name) = RAZER_MICE.iter().find(|(pid, _)| *pid == product)?;
            let descriptor = ReportDescriptor::parse(&report_descriptor(&node.syspath)?).ok()?;
            Razer::is_config_node(&descriptor).then_some((node.devnode, *name))
        })
        .collect()
}

/// `f` on every Razer config node present; at least one must be.
fn each_razer(f: impl Fn(&mut Razer<'_>, &str)) {
    let nodes = razer_config_nodes();
    assert!(
        !nodes.is_empty(),
        "no Razer config node; is one plugged in?"
    );
    for (path, name) in nodes {
        println!("{name}: {}", path.display());
        let mut dev = HidrawDevice::open(&path).unwrap_or_else(|err| panic!("{name}: {err}"));
        f(&mut Razer::new(&mut dev), name);
    }
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_exchange_reads_the_firmware() {
    each_razer(|io, name| {
        let answer = io
            .exchange(&razer::get_firmware().unwrap())
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        assert_eq!(answer.args.len(), 2, "{name}: {answer:02x?}");
        println!("  firmware {}.{}", answer.args[0], answer.args[1]);
    });
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_exchange_reads_a_stage_table_that_decodes() {
    each_razer(|io, name| {
        let answer = io
            .exchange(&razer::get_stages(razer::VARSTORE).unwrap())
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let stages =
            razer::decode_stages(&answer.args).unwrap_or_else(|err| panic!("{name}: {err}"));
        println!("  stage {} of {:?}", stages.active, stages.dpis);
    });
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_exchange_maps_not_supported_to_unsupported() {
    // Standard-family LED brightness (03/83): not supported on every Razer so far.
    let request = razer::Report::request((0x03, 0x83), 0x03, &[razer::VARSTORE, 0x04]).unwrap();
    each_razer(|io, name| {
        let result = io.exchange(&request);
        assert!(
            matches!(result, Err(Error::Unsupported(_))),
            "{name}: {result:?}"
        );
    });
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_exchange_maps_failure_to_a_commit_error() {
    // LED 00's brightness answers failure on every Razer so far.
    let request = razer::get_brightness(0x00).unwrap();
    each_razer(|io, name| {
        let result = io.exchange(&request);
        assert!(
            matches!(result, Err(Error::Commit(_))),
            "{name}: {result:?}"
        );
    });
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_exchange_keeps_up_over_many_requests() {
    // Alternating commands, so an answer left over from the one before would
    // fail check_answer's echo.
    each_razer(|io, name| {
        for i in 0..50 {
            let request = if i % 2 == 0 {
                razer::get_firmware().unwrap()
            } else {
                razer::get_poll_rate().unwrap()
            };
            io.exchange(&request)
                .unwrap_or_else(|err| panic!("{name}: request {i}: {err}"));
        }
    });
}

/// `f` on every Razer config node present, with its `.device` entry and the
/// node's HID info; at least one must be.
fn each_listed_razer(
    f: impl Fn(&mut Razer<'_>, &libpipsqueak::DeviceEntry, &libpipsqueak::HidInfo, PathBuf),
) {
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let nodes = razer_config_nodes();
    assert!(
        !nodes.is_empty(),
        "no Razer config node; is one plugged in?"
    );
    for (path, name) in nodes {
        println!("{name}: {}", path.display());
        let mut dev = HidrawDevice::open(&path).unwrap_or_else(|err| panic!("{name}: {err}"));
        let info = dev.info().clone();
        let entry = db
            .find(BusType::Usb, info.vendor, info.product)
            .unwrap_or_else(|| panic!("{name}: no .device entry"))
            .clone();
        f(&mut Razer::new(&mut dev), &entry, &info, path);
    }
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_read_device_matches_the_device_file() {
    each_listed_razer(|io, entry, info, path| {
        let model = razer::Model::from_entry(entry).expect("the shipped file loads");
        let device = razer::read_device(io, &model, &entry.name, info, path)
            .unwrap_or_else(|err| panic!("{}: {err}", entry.name));
        assert_eq!(device.driver, "razer");
        assert!(!device.firmware_version.is_empty(), "{}", entry.name);
        assert_eq!(device.profiles.len(), 1);

        let profile = &device.profiles[0];
        assert!(
            razer::REPORT_RATES.contains(&profile.report_rate),
            "{}: {} Hz",
            entry.name,
            profile.report_rate
        );
        assert!(profile.resolutions.len() >= model.stages, "{}", entry.name);
        let active: Vec<u32> = profile
            .resolutions
            .iter()
            .filter(|r| r.is_active)
            .map(|r| r.index)
            .collect();
        assert_eq!(active.len(), 1, "{}: active {active:?}", entry.name);
        assert_eq!(profile.leds.len(), model.leds.len(), "{}", entry.name);
        assert_eq!(profile.buttons.len(), model.buttons.len(), "{}", entry.name);

        let enabled: Vec<String> = profile
            .resolutions
            .iter()
            .filter(|r| !r.is_disabled)
            .map(|r| format!("{:?}{}", r.dpi, if r.is_active { "*" } else { "" }))
            .collect();
        println!(
            "  fw {}, {} Hz, stages {enabled:?} of {} slots",
            device.firmware_version,
            profile.report_rate,
            profile.resolutions.len()
        );
        for (led, spec) in profile.leds.iter().zip(&model.leds) {
            println!(
                "  led {:02x} {}: {:?} {:?} at {}",
                spec.id, spec.name, led.mode, led.color, led.brightness
            );
        }
        for (button, id) in profile.buttons.iter().zip(&model.buttons) {
            println!("  button {id:02x}: {:?}", button.action);
        }
    });
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_read_device_unlisted_reads_without_asking_for_leds() {
    // The second tier's read: no file, so no LED or button requests and
    // read-only lists.
    each_listed_razer(|io, entry, info, path| {
        let device = razer::read_device(io, &razer::Model::unlisted(), &entry.name, info, path)
            .unwrap_or_else(|err| panic!("{}: {err}", entry.name));
        let profile = &device.profiles[0];
        assert!(profile.leds.is_empty(), "{}", entry.name);
        assert!(profile.buttons.is_empty(), "{}", entry.name);
        assert_eq!(
            profile.report_rates,
            [profile.report_rate],
            "{}",
            entry.name
        );
        assert!(
            profile.resolutions.iter().all(|r| !r.is_disabled),
            "{}: no padding",
            entry.name
        );
        for res in &profile.resolutions {
            assert_eq!(
                res.dpis,
                [res.dpi.x()],
                "{}: resolution {}",
                entry.name,
                res.index
            );
        }
    });
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_probe_claims_each_config_node_as_its_device_file_says() {
    // As the daemon calls it: the shipped database, the real node, no slot.
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let nodes = razer_config_nodes();
    assert!(
        !nodes.is_empty(),
        "no Razer config node; is one plugged in?"
    );
    for (path, name) in nodes {
        let mut dev = HidrawDevice::open(&path).unwrap_or_else(|err| panic!("{name}: {err}"));
        let info = dev.info().clone();
        let entry = db
            .find(BusType::Usb, info.vendor, info.product)
            .unwrap_or_else(|| panic!("{name}: no .device entry"))
            .clone();
        let result = RazerDriver
            .probe(ProbeContext {
                entry: &entry,
                hidraw: &mut dev,
                slot: None,
            })
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let device = &result.device;
        assert_eq!(device.name, entry.name, "{name}");
        assert_eq!(device.driver, "razer", "{name}");
        assert_eq!(device.devnode.as_deref(), Some(path.as_path()), "{name}");
        assert_eq!(device.device_type, entry.device_type, "{name}");
        println!(
            "{name}: probed as {:?}, fw {}, {} Hz",
            device.name, device.firmware_version, device.profiles[0].report_rate
        );
    }
}

#[test]
#[ignore = "requires a Razer mouse"]
fn razer_reload_drops_staged_changes_without_writing() {
    // Stage a DPI and a report-rate change, never commit, reload: both go
    // back to what the mouse holds. Nothing here writes to the mouse.
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let nodes = razer_config_nodes();
    assert!(
        !nodes.is_empty(),
        "no Razer config node; is one plugged in?"
    );
    for (path, name) in nodes {
        let mut dev = HidrawDevice::open(&path).unwrap_or_else(|err| panic!("{name}: {err}"));
        let info = dev.info().clone();
        let entry = db
            .find(BusType::Usb, info.vendor, info.product)
            .unwrap_or_else(|| panic!("{name}: no .device entry"))
            .clone();
        let libpipsqueak::ProbeResult {
            mut device,
            mut backend,
        } = RazerDriver
            .probe(ProbeContext {
                entry: &entry,
                hidraw: &mut dev,
                slot: None,
            })
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let before = device.clone();

        let profile = &mut device.profiles[0];
        let active = profile
            .resolutions
            .iter()
            .position(|r| r.is_active)
            .expect("an active resolution");
        let res = &mut profile.resolutions[active];
        let other = *res
            .dpis
            .iter()
            .find(|&&d| d != res.dpi.x())
            .expect("another DPI");
        res.set_dpi(Dpi::Single(other)).unwrap();
        let rate = *profile
            .report_rates
            .iter()
            .find(|&&r| r != profile.report_rate)
            .expect("another rate");
        profile.set_report_rate(rate).unwrap();
        assert!(
            device.profiles[0].is_dirty,
            "{name}: staging marks it dirty"
        );

        backend
            .reload(&mut device, &mut dev)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let stages = |d: &libpipsqueak::Device| -> Vec<(Dpi, bool, bool, bool)> {
            d.profiles[0]
                .resolutions
                .iter()
                .map(|r| (r.dpi, r.is_active, r.is_disabled, r.is_dirty))
                .collect()
        };
        let leds =
            |d: &libpipsqueak::Device| -> Vec<(libpipsqueak::LedMode, libpipsqueak::Color, u32)> {
                d.profiles[0]
                    .leds
                    .iter()
                    .map(|l| (l.mode, l.color, l.brightness))
                    .collect()
            };
        assert_eq!(stages(&device), stages(&before), "{name}: DPI back");
        assert_eq!(
            device.profiles[0].report_rate, before.profiles[0].report_rate,
            "{name}: rate back"
        );
        assert_eq!(leds(&device), leds(&before), "{name}");
        assert_eq!(
            device.device_type, before.device_type,
            "{name}: kept the file's type"
        );
        assert!(!device.profiles[0].is_dirty, "{name}");
        println!("{name}: staged {other} DPI and {rate} Hz, reload put them back");
    }
}

#[test]
#[ignore = "requires a Razer mouse"]
fn a_razer_node_added_to_a_context_comes_up_under_the_razer_driver() {
    // End to end, as the daemon does it: shipped database, builtin registry.
    let mut ctx =
        Context::with_data_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices")).unwrap();
    let nodes = razer_config_nodes();
    assert!(
        !nodes.is_empty(),
        "no Razer config node; is one plugged in?"
    );
    for (path, name) in nodes {
        let index = ctx
            .add_hidraw(&path)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let device = ctx.devices()[index].device();
        assert_eq!(device.driver, "razer", "{name}");
        println!("{name}: {:?} as device {index}", device.name);
    }
}

#[test]
#[ignore = "requires a Razer mouse"]
fn an_unlisted_razer_is_claimed_read_only() {
    // No .device files, so the claim decides. One stage read per node, and
    // the commit is refused before anything goes out.
    let mut ctx = empty_db_context();
    let nodes = razer_config_nodes();
    assert!(
        !nodes.is_empty(),
        "no Razer config node; is one plugged in?"
    );
    for (path, name) in nodes {
        let index = ctx
            .add_hidraw(&path)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let mouse = &mut ctx.devices_mut()[index];
        let device = mouse.device();
        assert_eq!(device.driver, "razer", "{name}");
        assert_eq!(device.device_type, DeviceType::Mouse, "{name}");
        assert!(
            device.name.starts_with("Razer "),
            "{name}: {:?}",
            device.name
        );
        assert!(
            !device.name.starts_with("Razer Razer "),
            "{name}: {:?}",
            device.name
        );
        let profile = &device.profiles[0];
        assert!(profile.leds.is_empty(), "{name}");
        assert_eq!(profile.report_rates, [profile.report_rate], "{name}");
        let rate = profile.report_rate;
        let stages: Vec<_> = profile.resolutions.iter().map(|r| r.dpi).collect();
        println!(
            "{name}: claimed as {:?}, {rate} Hz, {stages:?}",
            device.name
        );

        mouse.device_mut().profiles[0]
            .set_report_rate(rate)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let result = mouse.commit();
        assert!(
            matches!(result, Err(Error::Unsupported(_))),
            "{name}: {result:?}"
        );
        assert!(mouse.device().profiles[0].has_changes(), "{name}");
        mouse.reload().unwrap_or_else(|err| panic!("{name}: {err}"));
        let profile = &mouse.device().profiles[0];
        assert_eq!(profile.report_rate, rate, "{name}");
        let after: Vec<_> = profile.resolutions.iter().map(|r| r.dpi).collect();
        assert_eq!(after, stages, "{name}");
    }
}

#[test]
#[ignore = "requires a Razer mouse"]
fn each_razer_mouse_has_one_config_node_and_a_boot_mouse() {
    // What claim gates on, from sysfs: nothing is opened, so the udev rule's
    // scoping doesn't matter. A second config node would add the mouse twice.
    let mut mice: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
    for node in enumerate().expect("enumerate should work on a live system") {
        let Some((vendor, product)) = usb_ids(&node.syspath) else {
            continue;
        };
        if vendor != razer::VENDOR_RAZER || !RAZER_MICE.iter().any(|(pid, _)| *pid == product) {
            continue;
        }
        let usb = std::fs::canonicalize(node.syspath.join("device/../.."))
            .unwrap_or_else(|err| panic!("{}: {err}", node.syspath.display()));
        let bytes = report_descriptor(&node.syspath)
            .unwrap_or_else(|| panic!("{}: no descriptor", node.devnode.display()));
        let descriptor = ReportDescriptor::parse(&bytes)
            .unwrap_or_else(|err| panic!("{}: {err}", node.devnode.display()));
        let config = mice.entry(usb).or_default();
        if Razer::is_config_node(&descriptor) {
            config.push(node.devnode);
        }
    }
    assert!(!mice.is_empty(), "no Razer mouse; is one plugged in?");
    for (usb, config) in &mice {
        println!("{}: config {config:?}", usb.display());
        assert_eq!(config.len(), 1, "{}: {config:?}", usb.display());
        assert!(
            razer::has_boot_mouse_interface(usb),
            "{}: no boot mouse interface",
            usb.display()
        );
    }
}

/// Wired Scimitar Pro RGB.
const SCIMITAR_PRO: (u16, u16) = (0x1b1c, 0x1b3e);

#[test]
#[ignore = "requires a Corsair Scimitar Pro"]
fn the_scimitars_reply_node_is_its_other_node() {
    // From sysfs, nothing opened. It has two nodes: one takes commands, so
    // replies have to be on the other.
    let (config, other): (Vec<_>, Vec<_>) = enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| usb_ids(&node.syspath) == Some(SCIMITAR_PRO))
        .partition(|node| {
            let bytes = report_descriptor(&node.syspath)
                .unwrap_or_else(|| panic!("{}: no descriptor", node.devnode.display()));
            CorsairNxp::is_config_node(&ReportDescriptor::parse(&bytes).unwrap())
        });
    let ([config], [other]) = (&config[..], &other[..]) else {
        panic!("want one node of each kind, got {config:?} and {other:?}; is it plugged in?");
    };
    println!(
        "commands {}, replies {}",
        config.devnode.display(),
        other.devnode.display()
    );
    assert_eq!(
        corsair_nxp::reply_node(&config.devnode).as_ref(),
        Some(&other.devnode)
    );
}

/// Its command node, then its reply node. `None` if either is missing or won't
/// open yet.
fn find_scimitar() -> Option<(HidrawDevice, HidrawDevice)> {
    let config = enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| usb_ids(&node.syspath) == Some(SCIMITAR_PRO))
        .find(|node| {
            report_descriptor(&node.syspath).is_some_and(|bytes| {
                CorsairNxp::is_config_node(&ReportDescriptor::parse(&bytes).unwrap())
            })
        })?;
    let replies = corsair_nxp::reply_node(&config.devnode)?;
    Some((
        HidrawDevice::open(&config.devnode).ok()?,
        HidrawDevice::open(replies).ok()?,
    ))
}

fn open_scimitar() -> (HidrawDevice, HidrawDevice) {
    find_scimitar().expect("no Scimitar Pro; is it plugged in, with the dev udev rule?")
}

/// Reads only.
#[test]
#[ignore = "requires a Corsair Scimitar Pro"]
fn the_scimitar_identifies_itself() {
    let (mut commands, mut replies) = open_scimitar();
    let ident = CorsairNxp::new(&mut commands, &mut replies)
        .ident()
        .unwrap();
    println!("{ident:x?}, {} Hz", ident.report_rate().unwrap());
    assert_eq!((ident.vendor, ident.product), SCIMITAR_PRO);
    // Not pinned to 3.14, so a firmware update doesn't fail it.
    assert_ne!(ident.firmware, 0);
}

/// Reads only. Settings can change, so this checks ranges, not values.
#[test]
#[ignore = "requires a Corsair Scimitar Pro"]
fn the_scimitars_stages_are_readable() {
    let (mut commands, mut replies) = open_scimitar();
    let mut mouse = CorsairNxp::new(&mut commands, &mut replies);
    let active = mouse.active_stage().unwrap();
    let mask = mouse.stage_mask().unwrap();
    println!("active {active}, mask {mask:06b}");
    assert!(active < corsair_nxp::NUM_STAGES);
    assert_eq!(mask >> corsair_nxp::NUM_STAGES, 0);
    for n in 0..corsair_nxp::NUM_STAGES {
        let stage = mouse.stage(n).unwrap();
        println!("{n}: {stage:?}");
        // 16000 is ckb-next's limit for this model.
        for dpi in [stage.x, stage.y] {
            assert!((100..=16000).contains(&dpi), "stage {n}: {stage:?}");
        }
    }
}

/// Reads only. Interface 0 comes first, to be turned down.
#[test]
#[ignore = "requires a Corsair Scimitar Pro"]
fn the_scimitar_probes_and_reloads() {
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db
        .find(BusType::Usb, SCIMITAR_PRO.0, SCIMITAR_PRO.1)
        .expect("a .device entry for the Scimitar");
    let (mut commands, mut replies) = open_scimitar();

    let refused = CorsairNxpDriver.probe(ProbeContext {
        entry,
        hidraw: &mut replies,
        slot: None,
    });
    assert!(matches!(refused, Err(Error::ProbeFailed { .. })));

    let mut result = CorsairNxpDriver
        .probe(ProbeContext {
            entry,
            hidraw: &mut commands,
            slot: None,
        })
        .expect("probe");
    println!("{:#?}", result.device);
    assert_eq!(result.device.name, entry.name);
    assert_eq!(result.device.devnode.as_deref(), Some(commands.path()));
    assert_eq!(result.device.profiles[0].resolutions.len(), 5);

    // Through the backend's own interface 0.
    let probed = format!("{:?}", result.device);
    result
        .backend
        .reload(&mut result.device, &mut commands)
        .expect("reload");
    assert_eq!(format!("{:?}", result.device), probed);
}

/// The part of a stage reply with settings in it.
const SCIMITAR_STAGE_LEN: usize = 12;

/// Active stage, stage mask, and the start of every stage reply, unparsed.
type ScimitarSettings = (u8, u8, Vec<[u8; SCIMITAR_STAGE_LEN]>);

fn scimitar_settings(mouse: &mut CorsairNxp<'_>) -> Result<ScimitarSettings, Error> {
    let active = mouse.active_stage()?;
    let mask = mouse.stage_mask()?;
    let mut stages = Vec::new();
    for n in 0..corsair_nxp::NUM_STAGES {
        let args = [corsair_nxp::MOUSE_STAGE + n, corsair_nxp::BANK_LIVE];
        let reply = mouse.request(&corsair_nxp::get(corsair_nxp::FIELD_MOUSE, args))?;
        stages.push(reply[..SCIMITAR_STAGE_LEN].try_into().unwrap());
    }
    Ok((active, mask, stages))
}

fn print_scimitar_settings(when: &str, (active, mask, stages): &ScimitarSettings) {
    println!("{when}: active {active}, mask {mask:06b}");
    for (n, bytes) in stages.iter().enumerate() {
        println!("  {n}: {bytes:02x?}");
    }
}

/// Writes, but only what stage 5 already holds. A mouse that ignores the write
/// passes too. Not named after the Scimitar, so that filter stays read-only.
#[test]
#[ignore = "writes to a Corsair Scimitar Pro"]
fn corsair_nxp_takes_stage_5_back_unchanged() {
    const STAGE: u8 = 5;
    let (mut commands, mut replies) = open_scimitar();
    let mut mouse = CorsairNxp::new(&mut commands, &mut replies);

    let before = scimitar_settings(&mut mouse).unwrap();
    print_scimitar_settings("before", &before);

    let packet = corsair_nxp::set_stage(STAGE, &mouse.stage(STAGE).unwrap()).unwrap();
    println!("packet: {:02x?}", &packet[..SCIMITAR_STAGE_LEN]);
    assert_eq!(packet[0], corsair_nxp::CMD_SET);
    assert_eq!(
        packet[1..SCIMITAR_STAGE_LEN],
        before.2[usize::from(STAGE)][1..],
        "not what stage {STAGE} holds; nothing was sent"
    );
    mouse.send(&packet).unwrap();

    let after = scimitar_settings(&mut mouse).unwrap();
    assert_eq!(after, before, "the write changed something");
    println!("after: the same");
}

/// Stage 5 to 8000 DPI and back. The restore goes out before anything is
/// checked, so a failure still leaves the mouse as it was.
#[test]
#[ignore = "writes to a Corsair Scimitar Pro"]
fn corsair_nxp_changes_stage_5_and_restores_it() {
    const STAGE: u8 = 5;
    const DPI: u16 = 8000;
    let (mut commands, mut replies) = open_scimitar();
    let mut mouse = CorsairNxp::new(&mut commands, &mut replies);

    let before = scimitar_settings(&mut mouse).unwrap();
    print_scimitar_settings("before", &before);
    let original = mouse.stage(STAGE).unwrap();
    assert_ne!(original.x, DPI, "already {DPI}, left by a failed run?");
    let changed = corsair_nxp::Stage {
        x: DPI,
        y: DPI,
        ..original
    };
    let change = corsair_nxp::set_stage(STAGE, &changed).unwrap();
    let restore = corsair_nxp::set_stage(STAGE, &original).unwrap();

    let sent = mouse.send(&change);
    let during = scimitar_settings(&mut mouse);
    let restored = mouse.send(&restore);
    let after = scimitar_settings(&mut mouse);

    if let Ok(during) = &during {
        print_scimitar_settings("during", during);
    }
    if let Ok(after) = &after {
        print_scimitar_settings("after", after);
    }
    sent.expect("sending the change");
    restored.expect("sending the restore");
    let during = during.unwrap();
    assert_eq!(after.unwrap(), before, "not restored");
    assert_ne!(during, before, "the mouse ignored the write");

    // Only stage 5, and only its DPI.
    let mut want = before;
    want.2[usize::from(STAGE)][1..].copy_from_slice(&change[1..SCIMITAR_STAGE_LEN]);
    assert_eq!(during, want);
}

/// Switches the active stage for three seconds: the DPI light and the pointer
/// speed should change. Leave the DPI button alone meanwhile.
#[test]
#[ignore = "writes to a Corsair Scimitar Pro"]
fn corsair_nxp_switches_the_active_stage_and_back() {
    let (mut commands, mut replies) = open_scimitar();
    let mut mouse = CorsairNxp::new(&mut commands, &mut replies);

    let before = scimitar_settings(&mut mouse).unwrap();
    print_scimitar_settings("before", &before);
    let target = if before.0 == 2 { 1 } else { 2 };
    assert_ne!(before.1 & (1 << target), 0, "stage {target} is disabled");
    let change = corsair_nxp::set_active_stage(target).unwrap();
    let restore = corsair_nxp::set_active_stage(before.0).unwrap();

    println!("stage {target} for three seconds");
    let sent = mouse.send(&change);
    let during = scimitar_settings(&mut mouse);
    std::thread::sleep(Duration::from_secs(3));
    let restored = mouse.send(&restore);
    let after = scimitar_settings(&mut mouse);

    if let Ok(during) = &during {
        print_scimitar_settings("during", during);
    }
    if let Ok(after) = &after {
        print_scimitar_settings("after", after);
    }
    sent.expect("sending the change");
    restored.expect("sending the restore");
    let during = during.unwrap();
    assert_eq!(after.unwrap(), before, "not restored");
    assert_ne!(during, before, "the mouse ignored the write");
    assert_eq!(during, (target, before.1, before.2));
}

/// Whether live settings survive a replug. Either answer passes; it's printed.
/// Follow the prompts, a minute each.
#[test]
#[ignore = "writes to a Corsair Scimitar Pro, which has to be replugged"]
fn corsair_nxp_settings_across_a_replug() {
    const STAGE: u8 = 5;
    const DPI: u16 = 8000;
    const PROMPT: Duration = Duration::from_secs(60);

    fn wait_for<T>(mut poll: impl FnMut() -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + PROMPT;
        while Instant::now() < deadline {
            if let Some(got) = poll() {
                return Some(got);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        None
    }
    let plugged_in = || {
        enumerate()
            .expect("enumerate should work on a live system")
            .iter()
            .any(|node| usb_ids(&node.syspath) == Some(SCIMITAR_PRO))
    };

    let (mut commands, mut replies) = open_scimitar();
    let mut mouse = CorsairNxp::new(&mut commands, &mut replies);
    let before = scimitar_settings(&mut mouse).unwrap();
    print_scimitar_settings("before", &before);
    let original = mouse.stage(STAGE).unwrap();
    assert_ne!(original.x, DPI, "already {DPI}, left by a failed run?");
    let active = if before.0 == 2 { 1 } else { 2 };
    assert_ne!(before.1 & (1 << active), 0, "stage {active} is disabled");
    let changed = corsair_nxp::Stage {
        x: DPI,
        y: DPI,
        ..original
    };
    let restore = [
        corsair_nxp::set_stage(STAGE, &original).unwrap(),
        corsair_nxp::set_active_stage(before.0).unwrap(),
    ];

    let sent = mouse
        .send(&corsair_nxp::set_stage(STAGE, &changed).unwrap())
        .and_then(|()| mouse.send(&corsair_nxp::set_active_stage(active).unwrap()))
        .and_then(|()| scimitar_settings(&mut mouse));
    let mut want = before.clone();
    want.0 = active;
    want.2[usize::from(STAGE)][5..9].copy_from_slice(&[0x40, 0x1f, 0x40, 0x1f]);
    let took = sent.as_ref().is_ok_and(|got| *got == want);
    if took {
        println!("\n>>> unplug the Scimitar");
    }
    if !took || wait_for(|| (!plugged_in()).then_some(())).is_none() {
        for packet in &restore {
            mouse.send(packet).expect("restoring");
        }
        assert_eq!(scimitar_settings(&mut mouse).unwrap(), before);
        panic!("never unplugged, or the changes didn't take; restored. got {sent:x?}");
    }
    println!(">>> plug it back in");

    // The nodes can show up before udev has set their permissions, and before
    // the mouse answers.
    let (mut commands, mut replies, after) = wait_for(|| {
        let (mut commands, mut replies) = find_scimitar()?;
        let got = scimitar_settings(&mut CorsairNxp::new(&mut commands, &mut replies)).ok()?;
        Some((commands, replies, got))
    })
    .expect("it didn't come back, so nothing was restored");
    print_scimitar_settings("replugged", &after);

    let mut mouse = CorsairNxp::new(&mut commands, &mut replies);
    for packet in &restore {
        mouse.send(packet).expect("restoring");
    }
    let restored = scimitar_settings(&mut mouse).unwrap();
    print_scimitar_settings("restored", &restored);

    let stage = usize::from(STAGE);
    let verdict = |kept, lost| match (kept, lost) {
        (true, _) => "kept",
        (_, true) => "lost",
        _ => "something else",
    };
    println!(
        "stage {STAGE}'s DPI: {}; active stage: {}",
        verdict(
            after.2[stage] == want.2[stage],
            after.2[stage] == before.2[stage]
        ),
        verdict(after.0 == want.0, after.0 == before.0),
    );
    assert_eq!(restored, before, "not restored");
}

// ------------------------------------------------ Corsair Dark Core RGB Pro ---
//
// Replies don't say what they answer and every fd on the node sees them, so
// tests here hold `dark_core_lock`. None of them change a saved setting.

const DARK_CORE: (u16, u16) = (0x1b1c, 0x1b80);

static DARK_CORE_NODE: Mutex<()> = Mutex::new(());

fn dark_core_lock() -> MutexGuard<'static, ()> {
    DARK_CORE_NODE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Its config node, then the rest. From sysfs, nothing opened.
fn dark_core_nodes() -> (PathBuf, Vec<PathBuf>) {
    let (config, others): (Vec<_>, Vec<_>) = enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| usb_ids(&node.syspath) == Some(DARK_CORE))
        .partition(|node| {
            let bytes = report_descriptor(&node.syspath)
                .unwrap_or_else(|| panic!("{}: no descriptor", node.devnode.display()));
            CorsairBragi::is_config_node(&bytes)
        });
    let [config] = &config[..] else {
        panic!("want one config node, got {config:?}, others {others:?}; is it on its cable?");
    };
    let others = others.into_iter().map(|node| node.devnode).collect();
    (config.devnode.clone(), others)
}

fn open_dark_core(path: &Path) -> HidrawDevice {
    HidrawDevice::open(path).unwrap_or_else(|err| panic!("{err}; is the dev udev rule installed?"))
}

/// Reads only, and stays in the mode it's in.
#[test]
#[ignore = "requires a Corsair Dark Core RGB Pro"]
fn the_dark_cores_live_settings_are_readable() {
    let _lock = dark_core_lock();
    let (config, _) = dark_core_nodes();
    let mut node = open_dark_core(&config);
    let mut mouse = CorsairBragi::new(&mut node);

    let firmware = mouse.firmware().unwrap();
    let mode = mouse.mode().unwrap();
    let live = mouse.live().unwrap();
    println!("fw {firmware}, {mode:?} mode, {live:?}");
    // Not pinned to 5.0.41, so a firmware update doesn't fail it.
    assert_ne!(firmware, "0.0.0");
    assert!(live.stage < corsair_bragi::NUM_STAGES, "{live:?}");
    // 18000 is the sensor's limit.
    for dpi in [live.x, live.y] {
        assert!((100..=18000).contains(&dpi), "{live:?}");
    }
}

/// Goes into software mode and back, twice. The other nodes come first, to be
/// turned down.
#[test]
#[ignore = "requires a Corsair Dark Core RGB Pro"]
fn the_dark_core_probes_and_reloads() {
    let _lock = dark_core_lock();
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let entry = db
        .find(BusType::Usb, DARK_CORE.0, DARK_CORE.1)
        .expect("a .device entry for the Dark Core");
    let (config, others) = dark_core_nodes();

    assert!(!others.is_empty(), "no other node to turn down");
    for path in &others {
        let refused = CorsairBragiDriver.probe(ProbeContext {
            entry,
            hidraw: &mut open_dark_core(path),
            slot: None,
        });
        assert!(
            matches!(refused, Err(Error::ProbeFailed { .. })),
            "{} wasn't turned down",
            path.display()
        );
    }

    let mut node = open_dark_core(&config);
    let mode = CorsairBragi::new(&mut node).mode().unwrap();
    let live = CorsairBragi::new(&mut node).live().unwrap();
    println!("{mode:?} mode, {live:?}");

    let probed = CorsairBragiDriver.probe(ProbeContext {
        entry,
        hidraw: &mut node,
        slot: None,
    });
    // Before the unwrap: a failed probe has to put the mode back too.
    assert_eq!(CorsairBragi::new(&mut node).mode().unwrap(), mode);
    let mut result = probed.expect("probe");
    println!("{:#?}", result.device);

    let device = &result.device;
    assert_eq!(device.name, entry.name);
    assert_eq!(device.devnode.as_deref(), Some(node.path()));
    assert_eq!(device.profiles.len(), corsair_bragi::NUM_PROFILES);
    for profile in device.profiles.iter().filter(|p| !p.disabled) {
        assert!(!profile.name.is_empty());
        assert_eq!(
            profile.resolutions.len(),
            usize::from(corsair_bragi::NUM_STAGES)
        );
    }

    // The guess: the first saved profile with the live DPI. It can be wrong,
    // since they share some, but the active stage's DPI can't.
    assert_eq!(device.profiles.iter().filter(|p| p.is_active).count(), 1);
    let active = device.active_profile().unwrap();
    println!("active: {:?}", active.name);
    let stage = active
        .resolutions
        .iter()
        .find(|res| res.is_active)
        .expect("the active profile has an active stage");
    assert_eq!(
        (stage.dpi.x(), stage.dpi.y()),
        (live.x, live.y),
        "no saved profile matches {live:?}"
    );

    let before = format!("{:?}", result.device);
    let reloaded = result.backend.reload(&mut result.device, &mut node);
    assert_eq!(CorsairBragi::new(&mut node).mode().unwrap(), mode);
    reloaded.expect("reload");
    assert_eq!(format!("{:?}", result.device), before);
}
