use libpipsqueak::Context;

fn main() -> libpipsqueak::error::Result<()> {
    let data_dir = std::env::var_os("LIBPIPSQUEAK_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices").into());
    let mut ctx = Context::with_data_dir(data_dir)?;
    ctx.probe_all()?;
    let mouse = ctx
        .devices_mut()
        .iter_mut()
        .find(|d| d.device().driver == "keychron")
        .expect("no keychron found");

    let active = mouse
        .device()
        .active_profile()
        .expect("one profile is active");
    let (index, before) = (active.index, active.report_rate);

    let after = if before == 1000 { 500 } else { 1000 };
    mouse
        .device_mut()
        .profile_mut(index)?
        .set_report_rate(after)?;
    mouse.commit()?;
    mouse.reload()?;
    let now = mouse
        .device()
        .active_profile()
        .expect("one profile is active")
        .report_rate;
    assert_eq!(now, after);
    mouse
        .device_mut()
        .profile_mut(index)?
        .set_report_rate(before)?;
    mouse.commit()
}
