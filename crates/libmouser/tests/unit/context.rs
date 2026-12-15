// Identity and removal on a Context, without hardware. Devices sit on
// /dev/null fds; nothing here reads or writes them.

use std::fs::File;
use std::path::Path;

use super::*;

struct NoBackend;

impl DeviceBackend for NoBackend {
    fn commit(&mut self, _: &mut Device, _: &mut HidrawDevice) -> Result<()> {
        Ok(())
    }
}

const RECEIVER: &str = "/dev/hidraw19";
const WIRED: &str = "/dev/hidraw10";
const OTHER_WIRED: &str = "/dev/hidraw11";

fn device(devnode: &str, slot: Option<u8>) -> ManagedDevice {
    let info = HidInfo {
        bus: BusType::Usb,
        vendor: 0x046d,
        product: 0xc548,
        name: "fake".to_string(),
        phys: "test".to_string(),
    };
    let hidraw = HidrawDevice::from_parts(File::open("/dev/null").unwrap(), devnode, info);
    let mut device = Device::new(ModelId::new(BusType::Usb, 0x046d, 0xb034), "fake", "none");
    device.devnode = Some(devnode.into());
    let result = ProbeResult {
        device,
        backend: Box::new(NoBackend),
    };
    ManagedDevice::from_probe(result, hidraw, slot)
}

fn context(devices: Vec<ManagedDevice>) -> Context {
    let mut ctx = Context::new(DeviceDb::new(), DriverRegistry::new());
    for d in devices {
        ctx.push_device(d);
    }
    ctx
}

/// Two mice on one receiver, and a wired mouse.
fn mixed() -> Context {
    context(vec![
        device(RECEIVER, Some(1)),
        device(RECEIVER, Some(2)),
        device(WIRED, None),
    ])
}

fn devnodes(ctx: &Context) -> Vec<(&Path, Option<u8>)> {
    ctx.devices()
        .iter()
        .map(|d| (d.device().devnode.as_deref().unwrap(), d.slot()))
        .collect()
}

// --- find_device ---

#[test]
fn each_slot_on_a_receiver_is_its_own_device() {
    let ctx = mixed();
    assert_eq!(ctx.find_device(Path::new(RECEIVER), Some(1)), Some(0));
    assert_eq!(ctx.find_device(Path::new(RECEIVER), Some(2)), Some(1));
}

#[test]
fn a_wired_device_is_found_with_no_slot() {
    assert_eq!(mixed().find_device(Path::new(WIRED), None), Some(2));
}

#[test]
fn a_lookup_without_a_slot_does_not_find_a_receiver_device() {
    // Comparing devnode alone would say yes here.
    assert_eq!(mixed().find_device(Path::new(RECEIVER), None), None);
}

#[test]
fn a_lookup_with_a_slot_does_not_find_a_wired_device() {
    assert_eq!(mixed().find_device(Path::new(WIRED), Some(1)), None);
}

#[test]
fn an_empty_slot_on_a_known_receiver_is_not_found() {
    assert_eq!(mixed().find_device(Path::new(RECEIVER), Some(3)), None);
}

#[test]
fn an_unknown_devnode_is_not_found() {
    assert_eq!(mixed().find_device(Path::new(OTHER_WIRED), None), None);
}

#[test]
fn an_empty_context_finds_nothing() {
    assert_eq!(context(vec![]).find_device(Path::new(WIRED), None), None);
}

// --- remove_devnode ---

#[test]
fn removing_a_receiver_drops_every_slot_on_it() {
    let mut ctx = mixed();
    assert!(ctx.remove_devnode(Path::new(RECEIVER)));
    assert_eq!(devnodes(&ctx), [(Path::new(WIRED), None)]);
}

#[test]
fn removing_a_wired_node_leaves_the_receiver_alone() {
    let mut ctx = mixed();
    assert!(ctx.remove_devnode(Path::new(WIRED)));
    assert_eq!(
        devnodes(&ctx),
        [
            (Path::new(RECEIVER), Some(1)),
            (Path::new(RECEIVER), Some(2))
        ]
    );
}

#[test]
fn the_devices_left_keep_their_order() {
    // Interleaved, so a remove that swaps the last element into the gap
    // (swap_remove) shows up as a reordering.
    let mut ctx = context(vec![
        device(RECEIVER, Some(1)),
        device(WIRED, None),
        device(RECEIVER, Some(2)),
        device(OTHER_WIRED, None),
    ]);
    assert!(ctx.remove_devnode(Path::new(RECEIVER)));
    assert_eq!(
        devnodes(&ctx),
        [(Path::new(WIRED), None), (Path::new(OTHER_WIRED), None)]
    );
}

