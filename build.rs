use std::{env, fmt::Write as _, fs, path::Path};

fn include_editor(dir: &Path, root: &Path, code: &mut String) {
    let mut entries = fs::read_dir(dir)
        .expect("web bundle")
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        assert!(!path.is_symlink(), "unexpected link in web bundle");
        if path.is_dir() {
            include_editor(&path, root, code);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let staged = std::path::PathBuf::from(env::var_os("OUT_DIR").unwrap())
                .join("web")
                .join(&relative);
            fs::create_dir_all(staged.parent().unwrap()).unwrap();
            fs::copy(&path, &staged).expect("copy embedded web asset");
            writeln!(
                code,
                "({:?}, include_bytes!({:?})),",
                format!("/{relative}"),
                staged.to_str().unwrap()
            )
            .unwrap();
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=NYATIDRAW_WEB_BUNDLE");
    let mut code = String::from("&[");
    let out = std::path::PathBuf::from(env::var_os("OUT_DIR").unwrap());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        code.push(']');
        fs::write(out.join("editor_assets.rs"), code).unwrap();
        return;
    }
    if let Some(bundle) = env::var_os("NYATIDRAW_WEB_BUNDLE") {
        let dir = Path::new(&bundle);
        println!("cargo:rerun-if-changed={}", dir.display());
        nyatidraw_web_bundle::validate(dir).expect("invalid NYATIDRAW_WEB_BUNDLE");
        include_editor(dir, dir, &mut code);
    } else {
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            "web",
            "web-integration",
            "crates",
            "THIRD-PARTY-ASSETS.txt",
        ] {
            println!("cargo:rerun-if-changed={path}");
        }
        println!("cargo:rerun-if-env-changed=CC_wasm32_unknown_unknown");
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let bundle = tempfile::tempdir_in(&out).unwrap();
        nyatidraw_web_bundle::build(root, &out.join("web-target"), bundle.path(), true)
            .expect("could not build the embedded Outlink editor");
        include_editor(bundle.path(), bundle.path(), &mut code);
    }
    code.push(']');
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("editor_assets.rs"),
        code,
    )
    .unwrap();
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/nyatidraw.rc");
        println!("cargo:rerun-if-changed=assets/nyatidraw.ico");
        embed_resource::compile_for("assets/nyatidraw.rc", ["nyatidraw"], embed_resource::NONE)
            .manifest_required()
            .expect("embed the Windows application icon");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Rendering the full nested dock in a debug build exceeds the default
        // 1 MiB Win32 main stack. Windows commits the reserved pages on demand.
        let reserve = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            "/STACK:16777216"
        } else {
            "-Wl,--stack,16777216"
        };
        println!("cargo:rustc-link-arg-bin=nyatidraw={reserve}");
    }
}
