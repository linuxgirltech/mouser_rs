//! Unit tests for `dbus::tree`, compiled into it via `#[path]`.
//!
//! `Tree::new` is pure. `export`/`unexport` serve onto a private session-bus
//! connection that requests no name, so nothing outside the test sees the
//! objects and tests running side by side don't collide: each connection
//! has its own object server.

use std::path::Path;
use std::sync::Arc;

use libpipsqueak::test_support::managed_device;
use libpipsqueak::{BusType, Button, ColorDepth, Device, Dpi, Led, ModelId, Profile, Resolution};
use zbus::Connection;

use super::*;
use crate::dbus::button::ButtonIface;
use crate::dbus::device::DeviceIface;
use crate::dbus::led::LedIface;
use crate::dbus::profile::ProfileIface;
use crate::dbus::resolution::ResolutionIface;
use crate::names::PATH_ROOT;

/// `profiles` profiles, each with 2 resolutions, 3 buttons and 1 LED.
fn device(devnode: Option<&str>, profiles: u32) -> Device {
    let mut device = Device::new(ModelId::new(BusType::Usb, 0x046d, 0xc08b), "fake", "none");
    device.devnode = devnode.map(Into::into);
    for p in 0..profiles {
        let mut profile = Profile::new(p);
        profile.resolutions = (0..2)
            .map(|r| Resolution::new(r, Dpi::Single(800), vec![400, 800]))
            .collect();
        profile.buttons = (0..3).map(|b| Button::new(b, vec![])).collect();
        profile.leds = vec![Led::new(0, vec![], ColorDepth::Rgb888)];
        device.profiles.push(profile);
    }
    device
}

fn at(rest: &str) -> String {
    format!("{PATH_ROOT}/{rest}")
}

