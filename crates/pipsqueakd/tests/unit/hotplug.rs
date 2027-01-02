//! Unit tests for `hotplug`, compiled into it via `#[path]`.
//!
//! No udev: these drive `add_devices` and `Hotplug`'s handlers directly with
//! fake devices on a private session-bus connection. The `AsyncFd` loop
//! itself needs a real monitor, so it's checked by hand.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use libpipsqueak::test_support::managed_device;
use libpipsqueak::{DeviceDb, DriverRegistry};
use tokio::sync::RwLock;
use zbus::export::futures_core::Stream;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, message};

use super::*;
use crate::dbus::device::DeviceIface;
use crate::dbus::fixture;
use crate::dbus::profile::ProfileIface;
use crate::names::MANAGER_PATH;
use crate::state::{Registration, State};

const WAIT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(200);

async fn connection() -> Connection {
    Connection::session()
        .await
        .expect("these tests need a session bus ($DBUS_SESSION_BUS_ADDRESS)")
}

fn new_state() -> SharedState {
    Arc::new(RwLock::new(State::new()))
}

/// The fixture device on `devnode`, `slot`.
fn on(devnode: Option<&str>, slot: Option<u8>) -> ManagedDevice {
    let mut device = fixture::device();
    device.devnode = devnode.map(Into::into);
    managed_device(device, slot)
}

async fn ids(state: &SharedState) -> Vec<String> {
    state.read().await.iter().map(|r| r.id.clone()).collect()
}

async fn device_served(conn: &Connection, id: &str) -> bool {
    conn.object_server()
        .interface::<_, DeviceIface>(names::device_path(id).as_str())
        .await
        .is_ok()
}

async fn profile_served(conn: &Connection, id: &str) -> bool {
    conn.object_server()
        .interface::<_, ProfileIface>(names::profile_path(id, 0).as_str())
        .await
        .is_ok()
}

// --- add_devices ---

#[tokio::test]
async fn each_device_is_exported_and_registered() {
    let conn = connection().await;
    let state = new_state();
    let mut next = 0;
    let devices = vec![
        on(Some("/dev/hidraw3"), None),
        on(Some("/dev/hidraw7"), None),
    ];

    let added = add_devices(conn.object_server(), &state, devices, &mut next).await;

    assert_eq!(added, 2);
    assert_eq!(ids(&state).await, ["hidraw3", "hidraw7"]);
    assert!(device_served(&conn, "hidraw3").await);
    assert!(device_served(&conn, "hidraw7").await);
}

#[tokio::test]
async fn a_receiver_device_is_named_by_node_and_slot() {
    let conn = connection().await;
    let state = new_state();
    let mut next = 0;
    let devices = vec![
        on(Some("/dev/hidraw19"), Some(1)),
        on(Some("/dev/hidraw19"), Some(2)),
    ];

    add_devices(conn.object_server(), &state, devices, &mut next).await;

    assert_eq!(ids(&state).await, ["hidraw19_slot1", "hidraw19_slot2"]);
}

#[tokio::test]
async fn the_registration_keeps_the_devnode_for_unplug() {
    let conn = connection().await;
    let state = new_state();
    let mut next = 0;

    add_devices(
        conn.object_server(),
        &state,
        vec![on(Some("/dev/hidraw3"), None)],
        &mut next,
    )
    .await;

    let state = state.read().await;
    let reg = state.get("hidraw3").unwrap();
    assert_eq!(reg.devnode.as_deref(), Some(Path::new("/dev/hidraw3")));
}

/// The fallback id counts for the daemon's whole life, not per batch: a
/// second hotplug batch numbering from zero again would collide.
#[tokio::test]
async fn devices_without_a_node_never_share_an_id() {
    let conn = connection().await;
    let state = new_state();
    let mut next = 0;

    let first = add_devices(
        conn.object_server(),
        &state,
        vec![on(None, None)],
        &mut next,
    )
    .await;
    let second = add_devices(
        conn.object_server(),
        &state,
        vec![on(None, None)],
        &mut next,
    )
    .await;

    assert_eq!((first, second), (1, 1));
    assert_eq!(ids(&state).await, ["virtual0", "virtual1"]);
}

#[tokio::test]
async fn a_device_that_fails_to_export_does_not_stop_the_rest() {
    let conn = connection().await;
    let state = new_state();
    let mut next = 0;
    // The second hidraw3 wants paths the first already holds.
    let devices = vec![
        on(Some("/dev/hidraw3"), None),
        on(Some("/dev/hidraw3"), None),
        on(Some("/dev/hidraw7"), None),
    ];

    let added = add_devices(conn.object_server(), &state, devices, &mut next).await;

    assert_eq!(added, 2);
    assert_eq!(ids(&state).await, ["hidraw3", "hidraw7"]);
}