#[test]
fn removing_an_unknown_devnode_is_false_and_changes_nothing() {
    let mut ctx = mixed();
    assert!(!ctx.remove_devnode(Path::new(OTHER_WIRED)));
    assert_eq!(ctx.devices().len(), 3);
}

#[test]
fn removing_the_same_devnode_twice_is_false_the_second_time() {
    let mut ctx = mixed();
    assert!(ctx.remove_devnode(Path::new(RECEIVER)));
    assert!(!ctx.remove_devnode(Path::new(RECEIVER)));
}

#[test]
fn a_device_removed_is_no_longer_found() {
    let mut ctx = mixed();
    ctx.remove_devnode(Path::new(RECEIVER));
    assert_eq!(ctx.find_device(Path::new(RECEIVER), Some(1)), None);
    // And the wired mouse moved down to index 0.
    assert_eq!(ctx.find_device(Path::new(WIRED), None), Some(0));
}

// --- take_devices: the daemon takes ownership ---

#[test]
fn take_devices_hands_over_every_device_in_order() {
    let mut ctx = mixed();
    let taken: Vec<_> = ctx
        .take_devices()
        .iter()
        .map(|d| (d.device().devnode.clone().unwrap(), d.slot()))
        .collect();
    assert_eq!(
        taken,
        [
            (RECEIVER.into(), Some(1)),
            (RECEIVER.into(), Some(2)),
            (WIRED.into(), None)
        ]
    );
}

#[test]
fn take_devices_leaves_the_context_empty() {
    let mut ctx = mixed();
    ctx.take_devices();
    assert!(ctx.devices().is_empty());
    assert_eq!(ctx.find_device(Path::new(WIRED), None), None);
}

#[test]
fn take_devices_twice_is_empty_the_second_time() {
    let mut ctx = mixed();
    assert_eq!(ctx.take_devices().len(), 3);
    assert!(ctx.take_devices().is_empty());
}

#[test]
fn devices_added_after_a_take_are_taken_next_time() {
    // Hotplug: probe one node, take what it found, and only that.
    let mut ctx = mixed();
    ctx.take_devices();
    ctx.push_device(device(OTHER_WIRED, None));
    let taken = ctx.take_devices();
    assert_eq!(taken.len(), 1);
    assert_eq!(
        taken[0].device().devnode.as_deref(),
        Some(Path::new(OTHER_WIRED))
    );
}

// --- add_node: failure without hardware ---

#[test]
fn add_node_on_a_missing_node_is_an_error_and_adds_nothing() {
    let mut ctx = mixed();
    assert!(ctx.add_node("/dev/hidraw-does-not-exist").is_err());
    assert_eq!(ctx.devices().len(), 3);
}

#[test]
fn add_node_on_something_that_is_not_hidraw_is_an_error() {
    // /dev/null opens but refuses the hidraw identity ioctl.
    let mut ctx = mixed();
    assert!(ctx.add_node("/dev/null").is_err());
    assert_eq!(ctx.devices().len(), 3);
}

// --- log_probe: how many were added. Log levels aren't checked here ---

fn logged(result: Result<Vec<usize>>) -> usize {
    Context::log_probe(Path::new("/dev/hidraw3"), result)
}

#[test]
fn log_probe_counts_a_wired_mouse_as_one() {
    assert_eq!(logged(Ok(vec![4])), 1);
}

#[test]
fn log_probe_counts_every_slot_a_receiver_added() {
    assert_eq!(logged(Ok(vec![2, 3, 4])), 3);
}

#[test]
fn log_probe_counts_a_receiver_with_nothing_usable_as_none() {
    assert_eq!(logged(Ok(vec![])), 0);
}

#[test]
fn log_probe_counts_every_error_as_none() {
    let errors = [
        Error::UnknownDevice("usb:1234:5678".into()),
        Error::UnknownDriver("nope".into()),
        Error::ProbeFailed {
            driver: "hidpp20".into(),
            message: "no answer".into(),
        },
        Error::PlainIo(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        Error::Other("anything else".into()),
    ];
    for err in errors {
        let shown = err.to_string();
        assert_eq!(logged(Err(err)), 0, "{shown}");
    }
}
