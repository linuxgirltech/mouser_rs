//! The D-Bus surface, one module per interface, following `docs/dbus-api.md`.
//!
//! Writes stage changes in the [`Device`]. `Device.Commit()` always succeeds and
//! writes in the background; on failure the daemon reloads the device and
//! emits `Device.Resync`, and clients re-read. A commit can take seconds, so
//! don't hold a lock anything else needs.
//!
//! [`Device`]: libpipsqueak::Device

pub mod button;
pub mod device;
pub mod led;
pub mod manager;
pub mod profile;
pub mod resolution;
pub mod tree;

#[cfg(test)]
#[path = "../../tests/unit/fixture.rs"]
pub(crate) mod fixture;

#[cfg(test)]
#[path = "../../tests/unit/wire.rs"]
mod wire;

use zbus::fdo;

/// libpipsqueak's errors as D-Bus errors. A bad value or index is the
/// caller's fault (`InvalidArgs`); what the device can't do is
/// `NotSupported`; anything else is the daemon's or the device's (`Failed`).
pub(crate) fn fdo_error(err: libpipsqueak::Error) -> fdo::Error {
    use libpipsqueak::Error;
    match err {
        Error::InvalidValue { .. } | Error::NoSuchIndex { .. } => {
            fdo::Error::InvalidArgs(err.to_string())
        }
        Error::Unsupported(_) => fdo::Error::NotSupported(err.to_string()),
        _ => fdo::Error::Failed(err.to_string()),
    }
}
