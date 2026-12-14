//! libmouser: configure gaming mice. A Rust reimplementation of libratbag.
//!
//! The model follows ratbagd's D-Bus API, so the daemon only translates.
//!
//! ```text
//! Context ── DeviceDb          parsed .device files, matched on bus/vid/pid
//!         ├─ DriverRegistry    Driver=... → impl Driver
//!         └─ Vec<ManagedDevice>
//!                 ├─ Device    profiles → resolutions / buttons / LEDs
//!                 └─ Box<dyn DeviceBackend>   holds the fd, writes on commit
//! ```
//!
//! To change a setting: mutate the [`Device`], call [`ManagedDevice::commit`],
//! and on failure [`ManagedDevice::reload`] (where the daemon sends `Resync`).

// TODO: remove once the todo!() bodies are filled in.
#![allow(unused_variables, dead_code)]

pub mod db;
pub mod descriptor;
pub mod device;
pub mod driver;
pub mod error;
pub mod hid;
pub mod hid_usage;
pub mod types;

#[cfg(feature = "udev")]
pub mod enumerate;

#[cfg(feature = "test-support")]
pub mod test_support;

pub use db::{DeviceDb, DeviceEntry};
pub use device::{Button, Device, Led, Profile, Resolution};
pub use driver::{DeviceBackend, Driver, DriverRegistry, ProbeResult};
pub use error::{Error, Result};
pub use hid::{HidInfo, HidrawDevice};
pub use types::{
    ActionType, BusType, ButtonAction, Color, ColorDepth, DeviceType, Dpi, LedMode, MacroEvent,
    ModelId, ResolutionCaps, SpecialAction,
};

use std::path::{Path, PathBuf};

use crate::descriptor::ReportDescriptor;
use crate::driver::receiver;

/// A probed device: its configuration, and the backend that writes it.
pub struct ManagedDevice {
    device: Device,
    backend: Box<dyn DeviceBackend>,
    hidraw: HidrawDevice,
    /// `None` owns its node; `Some(1..=6)` shares a receiver's. With
    /// `device.devnode` this is what tells two devices apart.
    slot: Option<u8>,
}

impl ManagedDevice {
    pub fn from_probe(result: ProbeResult, hidraw: HidrawDevice, slot: Option<u8>) -> Self {
        Self {
            device: result.device,
            backend: result.backend,
            hidraw,
            slot,
        }
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn slot(&self) -> Option<u8> {
        self.slot
    }

    /// The `set_*` helpers on [`Profile`] mark profiles dirty for you.
    pub fn device_mut(&mut self) -> &mut Device {
        &mut self.device
    }

    /// Writes staged changes and clears the dirty flags. Leaves them set on failure.
    pub fn commit(&mut self) -> Result<()> {
        self.backend.commit(&mut self.device, &mut self.hidraw)
    }

    /// Re-read the hardware, discarding staged changes.
    pub fn reload(&mut self) -> Result<()> {
        self.backend.reload(&mut self.device, &mut self.hidraw)
    }

    /// Switch profiles, letting the backend do it immediately if it can.
    pub fn set_active_profile(&mut self, index: u32) -> Result<()> {
        self.backend
            .set_active_profile(&mut self.device, &mut self.hidraw, index)
    }
}

impl std::fmt::Debug for ManagedDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedDevice")
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

/// Owns the database, the drivers, and every device probed so far.
pub struct Context {
    db: DeviceDb,
    registry: DriverRegistry,
    devices: Vec<ManagedDevice>,
}

impl Context {
    pub fn new(db: DeviceDb, registry: DriverRegistry) -> Self {
        Self {
            db,
            registry,
            devices: Vec::new(),
        }
    }

    /// Load the database from `dir` and register the built-in drivers.
    pub fn with_data_dir(dir: impl AsRef<Path>) -> Result<Self> {
        let db = DeviceDb::load_dir(dir)?;
        Ok(Self::new(db, DriverRegistry::with_builtin()))
    }

    pub fn db(&self) -> &DeviceDb {
        &self.db
    }

    pub fn registry(&self) -> &DriverRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut DriverRegistry {
        &mut self.registry
    }

    pub fn devices(&self) -> &[ManagedDevice] {
        &self.devices
    }

    pub fn devices_mut(&mut self) -> &mut [ManagedDevice] {
        &mut self.devices
    }

    /// Add an already-probed device.
    pub fn push_device(&mut self, device: ManagedDevice) {
        self.devices.push(device);
    }

    /// Returns the new device's index. [`Error::UnknownDevice`] is the normal
    /// result for most hidraw nodes.
    pub fn add_hidraw(&mut self, path: impl AsRef<Path>) -> Result<usize> {
        let path = path.as_ref();
        let mut hidraw = HidrawDevice::open(path)?;
        // Copy the IDs out: `info()` borrows `hidraw`, and `probe` needs it mutably
        let info = hidraw.info();
        let (bus, vendor, product) = (info.bus, info.vendor, info.product);
        let entry = self
            .db
            .find(bus, vendor, product)
            .ok_or_else(|| Error::UnknownDevice(ModelId::new(bus, vendor, product).to_string()))?;
        let mut result = self.registry.probe(entry, &mut hidraw, None)?;
        result.device.devnode = Some(path.to_path_buf());
        let index = self.devices.len();
        self.devices
            .push(ManagedDevice::from_probe(result, hidraw, None));
        Ok(index)
    }

