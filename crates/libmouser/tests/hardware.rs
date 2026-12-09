//! Tests that need real hardware, all `#[ignore]`d. Needs the dev udev rule.
//!
//! ```text
//! cargo test --test hardware -- --ignored --nocapture
//! ```

#![cfg(feature = "udev")]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use libmouser::descriptor::ReportDescriptor;
use libmouser::driver::c18::{C18, Command, NUM_RESOLUTIONS, OP_SET_DPI_STAGE};
use libmouser::driver::keychron::{
    BaseInfo, Channel, DPI_MAX, DPI_STEP, Dialect, INFO_DPI_COUNT, Keychron, KeychronDriver,
    OP_GET_BASE_INFO, OP_GET_BUTTON, REPORT_RATES, Request,
};
use libmouser::driver::hidpp20::{
    DEVICE_INDEX_WIRED, FEATURE_ADJUSTABLE_DPI, FEATURE_COLOR_LED_EFFECTS,
    FEATURE_DEVICE_FW_VERSION, FEATURE_FEATURE_SET, FEATURE_ONBOARD_PROFILES, FEATURE_REPORT_RATE,
    FEATURE_ROOT, Hidpp20, Message,
};
use libmouser::enumerate::{HotplugEvent, Monitor, enumerate};
use libmouser::hid::HID_MAX_DESCRIPTOR_SIZE;
use libmouser::driver::ProbeContext;
use libmouser::{BusType, DeviceDb, Driver, Error, HidrawDevice};

/// Vendor and product of the development device.
const G502: (u16, u16) = (0x046d, 0xc08b);

/// From sysfs: `syspath/device` is the HID device that owns the descriptor.
fn report_descriptor(syspath: &Path) -> Option<Vec<u8>> {
    std::fs::read(syspath.join("device/report_descriptor")).ok()
}

/// `06 00 ff` (vendor page 0xFF00) and `85 10` (report 0x10). The boot-mouse node has neither.
fn speaks_hidpp(descriptor: &[u8]) -> bool {
    let has = |needle: &[u8]| descriptor.windows(needle.len()).any(|w| w == needle);
    has(&[0x06, 0x00, 0xff]) && has(&[0x85, 0x10])
}

/// Every node belonging to `vendor:product`.
fn nodes_for(vendor: u16, product: u16) -> Vec<PathBuf> {
    enumerate()
        .expect("enumerate should work on a live system")
        .into_iter()
        .filter(|node| match HidrawDevice::open(&node.devnode) {
            Ok(dev) => {
                let info = dev.info();
                info.vendor == vendor && info.product == product
            }
            Err(_) => false,
        })
        .map(|node| node.devnode)
        .collect()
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
            matches!(info.bus, BusType::Usb | BusType::Bluetooth | BusType::Unknown),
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

    let hidpp: Vec<_> = enumerate()
        .unwrap()
        .into_iter()
        .filter(|node| {
            HidrawDevice::open(&node.devnode)
                .is_ok_and(|d| (d.info().vendor, d.info().product) == G502)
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
    assert!(major >= 2, "expected HID++ 2.0 or later, got {major}.{minor}");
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

    assert!(!seen.is_empty(), "no hotplug events in 30s — did you unplug it?");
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
    HidrawDevice::open(&path).expect("data/udev/70-mouser-dev.rules should grant access")
}

#[test]
#[ignore = "requires the G502"]
fn request_round_trips_the_protocol_version() {
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    // The ping byte proves the reply is ours, not a stray notification.
    const PING: u8 = 0x5a;
    let request = Message::short(DEVICE_INDEX_WIRED, 0x00, 1, &[0x00, 0x00, PING]).unwrap();

    let reply = hidpp.request(&request).expect("the G502 answers a protocol ping");

    assert!(!reply.is_error(), "got an error reply: {reply:02x?}");
    assert_eq!(reply.device_index, DEVICE_INDEX_WIRED);
    assert_eq!(reply.feature_index, 0x00, "from the root feature");
    assert_eq!(reply.function, request.function, "function and swid echoed");
    assert_eq!(reply.params[2], PING, "our ping byte, echoed");

    let (major, minor) = (reply.params[0], reply.params[1]);
    println!("HID++ {major}.{minor}");
    assert!(major >= 2, "expected HID++ 2.0 or later, got {major}.{minor}");
}

#[test]
#[ignore = "requires the G502"]
fn request_accepts_a_long_reply_to_a_short_request() {
    // A 7-byte request always gets a 20-byte reply here.
    let mut dev = g502_hidpp_device();
    let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);

    let request = Message::short(DEVICE_INDEX_WIRED, 0x00, 1, &[0, 0, 0x5a]).unwrap();
    assert_eq!(request.params.len(), 3);

    let reply = hidpp.request(&request).unwrap();

    println!("sent {:#04x}, got {:#04x}", request.report_id, reply.report_id);
    assert_eq!(
        reply.params.len(),
        Message::param_len(reply.report_id).unwrap(),
        "the reply's params must match its own report id"
    );
}

#[test]
#[ignore = "requires the G502"]
fn request_surfaces_a_device_error_rather_than_timing_out() {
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
    // The other node is the boot mouse: no report IDs, so no 0x10. write(2)
    // still succeeds and nothing ever answers. This forces the timeout, and it's
    // how probe rejects the wrong node.
    let hidpp = hidpp_node(G502.0, G502.1).expect("no HID++ node found");
    let plain = nodes_for(G502.0, G502.1)
        .into_iter()
        .find(|path| *path != hidpp)
        .expect("the G502 should present a second, non-HID++ node");

    println!("probing {} (expected to be silent)", plain.display());

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = HidrawDevice::open(&plain).and_then(|mut dev| {
            let mut hidpp = Hidpp20::new(&mut dev, DEVICE_INDEX_WIRED);
            let request = Message::short(DEVICE_INDEX_WIRED, 0x00, 1, &[0, 0, 0x5a])?;
            hidpp.request(&request)
        });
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
    assert_eq!(nodes.len(), 3, "expected three nodes, found {}", nodes.len());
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
             sudo install -m 644 data/udev/70-mouser-dev.rules /etc/udev/rules.d/\n    \
             sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=hidraw",
            devnode.display()
        )
    });

    let info = dev.info();
    println!("{:04x}:{:04x} {:?} at {:?}", info.vendor, info.product, info.name, info.phys);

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
             sudo install -m 644 data/udev/70-mouser-dev.rules /etc/udev/rules.d/",
            devnode.display()
        )
    })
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
        let Ok(mut dev) = HidrawDevice::open(&devnode) else {
            eprintln!("{}: no permission, skipping", devnode.display());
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

        println!("{}: {} bytes agree", node.devnode.display(), from_ioctl.len());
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
// Only keychron_set_dpi_round_trips writes, and it puts back what it changed.
// Close the configurator first, or its requests and ours share the node and
// confuse each other's replies.

const M5_8K: (u16, u16) = (0x3434, 0xd048);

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
                Ok(claimed) => {
                    println!("{}: claimed {claimed}", node.devnode.display());
                    claimed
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
    HidrawDevice::open(&path).expect("data/udev/70-mouser-dev.rules should grant access")
}

/// The live version of the unit test: of every node with the M5 8K's vid/pid,
/// `speaks_keychron` says yes to exactly one, and errors on none.
#[test]
#[ignore = "requires the M5 8K"]
fn keychron_speaks_keychron_claims_one_node() {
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
        let yes = Keychron::speaks_keychron(&dev)
            .unwrap_or_else(|err| panic!("{}: {err}", node.devnode.display()));
        println!("{}: {yes}", node.devnode.display());
        if yes {
            claimed.push(node.devnode);
        }
    }
    assert_eq!(seen, 5, "the M5 8K wired has five nodes");
    assert_eq!(claimed.len(), 1, "claimed {claimed:?}");
}

