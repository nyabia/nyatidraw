#![forbid(unsafe_code)]

fn main() {
    if let Err(error) = nyatidraw_cli::run() {
        eprintln!("nyatidraw-cli: {error}");
        std::process::exit(1);
    }
}
