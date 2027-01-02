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

use std::sync::Arc;

use libpipsqueak::{Device, ManagedDevice};
use tokio::sync::RwLock;
use zbus::OwnedObjectPath;
use zbus::object_server::{Interface, ObjectServer};

use crate::dbus::button::ButtonIface;
use crate::dbus::device::DeviceIface;
use crate::dbus::led::LedIface;
use crate::dbus::profile::ProfileIface;
use crate::dbus::resolution::ResolutionIface;
use crate::names;
use crate::state::{Registration, SharedDevice};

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
    let tree = Tree::new(id, device.device())?;
    let devnode = device.device().devnode.clone();
    let shared: SharedDevice = Arc::new(RwLock::new(device));
    let guard = shared.read().await;
    for (profile, pt) in guard.device().profiles.iter().zip(&tree.profiles) {
        for (r, path) in profile.resolutions.iter().zip(&pt.resolutions) {
            serve(
                server,
                path,
                ResolutionIface {
                    device: Arc::clone(&shared),
                    profile: pt.index,
                    index: r.index,
                },
            )
            .await?;
        }
        for (b, path) in profile.buttons.iter().zip(&pt.buttons) {
            serve(
                server,
                path,
                ButtonIface {
                    device: Arc::clone(&shared),
                    profile: pt.index,
                    index: b.index,
                },
            )
            .await?;
        }
        for (l, path) in profile.leds.iter().zip(&pt.leds) {
            serve(
                server,
                path,
                LedIface {
                    device: Arc::clone(&shared),
                    profile: pt.index,
                    index: l.index,
                },
            )
            .await?;
        }
        serve(
            server,
            &pt.path,
            ProfileIface {
                device: Arc::clone(&shared),
                index: pt.index,
                resolution_paths: pt.resolutions.clone(),
                button_paths: pt.buttons.clone(),
                led_paths: pt.leds.clone(),
            },
        )
        .await?;
    }
    drop(guard);
    serve(
        server,
        &tree.device,
        DeviceIface::new(Arc::clone(&shared), tree.profile_paths()),
    )
    .await?;
    Ok(Registration {
        id: id.to_owned(),
        devnode,
        device: shared,
        path: tree.device,
    })
}

async fn serve<I: Interface>(
    server: &ObjectServer,
    path: &OwnedObjectPath,
    iface: I,
) -> zbus::Result<()> {
    match server.at(path, iface).await? {
        None => Ok(()),
        Some(_) => Err(zbus::Error::Failure(format!("{path} is already served"))),
    }
}

/// Take every object in `registration`'s [`Tree`] off the bus, parents
/// first. Reads the device to rebuild the tree, so it waits out a commit in
/// flight; on unplug that commit fails fast.
pub async fn unexport(server: &ObjectServer, registration: &Registration) -> zbus::Result<()> {
    let tree = {
        let d = registration.device.read().await;
        Tree::new(&registration.id, d.device())?
    };
    let mut first_err = None;
    let mut note = |r: zbus::Result<()>| {
        if let Err(e) = r {
            first_err.get_or_insert(e);
        }
    };

    note(take_down::<DeviceIface>(server, &tree.device).await);
    for pt in &tree.profiles {
        note(take_down::<ProfileIface>(server, &pt.path).await);
        for r in &pt.resolutions {
            note(take_down::<ResolutionIface>(server, r).await);
        }
        for b in &pt.buttons {
            note(take_down::<ButtonIface>(server, b).await);
        }
        for l in &pt.leds {
            note(take_down::<LedIface>(server, l).await);
        }
    }
    first_err.map_or(Ok(()), Err)
}

async fn take_down<I: Interface>(
    server: &ObjectServer,
    path: &OwnedObjectPath,
) -> zbus::Result<()> {
    match server.remove::<I, _>(path).await {
        Ok(_) => Ok(()),
        Err(zbus::Error::InterfaceNotFound) => {
            tracing::debug!(%path, "already off the bus");
            Ok(())
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/tree.rs"]
mod tests;
