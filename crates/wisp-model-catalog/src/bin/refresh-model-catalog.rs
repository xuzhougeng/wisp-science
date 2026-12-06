//! Rewrite the checked-in model catalog snapshot from models.dev.
//!
//! `cargo run -p wisp-model-catalog --features fetch --bin refresh-model-catalog [-- <path>]`
//!
//! Writes to `<path>`, or to this crate's `model_catalog.snapshot.json` when no
//! path is given. Needs network access; `scripts/refresh_model_catalog.sh`
//! wraps it.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let dest = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("model_catalog.snapshot.json")
        });
    let json = match wisp_model_catalog::fetch_distilled() {
        Ok(json) => json,
        Err(err) => {
            eprintln!(
                "models.dev fetch failed: {}",
                wisp_model_catalog::error_chain(&*err)
            );
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = std::fs::write(&dest, json) {
        eprintln!("write {}: {err}", dest.display());
        return ExitCode::FAILURE;
    }
    println!("snapshot updated: {}", dest.display());
    ExitCode::SUCCESS
}