    /// A Bolt receiver's node: one device per paired slot whose wireless PID
    /// is in the database, each on its own fd to the node. Returns the new
    /// devices' indices. A paired device that's asleep is skipped, not an
    /// error; a receiver with nothing usable gives an empty `Vec`.
    pub fn add_receiver(&mut self, path: impl AsRef<Path>) -> Result<Vec<usize>> {
        let path = path.as_ref();
        let mut hidraw = HidrawDevice::open(path)?;
        let pairings = receiver::paired_devices(&mut hidraw)?;
        let mut indices = Vec::new();
        let info = hidraw.info();
        let (bus, vendor) = (info.bus, info.vendor);
        drop(hidraw);
        'pairing: for pairing in pairings {
            let Some(entry) = self.db.find(bus, vendor, pairing.wpid) else {
                continue 'pairing;
            };
            let mut slot_hidraw = HidrawDevice::open(path)?;
            match self
                .registry
                .probe(entry, &mut slot_hidraw, Some(pairing.slot))
            {
                Ok(mut result) => {
                    result.device.devnode = Some(path.to_path_buf());
                    result.device.model.product = pairing.wpid;
                    let index = self.devices.len();
                    self.devices.push(ManagedDevice::from_probe(
                        result,
                        slot_hidraw,
                        Some(pairing.slot),
                    ));
                    indices.push(index);
                }
                Err(Error::Timeout { .. }) => continue 'pairing,
                Err(_) => {
                    continue 'pairing;
                }
            }
        }
        Ok(indices)
    }

    /// Probe one node, routed as `probe_all` routes each: a receiver's
    /// pairings through `add_receiver`, anything else through `add_hidraw`.
    /// Returns the new devices' indices. For hotplug, where udev hands over
    /// one node at a time. Errors are `add_hidraw`'s and `add_receiver`'s,
    /// unchanged, so the caller can log them as `probe_all` does.
    pub fn add_node(&mut self, path: impl AsRef<Path>) -> Result<Vec<usize>> {
        todo!()
    }

    /// Hand every device over, leaving none. The daemon owns devices once
    /// they're probed, each behind its own lock; after this the Context
    /// only probes.
    pub fn take_devices(&mut self) -> Vec<ManagedDevice> {
        std::mem::take(&mut self.devices)
    }

    /// The index of the device at `devnode` and `slot`, if it's been added.
    /// `None` and `Some(n)` never match each other.
    pub fn find_device(&self, devnode: &Path, slot: Option<u8>) -> Option<usize> {
        self.devices
            .iter()
            .position(|d| d.slot == slot && d.device.devnode.as_deref() == Some(devnode))
    }

    /// Drop every device probed from `devnode`: one for a mouse, all of a
    /// receiver's slots for a receiver. Returns whether any went.
    pub fn remove_devnode(&mut self, devnode: &Path) -> bool {
        let initial = self.devices.len();
        self.devices
            .retain(|d| d.device.devnode.as_deref() != Some(devnode));
        self.devices.len() != initial
    }

    /// Returns how many were added. `UnknownDevice` is silent, `UnknownDriver` and
    /// `ProbeFailed` log at debug, anything else at warn.
    #[cfg(feature = "udev")]
    pub fn probe_all(&mut self) -> Result<usize> {
        let nodes = crate::enumerate::enumerate()?;
        let mut added = 0usize;

        for node in nodes {
            if self
                .devices
                .iter()
                .any(|d| d.device.devnode.as_deref() == Some(&*node.devnode))
            {
                continue;
            }

            let hidraw = match HidrawDevice::open(&node.devnode) {
                Ok(h) => h,
                Err(err) => {
                    tracing::debug!(node = %node.devnode.display(), %err, "Can't open node");
                    continue;
                }
            };
            let descriptor = match hidraw
                .report_descriptor()
                .and_then(|bytes| ReportDescriptor::parse(&bytes))
            {
                Ok(d) => d,
                Err(err) => {
                    tracing::debug!(node = %node.devnode.display(), %err, "Unreadable report descriptor");
                    continue;
                }
            };
            let info = hidraw.info();

            let (vendor, product) = (info.vendor, info.product);
            drop(hidraw);

            if receiver::is_receiver_node(vendor, product, &descriptor) {
                match self.add_receiver(&node.devnode) {
                    Ok(indices) if indices.is_empty() => {
                        tracing::debug!(node = %node.devnode.display(), "Receiver has nothing we can use");
                    }
                    Ok(indices) => added += indices.len(),
                    Err(err) => {
                        tracing::warn!(node = %node.devnode.display(), %err, "Receiver failed");
                    }
                }
            } else {
                match self.add_hidraw(&node.devnode) {
                    Ok(_) => added += 1,
                    Err(err @ Error::UnknownDevice(_)) => {
                        tracing::trace!(node = %node.devnode.display(), %err);
                    }
                    Err(err @ (Error::UnknownDriver(_) | Error::ProbeFailed { .. })) => {
                        tracing::debug!(node = %node.devnode.display(), %err, "Node not claimed");
                    }
                    Err(err) => {
                        tracing::warn!(node = %node.devnode.display(), %err, "Probe failed");
                    }
                }
            }
        }
        Ok(added)
    }
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("db_entries", &self.db.entries().len())
            .field("drivers", &self.registry.ids().collect::<Vec<_>>())
            .field("devices", &self.devices.len())
            .finish()
    }
}

/// Where the database lives: `$LIBMOUSER_DATA_DIR`, else the compiled-in path.
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LIBMOUSER_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(db::DEFAULT_DATA_DIR))
}

#[cfg(test)]
#[path = "../tests/unit/context.rs"]
mod tests;
