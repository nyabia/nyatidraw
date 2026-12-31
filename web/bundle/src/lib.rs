use sha2::{Digest, Sha256};
use std::{
    env,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use wasm_bindgen_cli_support::Bindgen;

const TARGET: &str = "wasm32-unknown-unknown";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Assembles the same editor for the static site and the native executable.
///
/// # Errors
/// Fails if either module, its bindings or any required resource cannot be built.
pub fn build(root: &Path, target: &Path, out: &Path, release: bool) -> Result<()> {
    if out.read_dir()?.next().is_some() {
        return Err("the web bundle staging directory must be empty".into());
    }
    let editor = root.join("web/editor");
    let bindings = out.join("pkg");
    let modules = compile(root, target, release)?;
    generate(&modules, "nyatidraw_gpui_web", "editor", &bindings)?;
    let worker = worker_assets(root, &modules, &out.join("worker"))?;

    for file in ["start.js", "wasm.js"] {
        fs::copy(editor.join(file), out.join(file))?;
    }
    fs::copy(
        root.join("crates/editor-gpui/assets/IBM-Plex-LICENSE.txt"),
        out.join("IBM-Plex-LICENSE.txt"),
    )?;
    fs::copy(
        root.join("THIRD-PARTY-ASSETS.txt"),
        out.join("THIRD-PARTY-ASSETS.txt"),
    )?;
    let integration = out.join("integration");
    fs::create_dir(&integration)?;
    for entry in root.join("web-integration").read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && matches!(
                entry.path().extension().and_then(|e| e.to_str()),
                Some("js" | "html" | "css")
            )
        {
            fs::copy(entry.path(), integration.join(entry.file_name()))?;
        }
    }

    let wasm = bindings.join("editor_bg.wasm");
    let wasm_name = format!("editor-{}.wasm", file_hash(&wasm)?);
    fs::rename(wasm, out.join(&wasm_name))?;
    let js = bindings.join("editor.js");
    let source = fs::read_to_string(&js)?;
    let call = "arg0.requestAdapter(arg1)";
    if !source.contains(call) {
        return Err("wasm-bindgen changed the WebGPU adapter binding".into());
    }
    let source = source
        .replace(call, "editorAdapter(arg0, arg1)")
        .replace("editor_bg.wasm", &format!("../{wasm_name}"));
    let policy = fs::read_to_string(editor.join("adapter.js"))?;
    fs::write(js, format!("{source}\n{policy}"))?;
    let package = package_name(&bindings)?;
    fs::rename(bindings, out.join(&package))?;
    let start = file_hash(&out.join("start.js"))?;
    let html = fs::read_to_string(editor.join("index.html"))?
        .replace("./start.js", &format!("./start.js?v={start}"))
        .replace("./pkg/editor_bg.wasm", &format!("./{wasm_name}"))
        .replace("./pkg/editor.js", &format!("./{package}/editor.js"))
        .replace(
            "id=\"worker-assets\"></script>",
            &format!("id=\"worker-assets\">{worker}</script>"),
        );
    fs::write(out.join("index.html"), html)?;
    validate(out)
}

