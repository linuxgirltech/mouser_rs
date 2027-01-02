//! Unit tests for `dbus::device`, compiled into it via `#[path]`.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use libpipsqueak::test_support::managed_device_with;
use libpipsqueak::{Device, DeviceBackend, DeviceType, HidrawDevice};
use tokio::sync::{Notify, RwLock};
use zbus::export::futures_core::Stream;
use zbus::{Connection, MatchRule, MessageStream, message};

use super::*;
use crate::dbus::fixture;
use crate::names::IFACE_PREFIX;

fn iface() -> DeviceIface {
    let paths = ["/test/profile/p0", "/test/profile/p1"]
        .map(|p| OwnedObjectPath::try_from(p).unwrap())
        .to_vec();
    DeviceIface::new(fixture::shared(), paths)
}

#[tokio::test]
async fn model_is_bus_vendor_product_version() {
    assert_eq!(iface().model().await, "usb:046d:c08b:0");
}

#[tokio::test]
async fn name_and_firmware_come_from_the_device() {
    let device = iface();
    assert_eq!(device.name().await, "fake");
    assert_eq!(device.firmware_version().await, "1.2");
}

#[tokio::test]
async fn the_device_type_goes_out_as_libratbags_number() {
    // 0 is "unspecified", so a mouse sent as 0 would lose Piper's left/right page.
    for (device_type, wire) in [
        (DeviceType::Other, 1),
        (DeviceType::Mouse, 2),
        (DeviceType::Keyboard, 3),
    ] {
        let (iface, device, _log) = fake(false, None);
        device.write().await.device_mut().device_type = device_type;
        assert_eq!(iface.device_type().await, wire, "{device_type:?}");
    }
}

#[tokio::test]
async fn profiles_are_the_paths_it_was_given_in_order() {
    let paths: Vec<String> = iface()
        .profiles()
        .await
        .iter()
        .map(|p| p.to_string())
        .collect();
    assert_eq!(paths, ["/test/profile/p0", "/test/profile/p1"]);
}

// --- commit ---

const PATH: &str = "/test/device/hidraw3";
const WAIT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(200);

/// What the fake backend saw.
#[derive(Default)]
struct Log {
    /// Profile 0's report rate at each write.
    writes: Mutex<Vec<u32>>,
    reloads: AtomicUsize,
    gate_timed_out: AtomicBool,
    written: Notify,
}

struct Fake {
    log: Arc<Log>,
    fail: bool,
    // Mutex only for Sync; DeviceBackend needs it and Receiver isn't.
    gate: Mutex<Option<mpsc::Receiver<()>>>,
}

impl DeviceBackend for Fake {
    fn commit(&mut self, device: &mut Device, _: &mut HidrawDevice) -> libpipsqueak::Result<()> {
        if let Some(gate) = self.gate.get_mut().unwrap().take()
            && gate.recv_timeout(WAIT).is_err()
        {
            self.log.gate_timed_out.store(true, Ordering::SeqCst);
        }
        let rate = device.profile(0).map_or(0, |p| p.report_rate);
        self.log.writes.lock().unwrap().push(rate);
        self.log.written.notify_one();
        if self.fail {
            let gone = std::io::Error::from(std::io::ErrorKind::NotConnected);
            Err(libpipsqueak::Error::io(PATH, gone))
        } else {
            Ok(())
        }
    }

