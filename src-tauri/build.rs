use std::fs;
use std::path::Path;

fn main() {
    // Ensure the data/ directory exists
    let data_dir = Path::new("data");
    if !data_dir.exists() {
        fs::create_dir_all(data_dir).expect("Failed to create data directory");
    }

    // Determine the runner binary name for the current platform
    let runner_exe_name = if cfg!(target_os = "windows") {
        "stagecraft.exe"
    } else {
        "stagecraft"
    };

    let data_runner_path = data_dir.join(runner_exe_name);

    // If the runner binary hasn't been copied to data/ yet, create an empty
    // placeholder so that include_bytes! in game_simulator.rs always compiles.
    // This allows `cargo check`, rust-analyzer, and fresh-clone builds to
    // succeed. The empty bytes are handled gracefully at runtime.
    if !data_runner_path.exists() {
        println!(
            "cargo:warning=Runner executable not found at data/{}. \
             Run `pnpm run build:runner` to build and copy it to src-tauri/data/.",
            runner_exe_name
        );
        fs::write(&data_runner_path, b"").expect("Failed to create runner placeholder");
    }

    // Ensure runner-version.txt exists (placeholder if not built yet)
    let version_info_path = data_dir.join("runner-version.txt");
    if !version_info_path.exists() {
        fs::write(&version_info_path, "not-built\n\n")
            .expect("Failed to create runner-version.txt placeholder");
    }

    // Tauri validates bundle.externalBin paths during the build script, so a
    // fresh checkout needs a placeholder before scripts/build-cdp-launcher.js
    // replaces it with the real launcher.
    let target_triple = std::env::var("TARGET").unwrap_or_else(|_| {
        if cfg!(target_os = "windows") {
            "x86_64-pc-windows-msvc".to_string()
        } else if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            "aarch64-apple-darwin".to_string()
        } else if cfg!(target_os = "macos") {
            "x86_64-apple-darwin".to_string()
        } else if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
            "x86_64-unknown-linux-gnu".to_string()
        } else if cfg!(target_os = "linux") && cfg!(target_arch = "aarch64") {
            "aarch64-unknown-linux-gnu".to_string()
        } else {
            "unknown".to_string()
        }
    });
    let launcher_ext = if target_triple.contains("-windows-") {
        ".exe"
    } else {
        ""
    };
    let binaries_dir = Path::new("binaries");
    if !binaries_dir.exists() {
        fs::create_dir_all(binaries_dir).expect("Failed to create binaries directory");
    }
    let launcher_path = binaries_dir.join(format!("waybridge-{}{}", target_triple, launcher_ext));
    if !launcher_path.exists() {
        fs::write(&launcher_path, b"").expect("Failed to create CDP launcher placeholder");
    }

    // Tell Cargo to re-run build script if the data copy changes
    println!("cargo:rerun-if-changed=data/{}", runner_exe_name);
    println!("cargo:rerun-if-changed=data/runner-version.txt");
    println!("cargo:rerun-if-changed={}", launcher_path.display());
    // Re-run when the canonical version file changes (sync-version patches
    // Cargo.toml from this file before each build)
    println!("cargo:rerun-if-changed=../public/version.txt");
    println!("cargo:rerun-if-env-changed=DQH_UPDATE_PUBLIC_KEY");

    tauri_build::build()
}
