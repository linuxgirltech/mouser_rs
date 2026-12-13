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

use crate::driver::receiver;

/// A probed device: its configuration, and the backend that writes it.
pub struct ManagedDevice {
    device: Device,
    backend: Box<dyn DeviceBackend>,
    hidraw: HidrawDevice,
}

impl ManagedDevice {
    pub fn from_probe(result: ProbeResult, hidraw: HidrawDevice) -> Self {
        Self {
            device: result.device,
            backend: result.backend,
            hidraw,
        }
    }

    pub fn device(&self) -> &Device {
        &self.device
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
        self.backend.set_active_profile(&mut self.device, &mut self.hidraw, index)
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

        let entry = self.db.find(bus, vendor, product).ok_or_else(|| {
            Error::UnknownDevice(ModelId::new(bus, vendor, product).to_string())
        })?;

        let mut result = self.registry.probe(entry, &mut hidraw, None)?;
        result.device.devnode = Some(path.to_path_buf());

        let index = self.devices.len();
        self.devices.push(ManagedDevice::from_probe(result, hidraw));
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
        let mut indicies = Vec::new();
        for pairing in pairings {
            let info = hidraw.info();
            let (bus, vendor) = (info.bus, info.vendor);
            let Some(entry) = self.db.find(bus, vendor, pairing.wpid) else { continue };
            let mut slot_hidraw = HidrawDevice::open(&path)?;
            match self.registry.probe(entry, &mut slot_hidraw, Some(pairing.slot)) {
                Ok(mut result) => {
                    result.device.devnode = Some(path.to_path_buf());
                    let index = self.devices.len();
                    self.devices.push(ManagedDevice::from_probe(result, slot_hidraw));
                    indicies.push(index);
                }
                Err(_) => {
                    continue;
                }
            }
        }
        Ok(indicies)
    }

    /// Drop the device probed from `devnode`. Returns whether one went.
    pub fn remove_devnode(&mut self, devnode: &Path) -> bool {
        todo!()
    }

    /// Returns how many were added. `UnknownDevice` is silent, `UnknownDriver` and
    /// `ProbeFailed` log at debug, anything else at warn.
    #[cfg(feature = "udev")]
    pub fn probe_all(&mut self) -> Result<usize> {
        let nodes = crate::enumerate::enumerate()?;
        let mut added = 0usize;

        for node in nodes {
            if self.devices.iter().any(|d| d.device.devnode.as_deref() == Some(&*node.devnode)) {
                continue;
            }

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
