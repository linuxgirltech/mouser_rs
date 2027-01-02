//! Unit tests for `state`, compiled into it via `#[path]`.
//!
//! The device is a `u32` tag, not a `ManagedDevice`: `State` only stores and
//! finds registrations, and a real device needs an open hidraw node.

use std::path::Path;

use zbus::OwnedObjectPath;

use super::*;
use crate::names::{PATH_ROOT, device_id, device_path};

type TestState = State<u32>;

fn registration(id: &str, tag: u32) -> Registration<u32> {
    Registration {
        id: id.to_string(),
        devnode: None,
        device: tag,
        path: OwnedObjectPath::try_from(device_path(id)).expect("a valid object path"),
    }
}

/// What `names::device_id` would register for `devnode` and `slot`.
fn registration_on(devnode: &str, slot: Option<u8>, tag: u32) -> Registration<u32> {
    let id = device_id(Some(std::path::Path::new(devnode)), slot, 0);
    Registration {
        devnode: Some(devnode.into()),
        ..registration(&id, tag)
    }
}

fn path(id: &str) -> String {
    format!("{PATH_ROOT}/device/{id}")
}

fn paths(state: &TestState) -> Vec<String> {
    state.device_paths().iter().map(|p| p.to_string()).collect()
}

// --- empty ---

#[test]
fn a_new_state_has_no_devices() {
    let state = TestState::default();
    assert!(state.device_paths().is_empty());
    assert_eq!(state.iter().count(), 0);
    assert!(state.get("hidraw3").is_none());
}

#[test]
fn the_daemons_state_starts_empty_too() {
    // `State::new()` with no annotation: the default device type.
    assert!(State::new().device_paths().is_empty());
}

// --- insert and get ---

#[test]
fn an_inserted_device_is_found_by_its_id() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 7));

    let found = state.get("hidraw3").expect("registered");
    assert_eq!(found.id, "hidraw3");
    assert_eq!(found.device, 7);
    assert_eq!(found.path.to_string(), path("hidraw3"));
}

#[test]
fn an_unknown_id_is_not_found() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 7));
    assert!(state.get("hidraw4").is_none());
}

#[test]
fn inserting_a_new_id_replaces_nothing() {
    let mut state = TestState::default();
    assert!(state.insert(registration("hidraw3", 7)).is_none());
}

#[test]
fn inserting_an_id_already_there_hands_back_the_old_one() {
    // The old one's D-Bus objects are still exported; the caller needs it
    // back to take them down.
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 7));

    let replaced = state
        .insert(registration("hidraw3", 8))
        .expect("the first one");
    assert_eq!(replaced.device, 7);
    assert_eq!(state.get("hidraw3").unwrap().device, 8);
    assert_eq!(state.iter().count(), 1);
}

// --- device_paths ---

#[test]
fn device_paths_lists_every_device_once() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 1));
    state.insert(registration("hidraw13", 2));
    state.insert(registration("hidraw19_slot1", 3));

    let mut got = paths(&state);
    got.sort();
    let mut expected = vec![path("hidraw13"), path("hidraw19_slot1"), path("hidraw3")];
    expected.sort();
    assert_eq!(got, expected);
}

#[test]
fn device_paths_come_out_in_id_order() {
    // Sorted as strings, so hidraw13 before hidraw3. Whatever the order, it
    // must not depend on insertion: Piper lists devices in it.
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 1));
    state.insert(registration("hidraw19_slot1", 2));
    state.insert(registration("hidraw13", 3));

    assert_eq!(
        paths(&state),
        [path("hidraw13"), path("hidraw19_slot1"), path("hidraw3")]
    );
}

#[test]
fn device_paths_are_the_registrations_own_paths() {
    // Not rebuilt from the id: whatever path was registered is what the
    // manager reports.
    let mut state = TestState::default();
    let mut odd = registration("hidraw3", 1);
    odd.path = OwnedObjectPath::try_from(path("somewhere_else")).unwrap();
    state.insert(odd);

    assert_eq!(paths(&state), [path("somewhere_else")]);
}

// --- remove ---

#[test]
fn removing_hands_back_the_registration() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 7));

    let removed = state.remove("hidraw3").expect("it was there");
    assert_eq!(removed.device, 7);
}

#[test]
fn a_removed_device_is_gone_everywhere() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 1));
    state.insert(registration("hidraw13", 2));
    state.remove("hidraw3");

    assert!(state.get("hidraw3").is_none());
    assert_eq!(paths(&state), [path("hidraw13")]);
    assert_eq!(state.iter().count(), 1);
}