fn compile(root: &Path, target: &Path, release: bool) -> Result<PathBuf> {
    let flags = web_flags(root);
    let executable = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    for (command, package) in [
        ("rustc", "nyatidraw-gpui-web"),
        ("build", "nyatidraw-web-worker"),
    ] {
        let mut cargo = Command::new(&executable);
        cargo
            .current_dir(root)
            .args([
                command,
                "--locked",
                "--target",
                TARGET,
                "-p",
                package,
                "--target-dir",
            ])
            .arg(target);
        // Native build-script cfgs (especially CARGO_CFG_WINDOWS) would also
        // reach dependency build scripts for wasm, enabling native backends.
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("CARGO_CFG_") || name.starts_with("CARGO_FEATURE_") {
                cargo.env_remove(&key);
            }
        }
        for key in [
            "RUSTC_WORKSPACE_WRAPPER",
            "CARGO_MAKEFLAGS",
            "MAKEFLAGS",
            "MFLAGS",
            "RUSTFLAGS",
            "CARGO_BUILD_TARGET",
        ] {
            cargo.env_remove(key);
        }
        cargo.env("CARGO_ENCODED_RUSTFLAGS", &flags);
        if env::var_os("CC_wasm32_unknown_unknown").is_none() {
            let llvm = Path::new(r"C:\Program Files\LLVM\bin\clang.exe");
            cargo.env(
                "CC_wasm32_unknown_unknown",
                if cfg!(windows) && llvm.is_file() {
                    llvm
                } else {
                    Path::new("clang")
                },
            );
        }
        if release {
            cargo.arg("--release");
        } else {
            cargo.env("CARGO_PROFILE_DEV_DEBUG", "0");
        }
        if command == "rustc" {
            cargo.args(["--", "-C", "link-arg=-zstack-size=8388608"]);
        }
        if !cargo.status()?.success() {
            return Err(format!(
                "Could not build {package}. Check the compiler output, Clang and the {TARGET} target ('rustup target add {TARGET}'), or set NYATIDRAW_WEB_BUNDLE to a complete prebuilt editor."
            ).into());
        }
    }
    Ok(target
        .join(TARGET)
        .join(if release { "release" } else { "debug" }))
}

fn web_flags(root: &Path) -> String {
    let mut flags = vec!["-Cdebuginfo=0".to_owned()];
    let mut remap = |path: &Path, prefix: &str| {
        let local = path.to_string_lossy();
        for name in [local.to_string(), local.replace('\\', "/")] {
            flags.push(format!("--remap-path-prefix={name}=/{prefix}"));
            if cfg!(windows) && !local.starts_with(r"\\?\") {
                flags.push(format!(r"--remap-path-prefix=\\?\{name}=/{prefix}"));
                flags.push(format!("--remap-path-prefix=//?/{name}=/{prefix}"));
            }
        }
    };
    if let Some(home) = env::home_dir() {
        remap(&home, "user");
        for (key, name) in [("CARGO_HOME", "cargo"), ("RUSTUP_HOME", "rustup")] {
            let path =
                env::var_os(key).map_or_else(|| home.join(format!(".{name}")), PathBuf::from);
            remap(&path, name);
        }
    }
    remap(root, "workspace");
    flags.join("\x1f")
}

fn generate(modules: &Path, module: &str, name: &str, dir: &Path) -> Result<()> {
    Bindgen::new()
        .input_path(modules.join(format!("{module}.wasm")))
        .out_name(name)
        .web(true)?
        .typescript(false)
        .remove_name_section(true)
        .generate(dir)?;
    Ok(())
}