    fn reload(&mut self, _: &mut Device, _: &mut HidrawDevice) -> libpipsqueak::Result<()> {
        self.log.reloads.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn fake(fail: bool, gate: Option<mpsc::Receiver<()>>) -> (DeviceIface, SharedDevice, Arc<Log>) {
    let log = Arc::new(Log::default());
    let backend = Fake {
        log: Arc::clone(&log),
        fail,
        gate: Mutex::new(gate),
    };
    let managed = managed_device_with(fixture::device(), None, Box::new(backend));
    let device: SharedDevice = Arc::new(RwLock::new(managed));
    (DeviceIface::new(Arc::clone(&device), vec![]), device, log)
}

/// One connection emits, another listens for its `Resync`.
struct Bus {
    conn: Connection,
    _listener: Connection,
    resyncs: MessageStream,
}

impl Bus {
    async fn new() -> Self {
        let conn = Connection::session()
            .await
            .expect("these tests need a session bus ($DBUS_SESSION_BUS_ADDRESS)");
        let listener = Connection::session().await.unwrap();
        let iface = format!("{IFACE_PREFIX}.Device");
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(conn.unique_name().unwrap().as_str())
            .path(PATH)
            .interface(iface.as_str())
            .member("Resync")
            .build()
            .unwrap();
        let resyncs = MessageStream::for_match_rule(rule, &listener, None)
            .await
            .unwrap();
        Self {
            conn,
            _listener: listener,
            resyncs,
        }
    }

    fn emitter(&self) -> SignalEmitter<'_> {
        SignalEmitter::new(&self.conn, PATH).unwrap()
    }

    async fn resync_within(&mut self, wait: Duration) -> bool {
        let stream = &mut self.resyncs;
        let next = std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx));
        matches!(tokio::time::timeout(wait, next).await, Ok(Some(Ok(_))))
    }
}

async fn written(log: &Log) {
    tokio::time::timeout(WAIT * 2, log.written.notified())
        .await
        .expect("the write never ran");
}

/// Long enough for a stray second write to show up.
async fn settle() {
    tokio::time::sleep(QUIET).await;
}

#[tokio::test]
async fn commit_returns_before_the_write_finishes() {
    let (open, gate) = mpsc::channel();
    let (iface, _, log) = fake(false, Some(gate));
    let bus = Bus::new().await;

    assert!(iface.commit(bus.emitter()).await.is_ok());
    open.send(()).ok();
    written(&log).await;
    assert!(
        !log.gate_timed_out.load(Ordering::SeqCst),
        "Commit() waited for the write"
    );
}

#[tokio::test]
async fn a_failed_commit_still_returns_ok() {
    let (iface, _, log) = fake(true, None);
    let bus = Bus::new().await;

    assert!(iface.commit(bus.emitter()).await.is_ok());
    written(&log).await;
}

#[tokio::test]
async fn the_write_sees_what_was_staged() {
    let (iface, device, log) = fake(false, None);
    let bus = Bus::new().await;
    device
        .write()
        .await
        .device_mut()
        .profile_mut(0)
        .unwrap()
        .set_report_rate(500)
        .unwrap();

    iface.commit(bus.emitter()).await.unwrap();
    written(&log).await;
    settle().await;
    assert_eq!(*log.writes.lock().unwrap(), [500]);
}

#[tokio::test]
async fn each_commit_writes_again() {
    let (iface, _, log) = fake(false, None);
    let bus = Bus::new().await;

    iface.commit(bus.emitter()).await.unwrap();
    written(&log).await;
    iface.commit(bus.emitter()).await.unwrap();
    written(&log).await;
    settle().await;
    assert_eq!(log.writes.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_successful_commit_sends_no_resync_and_does_not_reload() {
    let (iface, _, log) = fake(false, None);
    let mut bus = Bus::new().await;

    iface.commit(bus.emitter()).await.unwrap();
    written(&log).await;
    assert!(!bus.resync_within(QUIET).await, "Resync after a good write");
    assert_eq!(log.reloads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_failed_commit_sends_resync() {
    let (iface, _, _) = fake(true, None);
    let mut bus = Bus::new().await;

    iface.commit(bus.emitter()).await.unwrap();
    assert!(
        bus.resync_within(WAIT).await,
        "no Resync after a failed write"
    );
}

#[tokio::test]
async fn the_device_is_reloaded_before_resync_goes_out() {
    // Clients re-read every property on Resync, so it must be fresh by then.
    let (iface, _, log) = fake(true, None);
    let mut bus = Bus::new().await;

    iface.commit(bus.emitter()).await.unwrap();
    assert!(
        bus.resync_within(WAIT).await,
        "no Resync after a failed write"
    );
    assert_eq!(log.reloads.load(Ordering::SeqCst), 1);
}
