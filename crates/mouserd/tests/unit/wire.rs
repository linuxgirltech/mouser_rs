//! What clients see on the bus, compiled into `dbus` via `#[path]`.
//!
//! The other tests call the Rust methods, so they can't see the names zbus
//! puts on the wire: `api_version` went out as `ApiVersion` and nothing
//! failed. These serve a full tree, introspect it from a second connection,
//! and hold every interface to `docs/dbus-api.md`: member names, property
//! types and read/write access.

use std::collections::BTreeSet;
use std::sync::Arc;

use tokio::sync::RwLock;
use zbus::Connection;
use zbus::fdo::IntrospectableProxy;

use crate::dbus::fixture;
use crate::dbus::manager::Manager;
use crate::dbus::tree;
use crate::names::{self, IFACE_PREFIX, MANAGER_PATH};
use crate::state::State;

const ID: &str = "hidraw3";

/// One interface as the bus describes it.
#[derive(Debug, PartialEq, Eq)]
struct Shape {
    /// `(name, type, access)`
    properties: BTreeSet<(String, String, String)>,
    methods: BTreeSet<String>,
    signals: BTreeSet<String>,
}

impl Shape {
    fn new(properties: &[(&str, &str, &str)], methods: &[&str], signals: &[&str]) -> Self {
        Self {
            properties: properties
                .iter()
                .map(|(n, t, a)| ((*n).to_owned(), (*t).to_owned(), (*a).to_owned()))
                .collect(),
            methods: methods.iter().map(|m| (*m).to_owned()).collect(),
            signals: signals.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

const R: &str = "read";
const RW: &str = "readwrite";

/// A served Manager and one exported fixture device, plus a client.
struct Served {
    _server: Connection,
    client: Connection,
    destination: String,
}

async fn served() -> Served {
    let server = Connection::session()
        .await
        .expect("these tests need a session bus ($DBUS_SESSION_BUS_ADDRESS)");
    let client = Connection::session().await.unwrap();
    let state = Arc::new(RwLock::new(State::new()));
    server
        .object_server()
        .at(MANAGER_PATH, Manager::new(Arc::clone(&state)))
        .await
        .unwrap();
    let device = libmouser::test_support::managed_device(fixture::device(), None);
    let reg = tree::export(server.object_server(), ID, device)
        .await
        .unwrap();
    state.write().await.insert(reg);
    let destination = server.unique_name().unwrap().to_string();
    Served {
        _server: server,
        client,
        destination,
    }
}

impl Served {
    async fn shape(&self, path: &str, iface: &str) -> Shape {
        let xml = IntrospectableProxy::builder(&self.client)
            .destination(self.destination.as_str())
            .path(path)
            .build()
            .await
            .unwrap()
            .introspect()
            .await
            .unwrap();
        let name = format!("{IFACE_PREFIX}.{iface}");
        parse(&xml, &name).unwrap_or_else(|| panic!("{path} doesn't serve {name}:\n{xml}"))
    }
}

/// Pull one `<interface>` out of introspection XML. Enough of a parser for
/// what zbus writes; not a general one.
fn parse(xml: &str, iface: &str) -> Option<Shape> {
    let open = format!("<interface name=\"{iface}\">");
    let body = xml.split_once(&open)?.1.split_once("</interface>")?.0;
    let mut shape = Shape::new(&[], &[], &[]);
    for tag in body.split('<').skip(1) {
        let (kind, rest) = tag.split_once(' ').unwrap_or((tag, ""));
        let name = attr(rest, "name");
        match kind {
            "property" => {
                shape.properties.insert((
                    name.unwrap_or_default(),
                    attr(rest, "type").unwrap_or_default(),
                    attr(rest, "access").unwrap_or_default(),
                ));
            }
            "method" => {
                shape.methods.extend(name);
            }
            "signal" => {
                shape.signals.extend(name);
            }
            _ => {}
        }
    }
    Some(shape)
}

fn attr(tag: &str, key: &str) -> Option<String> {
    let start = format!("{key}=\"");
    Some(tag.split_once(&start)?.1.split_once('"')?.0.to_owned())
}

#[tokio::test]
async fn manager() {
    let bus = served().await;
    assert_eq!(
        bus.shape(MANAGER_PATH, "Manager").await,
        Shape::new(&[("APIVersion", "i", R), ("Devices", "ao", R)], &[], &[]),
    );
}

#[tokio::test]
async fn device() {
    let bus = served().await;
    assert_eq!(
        bus.shape(&names::device_path(ID), "Device").await,
        Shape::new(
            &[
                ("Model", "s", R),
                ("Name", "s", R),
                ("FirmwareVersion", "s", R),
                ("Profiles", "ao", R),
            ],
            &["Commit"],
            &["Resync"],
        ),
    );
}

#[tokio::test]
async fn profile() {
    let bus = served().await;
    assert_eq!(
        bus.shape(&names::profile_path(ID, 0), "Profile").await,
        Shape::new(
            &[
                ("Index", "u", R),
                ("Name", "s", RW),
                ("Disabled", "b", RW),
                ("IsActive", "b", R),
                ("IsDirty", "b", R),
                ("Resolutions", "ao", R),
                ("Buttons", "ao", R),
                ("Leds", "ao", R),
                ("AngleSnapping", "i", RW),
                ("Debounce", "i", RW),
                ("Debounces", "au", R),
                ("ReportRate", "u", RW),
                ("ReportRates", "au", R),
            ],
            &["SetActive"],
            &[],
        ),
    );
}

#[tokio::test]
async fn resolution() {
    let bus = served().await;
    assert_eq!(
        bus.shape(&names::resolution_path(ID, 0, 0), "Resolution")
            .await,
        Shape::new(
            &[
                ("Index", "u", R),
                ("Capabilities", "au", R),
                ("IsActive", "b", R),
                ("IsDefault", "b", R),
                ("IsDisabled", "b", RW),
                ("Resolution", "v", RW),
                ("Resolutions", "au", R),
            ],
            &["SetActive", "SetDefault"],
            &[],
        ),
    );
}

#[tokio::test]
async fn button() {
    let bus = served().await;
    assert_eq!(
        bus.shape(&names::button_path(ID, 0, 0), "Button").await,
        Shape::new(
            &[
                ("Index", "u", R),
                ("Mapping", "(uv)", RW),
                ("ActionTypes", "au", R),
            ],
            &[],
            &[],
        ),
    );
}

#[tokio::test]
async fn led() {
    let bus = served().await;
    assert_eq!(
        bus.shape(&names::led_path(ID, 0, 0), "Led").await,
        Shape::new(
            &[
                ("Index", "u", R),
                ("Mode", "u", RW),
                ("Modes", "au", R),
                ("Color", "(uuu)", RW),
                ("ColorDepth", "u", R),
                ("EffectDuration", "u", RW),
                ("Brightness", "u", RW),
            ],
            &[],
            &[],
        ),
    );
}

/// A client reads the version by name before anything else; Piper won't
/// start without it.
#[tokio::test]
async fn the_api_version_answers_to_its_wire_name() {
    let bus = served().await;
    let props = zbus::fdo::PropertiesProxy::builder(&bus.client)
        .destination(bus.destination.as_str())
        .path(MANAGER_PATH)
        .build()
        .await
        .unwrap();
    let iface = format!("{IFACE_PREFIX}.Manager");
    let version = props
        .get(iface.as_str().try_into().unwrap(), "APIVersion")
        .await
        .expect("Get(Manager, \"APIVersion\")");
    assert_eq!(i32::try_from(version).unwrap(), names::API_VERSION);
}
