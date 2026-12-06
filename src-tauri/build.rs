//! Build script: purge stale bundled seed copies before Tauri re-copies
//! resources, and bake the models.dev model catalog into the binary.
//!
//! Tauri's map-form `resources` merge into `target/{profile}/seed` and never
//! delete removed files, so renamed demos (and old CRISPR/enzyme seeds) linger
//! beside the binary and show up as extra Example-project sessions.

use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    purge_stale_seed_dirs();
    bake_model_catalog();
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let mut attributes = tauri_build::Attributes::new();
    if msvc {
        // The linker below owns the manifest for all executable targets.
        // A second manifest in tauri-build's app-only .res causes CVT1100.
        attributes = attributes
            .windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest());
    }
    tauri_build::try_build(attributes).expect("build Tauri resources");
    // Unit-test and example executables also import Common Controls v6
    // (TaskDialogIndirect). They must start without post-build binary patches.
    if msvc {
        let manifest = manifest_dir().join("examples/webview_recovery_smoke.manifest");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }
}

/// Distill models.dev into `$OUT_DIR/model_catalog.json`, falling back to the
/// committed snapshot in `crates/wisp-model-catalog` when offline so builds and
/// tests never require network. A refreshed snapshot rebuilds that
/// build-dependency, which reruns this script.
fn bake_model_catalog() {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = out_dir.join("model_catalog.json");
    println!("cargo:rerun-if-env-changed=WISP_CATALOG_OFFLINE");
    if std::env::var_os("WISP_CATALOG_OFFLINE").is_none() {
        match wisp_model_catalog::fetch_distilled() {
            Ok(json) => {
                fs::write(&dest, json).expect("write distilled model catalog");
                return;
            }
            Err(err) => {
                println!(
                    "cargo:warning=models.dev fetch failed ({}); using bundled snapshot",
                    wisp_model_catalog::error_chain(&*err)
                );
            }
        }
    }
    fs::write(&dest, wisp_model_catalog::SNAPSHOT_JSON).expect("write model catalog snapshot");
}

fn purge_stale_seed_dirs() {
    let target = manifest_dir().join("..").join("target");
    if !target.is_dir() {
        return;
    }
    for profile in ["debug", "release"] {
        for rel in ["seed", "_up_/seed"] {
            let dir = target.join(profile).join(rel);
            remove_dir_if_present(&dir);
        }
    }
    println!("cargo:rerun-if-changed=../seed");
}

/// Read at run time: `env!` would bake in the checkout that first compiled this
/// script, which goes stale when worktrees share one target dir.
fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
}

fn remove_dir_if_present(dir: &Path) {
    if dir.is_dir() {
        let _ = fs::remove_dir_all(dir);
    }
}