#[test]
fn removing_twice_is_none_the_second_time() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 7));
    assert!(state.remove("hidraw3").is_some());
    assert!(state.remove("hidraw3").is_none());
}

#[test]
fn removing_an_unknown_id_changes_nothing() {
    let mut state = TestState::default();
    state.insert(registration("hidraw3", 7));
    assert!(state.remove("hidraw4").is_none());
    assert_eq!(paths(&state), [path("hidraw3")]);
}

// --- receivers ---

#[test]
fn two_mice_on_one_receiver_are_two_devices() {
    // The collision that device_id's slot suffix fixed: both used to be
    // `hidraw19`, and the second insert replaced the first.
    let mut state = TestState::default();
    let first = device_id(Some(std::path::Path::new("/dev/hidraw19")), Some(1), 0);
    let second = device_id(Some(std::path::Path::new("/dev/hidraw19")), Some(2), 1);
    assert!(state.insert(registration(&first, 1)).is_none());
    assert!(state.insert(registration(&second, 2)).is_none());

    assert_eq!(state.iter().count(), 2);
    assert_eq!(state.get(&first).unwrap().device, 1);
    assert_eq!(state.get(&second).unwrap().device, 2);
}

// --- remove_devnode: an unplug ---

const RECEIVER: &str = "/dev/hidraw19";
const WIRED: &str = "/dev/hidraw10";

/// Two mice on a receiver, a wired mouse, and one with no devnode.
fn mixed() -> TestState {
    let mut state = TestState::default();
    state.insert(registration_on(RECEIVER, Some(1), 1));
    state.insert(registration_on(RECEIVER, Some(2), 2));
    state.insert(registration_on(WIRED, None, 3));
    state.insert(registration("virtual0", 4));
    state
}

fn tags(mut removed: Vec<Registration<u32>>) -> Vec<u32> {
    removed.sort_by_key(|r| r.device);
    removed.into_iter().map(|r| r.device).collect()
}

#[test]
fn unplugging_a_wired_mouse_removes_just_it() {
    let mut state = mixed();
    assert_eq!(tags(state.remove_devnode(Path::new(WIRED))), [3]);
    assert!(state.get("hidraw10").is_none());
    assert_eq!(state.iter().count(), 3);
}

#[test]
fn unplugging_a_receiver_removes_every_mouse_on_it() {
    let mut state = mixed();
    assert_eq!(tags(state.remove_devnode(Path::new(RECEIVER))), [1, 2]);
    assert!(state.get("hidraw19_slot1").is_none());
    assert!(state.get("hidraw19_slot2").is_none());
    assert_eq!(paths(&state), [path("hidraw10"), path("virtual0")]);
}

#[test]
fn the_removed_registrations_carry_their_paths() {
    // The caller unexports from these, so they must be whole.
    let mut state = mixed();
    let mut removed: Vec<String> = state
        .remove_devnode(Path::new(RECEIVER))
        .iter()
        .map(|r| r.path.to_string())
        .collect();
    removed.sort();
    assert_eq!(removed, [path("hidraw19_slot1"), path("hidraw19_slot2")]);
}

#[test]
fn unplugging_an_unknown_node_removes_nothing() {
    let mut state = mixed();
    assert!(state.remove_devnode(Path::new("/dev/hidraw99")).is_empty());
    assert_eq!(state.iter().count(), 4);
}

#[test]
fn a_node_whose_name_starts_another_is_not_confused_with_it() {
    // Compared as paths, not prefixes: hidraw1 is not part of hidraw19.
    let mut state = mixed();
    assert!(state.remove_devnode(Path::new("/dev/hidraw1")).is_empty());
    assert_eq!(state.iter().count(), 4);
}

#[test]
fn a_device_with_no_devnode_survives_every_unplug() {
    let mut state = mixed();
    state.remove_devnode(Path::new(RECEIVER));
    state.remove_devnode(Path::new(WIRED));
    assert_eq!(paths(&state), [path("virtual0")]);
}

#[test]
fn unplugging_twice_removes_nothing_the_second_time() {
    let mut state = mixed();
    assert_eq!(state.remove_devnode(Path::new(RECEIVER)).len(), 2);
    assert!(state.remove_devnode(Path::new(RECEIVER)).is_empty());
}