fn worker_assets(root: &Path, modules: &Path, output: &Path) -> Result<String> {
    fs::create_dir(output)?;
    let tmp = tempfile::tempdir_in(output)?;
    generate(modules, "nyatidraw_web_worker", "ntdr", tmp.path())?;
    let write = |base: &str, ext: &str, bytes: &[u8]| -> io::Result<String> {
        let hash = asset_id(Sha256::digest(bytes));
        let name = format!("{base}-{hash}.{ext}");
        fs::write(output.join(&name), bytes)?;
        Ok(name)
    };
    let wasm = write("ntdr", "wasm", &fs::read(tmp.path().join("ntdr_bg.wasm"))?)?;
    let source = fs::read_to_string(tmp.path().join("ntdr.js"))?.replace("ntdr_bg.wasm", &wasm);
    let js = write("ntdr", "js", source.as_bytes())?;
    let worker = root.join("web/worker");
    let storage = write("storage", "js", &fs::read(worker.join("storage.js"))?)?;
    let entry = fs::read_to_string(worker.join("recovery.js"))?
        .replace("./ntdr.js", &format!("./{js}"))
        .replace("./storage.js", &format!("./{storage}"))
        .replace("ntdr_bg.wasm", &wasm);
    let entry = write("recovery", "js", entry.as_bytes())?;
    let json = format!(r#"{{"protocol":2,"entry":"{entry}","storage":"{storage}"}}"#);
    fs::write(output.join("manifest.json"), &json)?;
    Ok(json)
}

fn asset_id(digest: sha2::digest::Output<Sha256>) -> String {
    let mut id = String::with_capacity(20);
    for byte in &digest[..10] {
        write!(id, "{byte:02x}").expect("writing into a String");
    }
    id
}

fn file_hash(path: &Path) -> io::Result<String> {
    Ok(asset_id(Sha256::digest(fs::read(path)?)))
}

fn package_name(dir: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash_tree(dir, &mut hash)?;
    Ok(format!("pkg-{}", asset_id(hash.finalize())))
}

fn hash_tree(dir: &Path, hash: &mut Sha256) -> io::Result<()> {
    let mut paths = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    for path in paths {
        if path.is_symlink() {
            return Err(io::Error::other("unexpected link in web bindings"));
        }
        hash.update(path.file_name().unwrap().as_encoded_bytes());
        if path.is_dir() {
            hash_tree(&path, hash)?;
        } else {
            hash.update(Sha256::digest(fs::read(path)?));
        }
    }
    Ok(())
}

fn is_hashed_name(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
        .is_some_and(|id| id.len() == 20 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn hashed_name<'a>(source: &'a str, prefix: &str, suffix: &str) -> Result<&'a str> {
    source
        .split('"')
        .filter_map(|s| s.strip_prefix("./"))
        .find(|s| is_hashed_name(s, prefix, suffix))
        .ok_or_else(|| format!("missing reference to {prefix}…{suffix}").into())
}

fn verify_asset(root: &Path, name: &str) -> Result<()> {
    let path = root.join(name);
    let bytes = fs::read(&path).map_err(|e| format!("embedded asset {name}: {e}"))?;
    let hash = asset_id(Sha256::digest(&bytes));
    if bytes.is_empty()
        || !name.contains(&hash)
        || (path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
            && !bytes.starts_with(b"\0asm\x01\0\0\0"))
    {
        return Err(format!("invalid embedded web asset {name}").into());
    }
    Ok(())
}

/// # Errors
/// Rejects incomplete prebuilt input before it can be shipped with Outlink.
pub fn validate(dir: &Path) -> Result<()> {
    let html = fs::read_to_string(dir.join("index.html"))?;
    if !html.contains(&format!(
        "./start.js?v={}",
        file_hash(&dir.join("start.js"))?
    )) {
        return Err("editor bootstrap does not match the editor index".into());
    }
    let wasm = hashed_name(&html, "editor-", ".wasm")?;
    verify_asset(dir, wasm)?;
    let bindings = hashed_name(&html, "pkg-", "/editor.js")?;
    let package = bindings.trim_end_matches("/editor.js");
    if package_name(&dir.join(package))? != package {
        return Err("editor bindings or imports do not match the embedded editor".into());
    }
    for file in [
        bindings,
        "start.js",
        "wasm.js",
        "integration/nyatidraw.js",
        "IBM-Plex-LICENSE.txt",
        "THIRD-PARTY-ASSETS.txt",
    ] {
        if dir.join(file).metadata()?.len() == 0 {
            return Err(format!("empty web asset {file}").into());
        }
    }

    let worker = dir.join("worker");
    let json = fs::read_to_string(worker.join("manifest.json"))?;
    let manifest: serde_json::Value = serde_json::from_str(&json)?;
    if !html.contains(json.trim()) || manifest["protocol"] != 2 {
        return Err("missing or incompatible worker manifest".into());
    }
    let entry = manifest["entry"].as_str().ok_or("missing worker entry")?;
    if !is_hashed_name(entry, "recovery-", ".js") {
        return Err("invalid worker entry".into());
    }
    verify_asset(&worker, entry)?;
    let script = fs::read_to_string(worker.join(entry))?;
    let storage = hashed_name(&script, "storage-", ".js")?;
    if manifest["storage"] != storage {
        return Err("worker storage does not match the manifest".into());
    }
    verify_asset(&worker, storage)?;
    for ext in [".wasm", ".js"] {
        verify_asset(&worker, hashed_name(&script, "ntdr-", ext)?)?;
    }
    Ok(())
}
