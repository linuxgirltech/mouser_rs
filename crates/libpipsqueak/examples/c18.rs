use libpipsqueak::Context;
use libpipsqueak::types::Dpi;

fn main() -> libpipsqueak::error::Result<()> {
    let data_dir = std::env::var_os("LIBPIPSQUEAK_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices").into());
    let mut ctx = Context::with_data_dir(data_dir)?;
    ctx.probe_all()?;
    let mouse = ctx
        .devices_mut()
        .iter_mut()
        .find(|d| d.device().driver == "c18")
        .expect("no c18 found");

    mouse
        .device_mut()
        .profile_mut(0)?
        .resolution_mut(0)?
        .set_dpi(Dpi::Single(800))?;
    mouse.commit()
}