fn strings(paths: &[OwnedObjectPath]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

// --- Tree::new ---

#[test]
fn the_device_path_is_named_by_id() {
    let tree = Tree::new("hidraw3", &device(None, 1)).unwrap();
    assert_eq!(tree.device.to_string(), at("device/hidraw3"));
}

#[test]
fn one_profile_tree_per_profile() {
    let tree = Tree::new("hidraw3", &device(None, 3)).unwrap();
    assert_eq!(tree.profiles.len(), 3);
    assert_eq!(
        strings(&tree.profile_paths()),
        [
            at("profile/hidraw3/p0"),
            at("profile/hidraw3/p1"),
            at("profile/hidraw3/p2")
        ]
    );
}

#[test]
fn a_profile_tree_lists_its_children() {
    let tree = Tree::new("hidraw3", &device(None, 2)).unwrap();
    let p1 = &tree.profiles[1];
    assert_eq!(p1.index, 1);
    assert_eq!(p1.path.to_string(), at("profile/hidraw3/p1"));
    assert_eq!(
        strings(&p1.resolutions),
        [
            at("resolution/hidraw3/p1/r0"),
            at("resolution/hidraw3/p1/r1")
        ]
    );
    assert_eq!(
        strings(&p1.buttons),
        [
            at("button/hidraw3/p1/b0"),
            at("button/hidraw3/p1/b1"),
            at("button/hidraw3/p1/b2")
        ]
    );
    assert_eq!(strings(&p1.leds), [at("led/hidraw3/p1/l0")]);
}

#[test]
fn paths_use_each_items_own_index() {
    // Not its position: a profile at index 4 is p4 even when it's the only one.
    let mut d = device(None, 0);
    let mut profile = Profile::new(4);
    profile.buttons = vec![Button::new(7, vec![])];
    d.profiles.push(profile);

    let tree = Tree::new("hidraw3", &d).unwrap();
    assert_eq!(tree.profiles[0].index, 4);
    assert_eq!(tree.profiles[0].path.to_string(), at("profile/hidraw3/p4"));
    assert_eq!(
        strings(&tree.profiles[0].buttons),
        [at("button/hidraw3/p4/b7")]
    );
}

#[test]
fn a_device_with_no_profiles_is_just_the_device() {
    let tree = Tree::new("hidraw3", &device(None, 0)).unwrap();
    assert!(tree.profiles.is_empty());
    assert!(tree.profile_paths().is_empty());
}

#[test]
fn a_receiver_slot_id_runs_through_every_path() {
    let tree = Tree::new("hidraw19_slot1", &device(None, 1)).unwrap();
    assert_eq!(tree.device.to_string(), at("device/hidraw19_slot1"));
    assert_eq!(
        tree.profiles[0].leds[0].to_string(),
        at("led/hidraw19_slot1/p0/l0")
    );
}

#[test]
fn an_id_that_is_not_a_path_element_is_an_error() {
    assert!(Tree::new("hid-raw.3", &device(None, 1)).is_err());
}

// --- export / unexport ---

async fn connection() -> Connection {
    Connection::session()
        .await
        .expect("these tests need a session bus ($DBUS_SESSION_BUS_ADDRESS)")
}

/// Every path in `tree` with the interface that belongs there.
async fn served(server: &ObjectServer, tree: &Tree) -> Vec<(String, bool)> {
    let mut found = vec![(
        tree.device.to_string(),
        server
            .interface::<_, DeviceIface>(&tree.device)
            .await
            .is_ok(),
    )];
    for p in &tree.profiles {
        found.push((
            p.path.to_string(),
            server.interface::<_, ProfileIface>(&p.path).await.is_ok(),
        ));
        for r in &p.resolutions {
            let ok = server.interface::<_, ResolutionIface>(r).await.is_ok();
            found.push((r.to_string(), ok));
        }
        for b in &p.buttons {
            let ok = server.interface::<_, ButtonIface>(b).await.is_ok();
            found.push((b.to_string(), ok));
        }
        for l in &p.leds {
            let ok = server.interface::<_, LedIface>(l).await.is_ok();
            found.push((l.to_string(), ok));
        }
    }
    found
}

fn missing(found: &[(String, bool)]) -> Vec<&str> {
    found
        .iter()
        .filter(|(_, ok)| !ok)
        .map(|(p, _)| p.as_str())
        .collect()
}

fn present(found: &[(String, bool)]) -> Vec<&str> {
    found
        .iter()
        .filter(|(_, ok)| *ok)
        .map(|(p, _)| p.as_str())
        .collect()
}

#[tokio::test]
async fn export_registers_the_device_under_its_id() {
    let conn = connection().await;
    let d = managed_device(device(Some("/dev/hidraw3"), 1), None);
    let reg = export(conn.object_server(), "hidraw3", d).await.unwrap();

    assert_eq!(reg.id, "hidraw3");
    assert_eq!(reg.path.to_string(), at("device/hidraw3"));
    assert_eq!(reg.devnode.as_deref(), Some(Path::new("/dev/hidraw3")));
}

#[tokio::test]
async fn export_copies_out_a_receiver_devices_devnode() {
    let conn = connection().await;
    let d = managed_device(device(Some("/dev/hidraw19"), 1), Some(2));
    let reg = export(conn.object_server(), "hidraw19_slot2", d)
        .await
        .unwrap();
    assert_eq!(reg.devnode.as_deref(), Some(Path::new("/dev/hidraw19")));
}

#[tokio::test]
async fn export_serves_every_object_in_the_tree() {
    let conn = connection().await;
    let server = conn.object_server();
    let d = device(Some("/dev/hidraw3"), 2);
    let tree = Tree::new("hidraw3", &d).unwrap();
    export(server, "hidraw3", managed_device(d, None))
        .await
        .unwrap();

    let found = served(server, &tree).await;
    // 1 device + 2 × (profile + 2 resolutions + 3 buttons + 1 LED)
    assert_eq!(found.len(), 15);
    assert!(
        missing(&found).is_empty(),
        "not served: {:?}",
        missing(&found)
    );
}

#[tokio::test]
async fn the_device_object_lists_its_profiles() {
    let conn = connection().await;
    let server = conn.object_server();
    export(server, "hidraw3", managed_device(device(None, 2), None))
        .await
        .unwrap();

    let iface = server
        .interface::<_, DeviceIface>(at("device/hidraw3").as_str())
        .await
        .unwrap();
    assert_eq!(
        strings(&iface.get().await.profile_paths),
        [at("profile/hidraw3/p0"), at("profile/hidraw3/p1")]
    );
}

#[tokio::test]
async fn each_profile_object_lists_its_own_children() {
    let conn = connection().await;
    let server = conn.object_server();
    export(server, "hidraw3", managed_device(device(None, 2), None))
        .await
        .unwrap();

    let iface = server
        .interface::<_, ProfileIface>(at("profile/hidraw3/p1").as_str())
        .await
        .unwrap();
    let profile = iface.get().await;
    assert_eq!(profile.index, 1);
    assert_eq!(
        strings(&profile.resolution_paths),
        [
            at("resolution/hidraw3/p1/r0"),
            at("resolution/hidraw3/p1/r1")
        ]
    );
    assert_eq!(profile.button_paths.len(), 3);
    assert_eq!(strings(&profile.led_paths), [at("led/hidraw3/p1/l0")]);
}

#[tokio::test]
async fn leaf_objects_know_their_profile_and_index() {
    let conn = connection().await;
    let server = conn.object_server();
    export(server, "hidraw3", managed_device(device(None, 2), None))
        .await
        .unwrap();

    let r = server
        .interface::<_, ResolutionIface>(at("resolution/hidraw3/p1/r0").as_str())
        .await
        .unwrap();
    let b = server
        .interface::<_, ButtonIface>(at("button/hidraw3/p0/b2").as_str())
        .await
        .unwrap();
    let l = server
        .interface::<_, LedIface>(at("led/hidraw3/p1/l0").as_str())
        .await
        .unwrap();
    assert_eq!((r.get().await.profile, r.get().await.index), (1, 0));
    assert_eq!((b.get().await.profile, b.get().await.index), (0, 2));
    assert_eq!((l.get().await.profile, l.get().await.index), (1, 0));
}

#[tokio::test]
async fn every_object_shares_the_registrations_lock() {
    // One lock per device: a write through any object is seen by all.
    let conn = connection().await;
    let server = conn.object_server();
    let reg = export(server, "hidraw3", managed_device(device(None, 1), None))
        .await
        .unwrap();

    let dev = server
        .interface::<_, DeviceIface>(at("device/hidraw3").as_str())
        .await
        .unwrap();
    let led = server
        .interface::<_, LedIface>(at("led/hidraw3/p0/l0").as_str())
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&dev.get().await.device, &reg.device));
    assert!(Arc::ptr_eq(&led.get().await.device, &reg.device));
}