#[test]
#[ignore = "requires the M5 8K"]
fn keychron_descriptor_reads_back() {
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
    const SEEN: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x08, 0x09, 0x0a, 0x0b];
    let mut dev = m5_8k_device();
    let mut mouse = Keychron::new(&mut dev, Dialect::EightK);

    for index in 0x00..=0x0f {
        let request = Request::new(Channel::Long, OP_GET_BUTTON, &[index]).unwrap();
        match mouse.request(&request) {
            Ok(reply) => println!("{index:#04x}: {:02x?}", &reply[..8]),
            Err(err) => {
                println!("{index:#04x}: {err}");
                assert!(!SEEN.contains(&index), "{index:#04x} answered the configurator");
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
/// again. Run it alone: every open fd sees every reply, so a concurrent test's
/// base info read can take ours.
///
/// ```text
/// cargo test --test hardware keychron_set_dpi_round_trips -- --ignored --nocapture
/// ```
#[test]
#[ignore = "requires the M5 8K; writes DPI, then restores it"]
fn keychron_set_dpi_round_trips() {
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

    let mut guard = RestoreDpi { dev, levels: original.clone(), active };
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
    assert_eq!(&restored.dpi[..count], original.as_slice(), "levels after restore");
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
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    let nodes = enumerate().expect("enumerate");
    let present = |id: (u16, u16)| {
        nodes.iter().any(|n| {
            HidrawDevice::open(&n.devnode).is_ok_and(|d| (d.info().vendor, d.info().product) == id)
        })
    };
    // Wired first: with both plugged in, the cable is the one under test.
    let (model, name) = [(M5_8K, "Keychron M5 8K"), (ULTRA_LINK_8K, "Keychron Ultra-Link 8K")]
        .into_iter()
        .find(|&(id, _)| present(id))
        .expect("neither the M5 8K nor the Ultra-Link 8K is connected");
    println!("probing {name} ({:04x}:{:04x})", model.0, model.1);
    let entry = db.find(BusType::Usb, model.0, model.1).expect("a .device entry for it");

    let mut claimed = Vec::new();
    for node in nodes {
        let Ok(mut dev) = HidrawDevice::open(&node.devnode) else {
            continue;
        };
        if (dev.info().vendor, dev.info().product) != model {
            continue;
        }
        match KeychronDriver.probe(ProbeContext { entry, hidraw: &mut dev }) {
            Ok(result) => claimed.push((node.devnode, result.device)),
            Err(err @ Error::ProbeFailed { .. }) => println!("{}: {err}", node.devnode.display()),
            Err(err) => panic!("{}: {err}", node.devnode.display()),
        }
    }
    assert_eq!(claimed.len(), 1, "claimed {:?}", claimed.iter().map(|c| &c.0).collect::<Vec<_>>());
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
    assert_eq!(profile.report_rate, REPORT_RATES[usize::from(info.polling_wired)]);

    let dpis: Vec<u32> = profile.resolutions.iter().map(|r| r.dpi.x()).collect();
    let expected: Vec<u32> = info.dpi[..count].iter().map(|&d| u32::from(d)).collect();
    assert_eq!(dpis, expected, "resolutions vs base info");
    let active_res: Vec<u32> = profile.resolutions.iter().filter(|r| r.is_active).map(|r| r.index).collect();
    assert_eq!(active_res, vec![u32::from(info.active_dpi)]);

    assert_eq!(profile.buttons.len(), 8);
    for button in &profile.buttons {
        println!("button {}: {:?}", button.index, button.action);
    }
}