#[tokio::test]
async fn a_new_device_replaces_a_stale_registration_with_its_id() {
    let conn = connection().await;
    let state = new_state();
    let stale = fixture::shared();
    state.write().await.insert(Registration {
        id: "hidraw3".to_owned(),
        devnode: Some("/dev/hidraw3".into()),
        device: Arc::clone(&stale),
        path: OwnedObjectPath::try_from(names::device_path("hidraw3")).unwrap(),
    });
    let mut next = 0;

    let added = add_devices(
        conn.object_server(),
        &state,
        vec![on(Some("/dev/hidraw3"), None)],
        &mut next,
    )
    .await;

    assert_eq!(added, 1);
    let state = state.read().await;
    assert!(!Arc::ptr_eq(&state.get("hidraw3").unwrap().device, &stale));
    assert!(device_served(&conn, "hidraw3").await);
}

// --- Hotplug ---

/// A `Hotplug` on its own connection, with the Manager served (it looks the
/// Manager up on construction) and nothing probed.
async fn hotplug(conn: &Connection, state: &SharedState) -> Hotplug {
    conn.object_server()
        .at(MANAGER_PATH, Manager::new(Arc::clone(state)))
        .await
        .unwrap();
    let ctx = libpipsqueak::Context::new(DeviceDb::new(), DriverRegistry::new());
    Hotplug::new(conn.clone(), Arc::clone(state), ctx, 0)
        .await
        .unwrap()
}

/// `hidraw7`, plus a receiver on `hidraw19` with two slots.
async fn three_devices(conn: &Connection, state: &SharedState) {
    let devices = vec![
        on(Some("/dev/hidraw7"), None),
        on(Some("/dev/hidraw19"), Some(1)),
        on(Some("/dev/hidraw19"), Some(2)),
    ];
    let mut next = 0;
    add_devices(conn.object_server(), state, devices, &mut next).await;
}

fn waiting(path: &str, slot: Option<u8>) -> Waiting {
    Waiting {
        path: path.into(),
        slot,
    }
}

fn node(devnode: &str) -> HidrawNode {
    HidrawNode {
        devnode: devnode.into(),
        syspath: format!("/sys/class/hidraw/{}", &devnode[5..]).into(),
    }
}

#[tokio::test]
async fn unplugging_a_receiver_takes_down_every_slot_and_only_those() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;

    assert!(hotplug.removed(Path::new("/dev/hidraw19")).await);

    assert_eq!(ids(&state).await, ["hidraw7"]);
    for id in ["hidraw19_slot1", "hidraw19_slot2"] {
        assert!(!device_served(&conn, id).await, "{id} still served");
        assert!(
            !profile_served(&conn, id).await,
            "{id}'s profile still served"
        );
    }
    assert!(device_served(&conn, "hidraw7").await);
}

#[tokio::test]
async fn unplugging_a_node_nobody_has_changes_nothing() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;

    assert!(!hotplug.removed(Path::new("/dev/hidraw99")).await);
    assert_eq!(ids(&state).await.len(), 3);
}

#[tokio::test]
async fn unplugging_a_waiting_node_stops_the_retries() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    hotplug.waiting = vec![waiting("/dev/hidraw4", None), waiting("/dev/hidraw5", None)];
    // Nothing was on the bus for it, so clients have nothing to hear.
    assert!(!hotplug.removed(Path::new("/dev/hidraw4")).await);
    assert_eq!(hotplug.waiting, [waiting("/dev/hidraw5", None)]);
}

#[tokio::test]
async fn unplugging_a_receiver_drops_every_slot_that_was_waiting() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    hotplug.waiting = vec![
        waiting("/dev/hidraw4", Some(1)),
        waiting("/dev/hidraw5", Some(1)),
        waiting("/dev/hidraw4", Some(2)),
    ];
    hotplug.removed(Path::new("/dev/hidraw4")).await;
    assert_eq!(hotplug.waiting, [waiting("/dev/hidraw5", Some(1))]);
}

/// One mouse awake, one asleep, on one receiver: the first being on the bus
/// must not end the wait for the second.
#[tokio::test]
async fn a_slot_is_registered_by_node_and_slot() {
    let conn = connection().await;
    let state = new_state();
    let hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    assert!(hotplug.registered(&waiting("/dev/hidraw19", Some(1))).await);
    assert!(!hotplug.registered(&waiting("/dev/hidraw19", Some(3))).await);
    assert!(hotplug.registered(&waiting("/dev/hidraw7", None)).await);
}

/// Plugged in during startup, so its udev event comes after enumeration
/// already brought one mouse up and put the other on the list.
#[tokio::test]
async fn a_late_event_for_a_receiver_keeps_its_sleeping_slots() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    hotplug.waiting = vec![waiting("/dev/hidraw19", Some(3))];
    assert!(!hotplug.added("/dev/hidraw19".into()).await.unwrap());
    assert_eq!(hotplug.waiting, [waiting("/dev/hidraw19", Some(3))]);
}

#[tokio::test]
async fn a_waiting_slot_already_registered_is_dropped() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    hotplug.waiting = vec![
        waiting("/dev/hidraw19", Some(1)),
        waiting("/dev/hidraw19", Some(3)),
    ];
    let slot = waiting("/dev/hidraw19", Some(1));
    assert!(!hotplug.probe(slot).await.unwrap());
    assert_eq!(hotplug.waiting, [waiting("/dev/hidraw19", Some(3))]);
}

