//! pipsqueakd: libpipsqueak over D-Bus.

mod dbus;
mod hotplug;
mod names;
mod state;

use anyhow::Context as _;
use std::{path::PathBuf, sync::Arc};

use clap::Parser;
use libpipsqueak::{Context, enumerate::Monitor};

use crate::{
    dbus::manager::Manager,
    names::MANAGER_PATH,
    state::{SharedState, State},
};
use tokio::sync::RwLock;
use zbus::connection::Builder;

#[derive(Debug, Parser)]
#[command(name = "pipsqueakd", version, about = "libpipsqueak D-Bus daemon")]
struct Args {
    /// Use the session bus. For development: no root, no policy file.
    #[arg(long)]
    session: bool,

    /// Defaults to $LIBPIPSQUEAK_DATA_DIR, else the compiled-in path.
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Probe only this node rather than enumerating. Repeatable.
    #[arg(long, value_name = "PATH")]
    device: Vec<PathBuf>,

    /// -v for debug, -vv for trace. `RUST_LOG` overrides this.
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    init_tracing(args.verbose);

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(args))
}

fn init_tracing(verbose: u8) {
    use tracing_subscriber::EnvFilter;

    let default = match verbose {
        0 => "info",
        1 => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("pipsqueakd={default},libpipsqueak={default}")));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}

/// Order matters:
///
/// 1. build the `Context` from the data dir;
/// 2. start the udev monitor before probing, so a plug mid-probe isn't lost.
///    Not with `--device`, which means only those nodes;
/// 3. probe (`args.device`, else `probe_all`);
/// 4. build the connection, serve the Manager and every device's tree, and
///    request [`names::BUS_NAME`] last, so clients see a full tree;
/// 5. follow hotplug via `AsyncFd`, adding and removing objects and emitting
///    `PropertiesChanged` for `Manager.Devices`, until SIGINT or SIGTERM.
async fn run(args: Args) -> anyhow::Result<()> {
    // 1. Context
    let dir = args.data_dir.unwrap_or_else(libpipsqueak::default_data_dir);
    let mut ctx = Context::with_data_dir(&dir)
        .with_context(|| format!("loading the device database from {}", dir.display()))?;

    // 2. Start listening before enumerating
    // --device means "only these nodes", so no hotplug then
    let monitor = if args.device.is_empty() {
        Some(Monitor::new().context("starting the udev monitor")?)
    } else {
        None
    };

    // 3. Probe
    if args.device.is_empty() {
        ctx.probe_all()?;
    } else {
        for path in &args.device {
            Context::log_probe(path, ctx.add_node(path));
        }
    }
    let devices = ctx.take_devices();

    // 4. Connection
    let builder = if args.session {
        Builder::session()
    } else {
        Builder::system()
    };
    let state: SharedState = Arc::new(RwLock::new(State::new()));
    let conn = builder
        .serve_at(MANAGER_PATH, Manager::new(Arc::clone(&state)))
        .build()
        .await?;
    let mut next_virtual: usize = 0;
    hotplug::add_devices(conn.object_server(), &state, devices, &mut next_virtual).await;

    // Last, so clients never see a half-built tree.
    conn.request_name(names::BUS_NAME)
        .await
        .with_context(|| format!("taking {} (is ratbagd running?)", names::BUS_NAME))?;
    tracing::info!(name = names::BUS_NAME, "ready");

    // 5. Hotplug
    let hotplug = async {
        match monitor {
            Some(m) => {
                hotplug::Hotplug::new(conn.clone(), Arc::clone(&state), ctx, next_virtual)
                    .await?
                    .run(m)
                    .await
            }
            None => std::future::pending().await,
        }
    };

    tokio::select! {
        r = hotplug => r,
        r = shutdown() => r,
    }
}

/// Waits for SIGINT or SIGTERM. systemd stops services with SIGTERM.
async fn shutdown() -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut term = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
    let mut int = signal(SignalKind::interrupt()).context("listening for SIGINT")?;

    tokio::select! {
        _ = term.recv() => tracing::info!("SIGTERM, shutting down"),
        _ = int.recv() => tracing::info!("SIGINT, shutting down"),
    }
    Ok(())
}
