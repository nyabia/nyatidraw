use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let out = PathBuf::from(args.next().ok_or("missing staging directory")?);
    let profile = args.next().ok_or("missing profile")?;
    let toolchain = args.next().ok_or("missing web toolchain")?;
    let root = env::current_dir()?;
    nyatidraw_web_bundle::build(
        &root,
        &root.join("target/gpui-web-cargo"),
        &out,
        toolchain.to_str().ok_or("invalid toolchain")?,
        profile == "release",
    )
}
