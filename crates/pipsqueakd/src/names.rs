//! Bus name, interface names and object paths.
//!
//! pipsqueakd is a drop-in ratbagd: same name, interfaces and paths, so Piper and
//! `ratbagctl` work unchanged. That also means it conflicts with ratbagd at
//! runtime (one name, one owner); a package needs `Conflicts=` on libratbag.
//! Build with `--features devel` to own `org.freedesktop.ratbag_devel1`
//! instead, which Piper's devel mode uses, so both can run side by side.
//!
//! Piper checks `API_VERSION` with `!=`, so it must equal libratbag's
//! `ratbagd_api_version` exactly. A mismatch just makes Piper refuse to start.
//!
//! The root path is the manager path; everything else nests under it, as in ratbagd.

/// The well-known name pipsqueakd owns on the system bus.
#[cfg(not(feature = "devel"))]
pub const BUS_NAME: &str = "org.freedesktop.ratbag1";
/// The well-known name pipsqueakd owns on the system bus.
#[cfg(feature = "devel")]
pub const BUS_NAME: &str = "org.freedesktop.ratbag_devel1";

/// Interface prefix. Keep in sync with the `#[interface]` literals in [`crate::dbus`].
#[cfg(not(feature = "devel"))]
#[cfg_attr(not(test), expect(dead_code, reason = "only tests use it so far"))]
pub const IFACE_PREFIX: &str = "org.freedesktop.ratbag1";
/// Prefix for every interface this daemon exports.
#[cfg(feature = "devel")]
#[cfg_attr(not(test), expect(dead_code, reason = "only tests use it so far"))]
pub const IFACE_PREFIX: &str = "org.freedesktop.ratbag_devel1";

/// Root of the object tree, same as [`MANAGER_PATH`].
#[cfg(not(feature = "devel"))]
pub const PATH_ROOT: &str = "/org/freedesktop/ratbag1";
/// Root of the object tree, same as [`MANAGER_PATH`].
#[cfg(feature = "devel")]
pub const PATH_ROOT: &str = "/org/freedesktop/ratbag_devel1";

/// Piper derives this from the bus name, so it must track [`BUS_NAME`].
pub const MANAGER_PATH: &str = PATH_ROOT;

/// `Manager.APIVersion`. Must equal libratbag's exactly.
pub const API_VERSION: i32 = 2;

/// `/org/freedesktop/ratbag1/device/<id>`
pub fn device_path(id: &str) -> String {
    format!("{PATH_ROOT}/device/{id}")
}

/// `/org/freedesktop/ratbag1/profile/<id>/p<profile>`
pub fn profile_path(id: &str, profile: u32) -> String {
    format!("{PATH_ROOT}/profile/{id}/p{profile}")
}

/// `/org/freedesktop/ratbag1/resolution/<id>/p<profile>/r<resolution>`
pub fn resolution_path(id: &str, profile: u32, resolution: u32) -> String {
    format!("{PATH_ROOT}/resolution/{id}/p{profile}/r{resolution}")
}

/// `/org/freedesktop/ratbag1/button/<id>/p<profile>/b<button>`
pub fn button_path(id: &str, profile: u32, button: u32) -> String {
    format!("{PATH_ROOT}/button/{id}/p{profile}/b{button}")
}

/// `/org/freedesktop/ratbag1/led/<id>/p<profile>/l<led>`
pub fn led_path(id: &str, profile: u32, led: u32) -> String {
    format!("{PATH_ROOT}/led/{id}/p{profile}/l{led}")
}

/// `/dev/hidraw3` becomes `hidraw3`; anything outside `[A-Za-z0-9_]` becomes `_`.
/// A device behind a receiver shares its node with up to five others, so
/// `slot` goes on the end: `/dev/hidraw19` slot 1 is `hidraw19_slot1`.
pub fn device_id(
    devnode: Option<&std::path::Path>,
    slot: Option<u8>,
    fallback_index: usize,
) -> String {
    let raw = devnode
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("virtual{fallback_index}"));

    let sanitised: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();

    if sanitised.is_empty() {
        format!("virtual{fallback_index}")
    } else if let Some(slot) = slot {
        format!("{sanitised}_slot{slot}")
    } else {
        sanitised
    }
}

#[cfg(test)]
#[path = "../tests/unit/names.rs"]
mod tests;
