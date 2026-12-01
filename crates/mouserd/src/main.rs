//! mouserd: libmouser over D-Bus. Argument parsing and logging work; service setup doesn't yet.

// TODO: delete once the `todo!()` bodies are filled in.
#![allow(unused_variables, dead_code)]

mod dbus;
mod names;
mod state;

use std::path::PathBuf;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "mouserd", version, about = "libmouser D-Bus daemon")]
struct Args {
    /// Use the session bus. For development: no root, no policy file.
    #[arg(long)]
    session: bool,

    /// Defaults to $LIBMOUSER_DATA_DIR, else the compiled-in path.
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
        .unwrap_or_else(|_| EnvFilter::new(format!("mouserd={default},libmouser={default}")));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}

/// Order matters:
///
/// 1. build the `Context` from the data dir;
/// 2. probe (`args.device`, else `probe_all`);
/// 3. build the connection, serve the Manager and every device's tree, and
///    request [`names::BUS_NAME`] last, so clients see a full tree;
/// 4. watch udev via `AsyncFd`, adding and removing objects and emitting
///    `PropertiesChanged` for `Manager.Devices`;
/// 5. wait for SIGINT/SIGTERM.
async fn run(args: Args) -> anyhow::Result<()> {
    todo!()
}
