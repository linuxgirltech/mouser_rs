//! Unit tests for `names`, compiled into it via `#[path]`. pipsqueakd is a
//! binary, so integration tests can't reach it.
//!
//! The ids become object-path elements, which D-Bus limits to
//! `[A-Za-z0-9_]` and requires to be non-empty.

use std::path::Path;

use super::*;

fn id(devnode: &str, slot: Option<u8>) -> String {
    device_id(Some(Path::new(devnode)), slot, 0)
}

// --- wired, as ratbagd names them ---

#[test]
fn a_wired_device_is_its_node_name() {
    assert_eq!(id("/dev/hidraw3", None), "hidraw3");
}

#[test]
fn characters_a_path_element_cannot_hold_become_underscores() {
    assert_eq!(id("/dev/hid-raw.3", None), "hid_raw_3");
}

#[test]
fn no_devnode_falls_back_to_the_index() {
    assert_eq!(device_id(None, None, 4), "virtual4");
}

// --- behind a receiver ---

#[test]
fn a_receiver_device_has_its_slot_on_the_end() {
    assert_eq!(id("/dev/hidraw19", Some(1)), "hidraw19_slot1");
}

#[test]
fn two_mice_on_one_receiver_get_two_ids() {
    // The collision: both used to be `hidraw19`, and the second
    // registration replaced the first.
    assert_ne!(id("/dev/hidraw19", Some(1)), id("/dev/hidraw19", Some(2)));
}

#[test]
fn every_slot_on_a_receiver_is_distinct() {
    let mut ids: Vec<String> = (1..=6)
        .map(|slot| id("/dev/hidraw19", Some(slot)))
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 6, "{ids:?}");
}

#[test]
fn a_receiver_device_is_not_named_like_the_wired_one_on_that_node() {
    // A node is a receiver or a mouse, never both at once, but a receiver
    // replugged as hidraw19 after a mouse had it must not reuse its id.
    assert_ne!(id("/dev/hidraw19", Some(1)), id("/dev/hidraw19", None));
}

#[test]
fn the_same_slot_on_two_receivers_is_distinct() {
    assert_ne!(id("/dev/hidraw11", Some(1)), id("/dev/hidraw19", Some(1)));
}

#[test]
fn a_receiver_devnode_is_sanitised_too() {
    assert_eq!(id("/dev/hid-raw.19", Some(1)), "hid_raw_19_slot1");
}

#[test]
fn every_receiver_id_is_a_valid_path_element() {
    for slot in 1..=6 {
        let id = id("/dev/hidraw19", Some(slot));
        assert!(!id.is_empty());
        assert!(
            id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "{id:?} has a character D-Bus rejects in a path"
        );
    }
}

#[test]
fn the_object_path_carries_the_slot() {
    assert_eq!(
        device_path(&id("/dev/hidraw19", Some(1))),
        format!("{PATH_ROOT}/device/hidraw19_slot1")
    );
}