/// A slot that fails for good takes only itself off the list.
#[tokio::test]
async fn a_waiting_slot_that_fails_another_way_is_dropped_alone() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    hotplug.waiting = vec![
        waiting("/nonexistent/hidraw98", Some(1)),
        waiting("/nonexistent/hidraw98", Some(2)),
    ];
    let slot = waiting("/nonexistent/hidraw98", Some(1));
    assert!(!hotplug.probe(slot).await.unwrap());
    assert_eq!(hotplug.waiting, [waiting("/nonexistent/hidraw98", Some(2))]);
}

/// Only a missing link or a timeout is worth another try.
#[tokio::test]
async fn a_waiting_node_that_fails_another_way_is_dropped() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    hotplug.waiting = vec![
        waiting("/nonexistent/hidraw98", None),
        waiting("/nonexistent/hidraw99", None),
    ];
    assert!(!hotplug.added("/nonexistent/hidraw98".into()).await.unwrap());
    assert_eq!(hotplug.waiting, [waiting("/nonexistent/hidraw99", None)]);
}

/// Plugged in during startup: enumeration put it on the list, then its udev
/// event brought it up.
#[tokio::test]
async fn a_waiting_node_already_registered_is_dropped() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    hotplug.waiting = vec![waiting("/dev/hidraw7", None)];
    assert!(!hotplug.added("/dev/hidraw7".into()).await.unwrap());
    assert!(hotplug.waiting.is_empty());
}

#[tokio::test]
async fn a_node_already_registered_is_left_alone() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    let before = Arc::clone(&state.read().await.get("hidraw7").unwrap().device);

    let changed = hotplug.added("/dev/hidraw7".into()).await.unwrap();

    assert!(!changed);
    let state = state.read().await;
    assert!(Arc::ptr_eq(&state.get("hidraw7").unwrap().device, &before));
}

/// The context goes into `spawn_blocking` and has to come back even when the
/// probe finds nothing, or the next plug panics.
#[tokio::test]
async fn a_probe_that_finds_nothing_hands_the_context_back() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;

    for _ in 0..2 {
        let changed = hotplug.added("/nonexistent/hidraw99".into()).await.unwrap();
        assert!(!changed);
    }
    assert!(hotplug.ctx.is_some());
    assert!(ids(&state).await.is_empty());
}

// --- Manager.Devices change notification ---

/// Listens on a second connection for `PropertiesChanged` from `conn`'s
/// Manager.
struct Changes {
    _listener: Connection,
    stream: MessageStream,
}

impl Changes {
    async fn new(conn: &Connection) -> Self {
        let listener = connection().await;
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(conn.unique_name().unwrap().as_str())
            .path(MANAGER_PATH)
            .interface("org.freedesktop.DBus.Properties")
            .member("PropertiesChanged")
            .build()
            .unwrap();
        let stream = MessageStream::for_match_rule(rule, &listener, None)
            .await
            .unwrap();
        Self {
            _listener: listener,
            stream,
        }
    }

    /// The `Devices` value of the next `PropertiesChanged`, if one comes.
    async fn next_devices(&mut self, wait: Duration) -> Option<Vec<String>> {
        let stream = &mut self.stream;
        let next = std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx));
        let msg = tokio::time::timeout(wait, next).await.ok()??.ok()?;
        let (_, changed, _): (String, HashMap<String, OwnedVariant>, Vec<String>) =
            msg.body().deserialize().unwrap();
        let devices = changed.get("Devices")?.try_clone().unwrap();
        let paths = Vec::<OwnedObjectPath>::try_from(devices).unwrap();
        Some(paths.iter().map(|p| p.to_string()).collect())
    }
}

/// Also the deadlock check: `devices_changed` reads the state, so emitting
/// while still holding its write lock would hang here.
#[tokio::test]
async fn an_unplug_tells_clients_the_new_device_list() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    let mut changes = Changes::new(&conn).await;

    tokio::time::timeout(
        WAIT,
        hotplug.handle(HotplugEvent::Removed, node("/dev/hidraw19")),
    )
    .await
    .expect("handle hung")
    .unwrap();

    assert_eq!(
        changes.next_devices(WAIT).await,
        Some(vec![names::device_path("hidraw7")]),
    );
}

#[tokio::test]
async fn nothing_is_sent_when_nothing_changed() {
    let conn = connection().await;
    let state = new_state();
    let mut hotplug = hotplug(&conn, &state).await;
    three_devices(&conn, &state).await;
    let mut changes = Changes::new(&conn).await;

    hotplug
        .handle(HotplugEvent::Removed, node("/dev/hidraw99"))
        .await
        .unwrap();
    hotplug
        .handle(HotplugEvent::Added, node("/dev/hidraw7"))
        .await
        .unwrap();

    assert_eq!(changes.next_devices(QUIET).await, None);
}
