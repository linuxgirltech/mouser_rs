//! State shared by the D-Bus objects. One lock per device, so a slow commit
//! doesn't block reads of another device.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libmouser::ManagedDevice;
use tokio::sync::RwLock;
use zbus::OwnedObjectPath;

/// One device, shared by its Device/Profile/Resolution/Button/Led objects.
pub type SharedDevice = Arc<RwLock<ManagedDevice>>;

/// What the daemon knows about one registered device. `D` is the device,
/// generic only so tests can register something that isn't open hardware.
pub struct Registration<D = SharedDevice> {
    /// The object-path id, e.g. `hidraw3` or `hidraw19_slot1`.
    pub id: String,
    /// Copied out of the device at registration, so an unplug can find
    /// every registration on a node without taking any device's lock.
    pub devnode: Option<PathBuf>,
    pub device: D,
    /// This device's own object path.
    pub path: OwnedObjectPath,
}

/// The manager's view: every device currently exported, keyed by id.
pub struct State<D = SharedDevice> {
    devices: BTreeMap<String, Registration<D>>,
}

// By hand: `#[derive(Default)]` would demand `D: Default`, and a
// `SharedDevice` has none. An empty map needs nothing from `D`.
impl<D> Default for State<D> {
    fn default() -> Self {
        Self {
            devices: BTreeMap::new(),
        }
    }
}

// Not generic, so `State::new()` means the daemon's `State<SharedDevice>`
// without a type annotation. Default type parameters only apply where a
// type is written, not when one is inferred.
impl State {
    pub fn new() -> Self {
        Self::default()
    }
}

impl<D> State<D> {
    /// The `ao` value for `Manager.Devices`, in id order.
    pub fn device_paths(&self) -> Vec<OwnedObjectPath> {
        self.devices
            .values()
            .map(|registration| registration.path.clone())
            .collect()
    }

    /// Keyed by `registration.id`. Returns what it replaced, if anything.
    /// Don't unexport that: same id, same paths, so they're the new device's.
    pub fn insert(&mut self, registration: Registration<D>) -> Option<Registration<D>> {
        self.devices.insert(registration.id.clone(), registration)
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "only tests use it so far"))]
    pub fn remove(&mut self, id: &str) -> Option<Registration<D>> {
        BTreeMap::remove(&mut self.devices, id)
    }

    /// Every registration probed from `devnode`, removed and handed back:
    /// one for a mouse, one per paired slot for a receiver. Empty if none.
    pub fn remove_devnode(&mut self, devnode: &Path) -> Vec<Registration<D>> {
        self.devices
            .extract_if(.., |_id, registration| {
                registration.devnode.as_deref() == Some(devnode)
            })
            .map(|(_id, registration)| registration)
            .collect()
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "only tests use it so far"))]
    pub fn get(&self, id: &str) -> Option<&Registration<D>> {
        BTreeMap::get(&self.devices, id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Registration<D>> + '_ {
        self.devices.values()
    }
}

/// The manager's shared handle.
pub type SharedState = Arc<RwLock<State>>;

#[cfg(test)]
#[path = "../tests/unit/state.rs"]
mod tests;
