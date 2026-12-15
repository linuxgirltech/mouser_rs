//! The D-Bus surface, one module per interface, following `docs/dbus-api.md`.
//!
//! Writes stage changes in the [`Device`]. `Device.Commit()` always succeeds and
//! writes in the background; on failure the daemon emits `Device.Resync` and
//! refreshes every property. A commit can take seconds, so don't hold a lock
//! anything else needs.
//!
//! [`Device`]: libmouser::Device

pub mod button;
pub mod device;
pub mod led;
pub mod manager;
pub mod profile;
pub mod resolution;
pub mod tree;
