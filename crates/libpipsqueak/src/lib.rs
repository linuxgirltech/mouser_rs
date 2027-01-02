//! libpipsqueak: configure gaming mice. A Rust reimplementation of libratbag.
//!
//! The model follows ratbagd's D-Bus API, so the daemon only translates.
//!
//! ```text
//! Context ── DeviceDb          parsed .device files, matched on bus/vid/pid
//!         ├─ DriverRegistry    Driver=... → impl Driver
//!         └─ Vec<ManagedDevice>
//!                 ├─ Device         profiles → resolutions / buttons / LEDs
//!                 ├─ HidrawDevice   the open node, lent to the backend
//!                 └─ Box<dyn DeviceBackend>   writes on commit
//! ```
//!
//! To change a setting: mutate the [`Device`], call [`ManagedDevice::commit`],
//! and on failure [`ManagedDevice::reload`] (where the daemon sends `Resync`).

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
use crate::driver::receiver::{self, Pairing};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub path: PathBuf,
    pub slot: Option<u8>,
}

/// Owns the database, the drivers, and every device probed so far.
pub struct Context {
    db: DeviceDb,
    registry: DriverRegistry,
    devices: Vec<ManagedDevice>,
    waiting: Vec<Waiting>,
}

impl Context {
    pub fn new(db: DeviceDb, registry: DriverRegistry) -> Self {
        Self {
            db,
            registry,
            devices: Vec::new(),
            waiting: Vec::new(),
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
        let entry = match self.db.find(bus, vendor, product) {
            Some(entry) => entry.clone(),
            None => self
                .unlisted_entry(&mut hidraw, None, product)?
                .ok_or_else(|| {
                    Error::UnknownDevice(ModelId::new(bus, vendor, product).to_string())
                })?,
        };
        let mut result = self.registry.probe(&entry, &mut hidraw, None)?;
        result.device.devnode = Some(path.to_path_buf());
        let index = self.devices.len();
        self.devices
            .push(ManagedDevice::from_probe(result, hidraw, None));
        Ok(index)
    }

    /// A stand-in entry for hardware the database doesn't list, if a driver
    /// claims it. `product` is the node's own, or a receiver slot's wireless PID.
    pub fn unlisted_entry(
        &self,
        hidraw: &mut HidrawDevice,
        slot: Option<u8>,
        product: u16,
    ) -> Result<Option<DeviceEntry>> {
        let Some((driver, found)) = self.registry.find_claimant(hidraw, slot)? else {
            return Ok(None);
        };
        let info = hidraw.info();
        Ok(Some(DeviceEntry::unlisted(
            info.bus,
            info.vendor,
            product,
            found,
            driver,
        )))
    }

    /// A Bolt receiver's node: one device per paired slot that's in the
    /// database or claimed unlisted, each on its own fd to the node. Returns
    /// the new devices' indices. A slot that fails to probe (asleep, say) is
    /// skipped, not an error; a receiver with nothing usable gives an empty `Vec`.
    pub fn add_receiver(&mut self, path: impl AsRef<Path>) -> Result<Vec<usize>> {
        let path = path.as_ref();
        let mut hidraw = HidrawDevice::open(path)?;
        let pairings = receiver::paired_devices(&mut hidraw)?;
        let mut indices = Vec::new();
        drop(hidraw);
        for pairing in pairings {
            let slot = pairing.slot;
            match self.add_slot(path, pairing) {
                Ok(index) => indices.extend(index),
                Err(err) => {
                    tracing::debug!(node = %&path.display(), slot, %err, "Slot skipped");
                    if matches!(err, Error::NotLinked(_)) {
                        self.wait(path, Some(slot));
                    }
                }
            }
        }
        Ok(indices)
    }

    pub fn retry(&mut self, waiting: &Waiting) -> Result<Vec<usize>> {
        let Some(slot) = waiting.slot else {
            return self.add_node(&waiting.path);
        };
        // Read again
        let mut hidraw = HidrawDevice::open(&waiting.path)?;
        let Some(pairing) = receiver::paired_device(&mut hidraw, slot)? else {
            return Ok(Vec::new());
        };
        drop(hidraw);
        Ok(self.add_slot(&waiting.path, pairing)?.into_iter().collect())
    }

    fn wait(&mut self, path: &Path, slot: Option<u8>) {
        let waiting = Waiting {
            path: path.to_path_buf(),
            slot,
        };
        if !self.waiting.contains(&waiting) {
            self.waiting.push(waiting);
        }
    }

    pub fn add_slot(&mut self, path: &Path, pairing: Pairing) -> Result<Option<usize>> {
        let mut hidraw = HidrawDevice::open(path)?;
        let slot = Some(pairing.slot);
        let probed = self
            .probe_slot(&mut hidraw, pairing)
            .map_err(|err| match err {
                // The receiver says it's paired, so silence is a mouse asleep
                Error::Timeout { .. } => Error::NotLinked(err.to_string()),
                err => err,
            })?;
        let Some(mut result) = probed else {
            return Ok(None);
        };
        result.device.devnode = Some(path.to_path_buf());
        result.device.model.product = pairing.wpid;
        let index = self.devices.len();
        self.devices
            .push(ManagedDevice::from_probe(result, hidraw, slot));
        Ok(Some(index))
    }

    fn probe_slot(
        &self,
        hidraw: &mut HidrawDevice,
        pairing: Pairing,
    ) -> Result<Option<ProbeResult>> {
        let slot = Some(pairing.slot);
        let info = hidraw.info();
        let (bus, vendor) = (info.bus, info.vendor);
        let entry = match self.db.find(bus, vendor, pairing.wpid) {
            Some(listed) => listed.clone(),
            None => match self.unlisted_entry(hidraw, slot, pairing.wpid)? {
                Some(unlisted) => unlisted,
                None => return Ok(None),
            },
        };
        self.registry.probe(&entry, hidraw, slot).map(Some)
    }

    /// Probe one node, routed as `probe_all` routes each: a receiver's
    /// pairings through `add_receiver`, anything else through `add_hidraw`.
    /// Returns the new devices' indices. For hotplug, where udev hands over
    /// one node at a time. Errors are `add_hidraw`'s and `add_receiver`'s,
    /// unchanged, so the caller can log them as `probe_all` does.
    pub fn add_node(&mut self, path: impl AsRef<Path>) -> Result<Vec<usize>> {
        let path = path.as_ref();
        let hidraw = HidrawDevice::open(path)?;
        let descriptor = hidraw
            .report_descriptor()
            .and_then(|bytes| ReportDescriptor::parse(&bytes))?;
        let info = hidraw.info();
        let (vendor, product) = (info.vendor, info.product);
        drop(hidraw);
        let result = if receiver::is_receiver_node(vendor, product, &descriptor) {
            self.add_receiver(path)
        } else {
            self.add_hidraw(path).map(|index| vec![index])
        };
        if matches!(result, Err(Error::NotLinked(_))) {
            self.wait(path, None);
        }
        result
    }

    /// Log what [`Context::add_node`] made of `path`, the same way for
    /// `probe_all` and hotplug, and return how many devices it added.
    ///
    /// - `Ok` with none: debug. `Ok`: nothing logged here.
    /// - `UnknownDevice`: trace. Most hidraw nodes aren't mice.
    /// - `UnknownDriver`, `ProbeFailed`: debug.
    /// - `Io`, `PlainIo`, `Parse`: debug. Can't open or read the node,
    ///   usually someone else's device.
    /// - anything else: warn.
    pub fn log_probe(path: &Path, result: Result<Vec<usize>>) -> usize {
        let node = path.display();
        match result {
            Ok(indices) => {
                if indices.is_empty() {
                    tracing::debug!(%node, "Nothing usable on node");
                }
                indices.len()
            }
            Err(err) => {
                match err {
                    Error::UnknownDevice(_) => tracing::trace!(%node, %err),
                    Error::UnknownDriver(_) | Error::ProbeFailed { .. } => {
                        tracing::debug!(%node, %err, "Node not claimed")
                    }
                    Error::NotLinked(_) => {
                        tracing::debug!(%node, %err, "Not linked")
                    }
                    Error::Io { .. } | Error::PlainIo(_) | Error::Parse { .. } => {
                        tracing::debug!(%node, %err, "Can't read node")
                    }
                    _ => tracing::warn!(%node, %err, "Probe failed"),
                }
                0
            }
        }
    }

    /// Hand every device over, leaving none. The daemon owns devices once
    /// they're probed, each behind its own lock; after this the Context
    /// only probes.
    pub fn take_devices(&mut self) -> Vec<ManagedDevice> {
        std::mem::take(&mut self.devices)
    }

    pub fn take_waiting(&mut self) -> Vec<Waiting> {
        std::mem::take(&mut self.waiting)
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

    /// Returns how many were added. Logging is [`Context::log_probe`]'s.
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
            let result = self.add_node(&node.devnode);
            added += Self::log_probe(&node.devnode, result);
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

/// Where the database lives: `$LIBPIPSQUEAK_DATA_DIR`, else the compiled-in path.
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LIBPIPSQUEAK_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(db::DEFAULT_DATA_DIR))
}

#[cfg(test)]
#[path = "../tests/unit/context.rs"]
mod tests;
