//! Driver interface. A [`Driver`] probes (stateless); the [`DeviceBackend`] it
//! returns holds the fd and writes on commit. Register new drivers in
//! [`DriverRegistry::with_builtin`].

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::db::DeviceEntry;
use crate::device::Device;
use crate::driver::c18::C18Driver;
use crate::driver::hidpp20::Hidpp20Driver;
use crate::driver::keychron::KeychronDriver;
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;

pub mod c18;
pub mod hidpp20;
pub mod keychron;
pub mod receiver;

/// What a driver can look at while probing. It may talk to the node.
pub struct ProbeContext<'a> {
    /// The database entry that matched this hardware.
    pub entry: &'a DeviceEntry,
    pub hidraw: &'a mut HidrawDevice,
    /// `None` when the device has the node to itself. `Some(1..=6)` when it
    /// sits behind a receiver that shares one node between paired devices;
    /// for HID++ that's the device index. Drivers without receivers ignore it.
    pub slot: Option<u8>,
}

/// Probing produced a usable device.
pub struct ProbeResult {
    pub device: Device,
    pub backend: Box<dyn DeviceBackend>,
}

/// Shared by every device it handles, so no per-device state; that goes in
/// [`DeviceBackend`].
pub trait Driver: Send + Sync + 'static {
    /// The name used in `Driver=` lines.
    fn id(&self) -> &'static str;

    /// Read the device's current configuration and describe it.
    fn probe(&self, ctx: ProbeContext<'_>) -> Result<ProbeResult>;

    /// Whether to take a node the database doesn't list. Opt in only if
    /// probing unknown hardware is safe.
    fn claims_unlisted(&self, _hidraw: &HidrawDevice) -> Result<bool> {
        Ok(false)
    }
}

/// Per-device state, and the writes.
pub trait DeviceBackend: Send + Sync {
    /// On failure the daemon sends `Resync` and calls [`DeviceBackend::reload`].
    fn commit(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()>;

    /// No-op by default, which is right when libmouser owns the device's state.
    fn reload(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()> {
        let _ = (device, hidraw);
        Ok(())
    }

    /// Switch now rather than at commit, if the device can. Defaults to staging it.
    fn set_active_profile(
        &mut self,
        device: &mut Device,
        hidraw: &mut HidrawDevice,
        index: u32,
    ) -> Result<()> {
        let _ = hidraw;
        device.set_active_profile(index)
    }
}

/// The drivers this build knows about, keyed by `Driver=` name.
#[derive(Clone, Default)]
pub struct DriverRegistry {
    drivers: BTreeMap<&'static str, Arc<dyn Driver>>,
}

impl DriverRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Implemented drivers. A device naming any other driver gets `Error::UnknownDriver`.
    pub fn with_builtin() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(C18Driver));
        registry.register(Arc::new(KeychronDriver));
        registry.register(Arc::new(Hidpp20Driver));
        registry
    }

    pub fn register(&mut self, driver: Arc<dyn Driver>) {
        self.drivers.insert(driver.id(), driver);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Driver>> {
        self.drivers.get(id).cloned()
    }

    pub fn ids(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.drivers.keys().copied()
    }

    /// The first driver, in id order, that claims an unlisted node.
    pub fn find_claimant(&self, hidraw: &HidrawDevice) -> Result<Option<&'static str>> {
        for (id, driver) in &self.drivers {
            if driver.claims_unlisted(hidraw)? {
                return Ok(Some(*id));
            }
        }
        Ok(None)
    }

    /// Probe `hidraw` with whichever driver `entry` names. `slot` as in [`ProbeContext`].
    pub fn probe(
        &self,
        entry: &DeviceEntry,
        hidraw: &mut HidrawDevice,
        slot: Option<u8>,
    ) -> Result<ProbeResult> {
        let driver = self
            .get(&entry.driver)
            .ok_or_else(|| Error::UnknownDriver(entry.driver.clone()))?;

        driver.probe(ProbeContext {
            entry,
            hidraw,
            slot,
        })
    }
}

impl std::fmt::Debug for DriverRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DriverRegistry")
            .field("drivers", &self.drivers.keys().collect::<Vec<_>>())
            .finish()
    }
}
