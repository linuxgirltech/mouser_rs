//! Unit tests for `dbus::manager`, compiled into it via `#[path]`.

use std::sync::Arc;

use tokio::sync::RwLock;

use super::*;
use crate::dbus::fixture;
use crate::state::{Registration, State};

fn registration(id: &str) -> Registration {
    Registration {
        id: id.to_owned(),
        devnode: None,
        device: fixture::shared(),
        path: OwnedObjectPath::try_from(format!("/test/device/{id}")).unwrap(),
    }
}

#[tokio::test]
async fn api_version_is_libratbags() {
    let manager = Manager::new(Arc::new(RwLock::new(State::new())));
    assert_eq!(manager.api_version().await, 2);
}

#[tokio::test]
async fn no_devices_is_an_empty_list() {
    let manager = Manager::new(Arc::new(RwLock::new(State::new())));
    assert!(manager.devices().await.is_empty());
}

#[tokio::test]
async fn devices_lists_every_registration_in_id_order() {
    let mut state = State::new();
    state.insert(registration("hidraw7"));
    state.insert(registration("hidraw19_slot1"));
    let manager = Manager::new(Arc::new(RwLock::new(state)));
    let paths: Vec<String> = manager
        .devices()
        .await
        .iter()
        .map(|p| p.to_string())
        .collect();
    assert_eq!(
        paths,
        ["/test/device/hidraw19_slot1", "/test/device/hidraw7"]
    );
}

#[tokio::test]
async fn devices_follows_the_state_as_it_changes() {
    let state = Arc::new(RwLock::new(State::new()));
    let manager = Manager::new(state.clone());
    state.write().await.insert(registration("hidraw7"));
    assert_eq!(manager.devices().await.len(), 1);
    state.write().await.remove("hidraw7");
    assert!(manager.devices().await.is_empty());
}