#[tokio::test]
async fn unexport_takes_every_object_down() {
    let conn = connection().await;
    let server = conn.object_server();
    let d = device(Some("/dev/hidraw3"), 2);
    let tree = Tree::new("hidraw3", &d).unwrap();
    let reg = export(server, "hidraw3", managed_device(d, None))
        .await
        .unwrap();

    unexport(server, &reg).await.unwrap();
    let found = served(server, &tree).await;
    assert!(
        present(&found).is_empty(),
        "still served: {:?}",
        present(&found)
    );
}

#[tokio::test]
async fn unexport_leaves_the_other_mouse_on_the_receiver() {
    let conn = connection().await;
    let server = conn.object_server();
    let first = device(Some("/dev/hidraw19"), 1);
    let second = device(Some("/dev/hidraw19"), 1);
    let second_tree = Tree::new("hidraw19_slot2", &second).unwrap();
    let reg = export(server, "hidraw19_slot1", managed_device(first, Some(1)))
        .await
        .unwrap();
    export(server, "hidraw19_slot2", managed_device(second, Some(2)))
        .await
        .unwrap();

    unexport(server, &reg).await.unwrap();
    let found = served(server, &second_tree).await;
    assert!(missing(&found).is_empty(), "lost: {:?}", missing(&found));
}

#[tokio::test]
async fn a_device_can_be_exported_again_after_unexport() {
    // Replug: same node, same id.
    let conn = connection().await;
    let server = conn.object_server();
    let reg = export(server, "hidraw3", managed_device(device(None, 1), None))
        .await
        .unwrap();
    unexport(server, &reg).await.unwrap();

    let d = device(None, 1);
    let tree = Tree::new("hidraw3", &d).unwrap();
    export(server, "hidraw3", managed_device(d, None))
        .await
        .unwrap();
    let found = served(server, &tree).await;
    assert!(
        missing(&found).is_empty(),
        "not served: {:?}",
        missing(&found)
    );
}
