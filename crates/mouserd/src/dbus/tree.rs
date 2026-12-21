//! One device's objects: which paths it gets, and putting them on and
//! taking them off the bus.
//!
//! ```text
//! device/<id>                     DeviceIface     Profiles = every profile path
//! profile/<id>/p<n>               ProfileIface    Resolutions/Buttons/Leds = its children
//! resolution/<id>/p<n>/r<m>       ResolutionIface
//! button/<id>/p<n>/b<m>           ButtonIface
//! led/<id>/p<n>/l<m>              LedIface
//! ```
//!
//! `<n>` and `<m>` are each item's own `index`, not its position in the Vec.

use libmouser::{Device, ManagedDevice};
use zbus::OwnedObjectPath;
use zbus::object_server::ObjectServer;

use crate::names;
use crate::state::Registration;

/// Every path one device exports. Worked out from its id and shape alone,
/// so export and unexport agree on what exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    pub device: OwnedObjectPath,
    pub profiles: Vec<ProfileTree>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileTree {
    pub index: u32,
    pub path: OwnedObjectPath,
    pub resolutions: Vec<OwnedObjectPath>,
    pub buttons: Vec<OwnedObjectPath>,
    pub leds: Vec<OwnedObjectPath>,
}

impl Tree {
    /// Paths come from [`crate::names`]. Fails only if `id` isn't a valid
    /// path element, which [`crate::names::device_id`] rules out.
    pub fn new(id: &str, device: &Device) -> zbus::Result<Self> {
        let profiles = device
            .profiles
            .iter()
            .map(|profile| {
                let p = profile.index;
                let path = Self::object_path(names::profile_path(id, p))?;
                let resolutions = profile
                    .resolutions
                    .iter()
                    .map(|r| Self::object_path(names::resolution_path(id, p, r.index)))
                    .collect::<zbus::Result<Vec<_>>>()?;
                let buttons = profile
                    .buttons
                    .iter()
                    .map(|b| Self::object_path(names::button_path(id, p, b.index)))
                    .collect::<zbus::Result<Vec<_>>>()?;
                let leds = profile
                    .leds
                    .iter()
                    .map(|l| Self::object_path(names::led_path(id, p, l.index)))
                    .collect::<zbus::Result<Vec<_>>>()?;
                Ok(ProfileTree {
                    index: p,
                    path,
                    resolutions,
                    buttons,
                    leds,
                })
            })
            .collect::<zbus::Result<Vec<_>>>()?;
        let device = Self::object_path(names::device_path(id))?;

        Ok(Tree { device, profiles })
    }

    fn object_path(s: String) -> zbus::Result<OwnedObjectPath> {
        OwnedObjectPath::try_from(s)
    }

    /// The `ao` for `Device.Profiles`, in profile order.
    pub fn profile_paths(&self) -> Vec<OwnedObjectPath> {
        self.profiles.iter().map(|p| p.path.clone()).collect()
    }
}

/// Wrap `device` in its lock and serve every object in its [`Tree`].
/// Parents go up after their children, so a client that sees a Profile can
/// already reach its Resolutions.
pub async fn export(
    server: &ObjectServer,
    id: &str,
    device: ManagedDevice,
) -> zbus::Result<Registration> {
    todo!()
}

/// Take every object in `registration`'s [`Tree`] off the bus, parents
/// first. Reads the device to rebuild the tree, so it waits out a commit in
/// flight; on unplug that commit fails fast.
pub async fn unexport(server: &ObjectServer, registration: &Registration) -> zbus::Result<()> {
    todo!()
}

#[cfg(test)]
#[path = "../../tests/unit/tree.rs"]
mod tests;
