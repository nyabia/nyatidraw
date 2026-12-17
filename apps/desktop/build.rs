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
    let explicit = env::var_os("NYATIDRAW_WEB_BUNDLE");
    let root = explicit.as_ref().map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/gpui-web/release/public"),
        std::path::PathBuf::from,
    );
    if root.join("index.html").is_file() {
        println!("cargo:rerun-if-changed={}", root.display());
        include_editor(&root, &root, &mut code);
    } else {
        assert!(
            explicit.is_none(),
            "NYATIDRAW_WEB_BUNDLE needs an index.html"
        );
        println!(
            "cargo:rerun-if-changed={}",
            root.join("index.html").display()
        );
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
        embed_resource::compile_for(
            "assets/nyatidraw.rc",
            ["nyatidraw-gpui-desktop"],
            embed_resource::NONE,
        )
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
        println!("cargo:rustc-link-arg-bin=nyatidraw-gpui-desktop={reserve}");
    }
}
