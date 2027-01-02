//! Driver interface. A [`Driver`] probes (stateless); the [`DeviceBackend`] it
//! returns keeps per-device state and writes on commit. The fd stays with the
//! `ManagedDevice`, which lends it to each call. Register new drivers in
//! [`DriverRegistry::with_builtin`].

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::db::DeviceEntry;
use crate::device::Device;
use crate::driver::aerox::AeroxDriver;
use crate::driver::c18::C18Driver;
use crate::driver::corsair_bragi::CorsairBragiDriver;
use crate::driver::corsair_nxp::CorsairNxpDriver;
use crate::driver::hidpp20::Hidpp20Driver;
use crate::driver::keychron::KeychronDriver;
use crate::driver::razer::RazerDriver;
use crate::error::{Error, Result};
use crate::hid::HidrawDevice;
use crate::types::DeviceType;

pub mod aerox;
pub mod c18;
pub mod corsair_bragi;
pub mod corsair_nxp;
pub mod hidpp20;
pub mod keychron;
pub mod razer;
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

    /// Whether to take a node the database doesn't list, and if so what the
    /// hardware says it is. Opt in only if the protocol can describe itself
    /// with reads alone: a wrong guess must not write anything. `slot` as in
    /// [`ProbeContext`], so a receiver's device is asked, not the receiver.
    fn claims_unlisted(
        &self,
        _hidraw: &mut HidrawDevice,
        _slot: Option<u8>,
    ) -> Result<Option<Unlisted>> {
        Ok(None)
    }
}

/// What a `.device` file would have said, read from hardware that has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlisted {
    pub name: String,
    pub device_type: DeviceType,
}

/// Per-device state, and the writes.
pub trait DeviceBackend: Send + Sync {
    /// On failure the daemon sends `Resync` and calls [`DeviceBackend::reload`].
    fn commit(&mut self, device: &mut Device, hidraw: &mut HidrawDevice) -> Result<()>;

    /// No-op by default, which is right when libpipsqueak owns the device's state.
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
        registry.register(Arc::new(AeroxDriver));
        registry.register(Arc::new(C18Driver));
        registry.register(Arc::new(CorsairBragiDriver));
        registry.register(Arc::new(CorsairNxpDriver));
        registry.register(Arc::new(Hidpp20Driver));
        registry.register(Arc::new(KeychronDriver));
        registry.register(Arc::new(RazerDriver));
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

    /// The first driver, in id order, that claims an unlisted node, with
    /// what it found.
    pub fn find_claimant(
        &self,
        hidraw: &mut HidrawDevice,
        slot: Option<u8>,
    ) -> Result<Option<(&'static str, Unlisted)>> {
        for (id, driver) in &self.drivers {
            if let Some(found) = driver.claims_unlisted(hidraw, slot)? {
                return Ok(Some((*id, found)));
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

/// Little-endian `u16` at `o`. Callers check the length first.
fn le_u16(bytes: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([bytes[o], bytes[o + 1]])
}
