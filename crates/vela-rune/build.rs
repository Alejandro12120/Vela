//! Refuses to build against a Rune without Vela's patches.
//!
//! `scripts/rune-source.py` prepares the pinned Rune commit with
//! `docs/upstream/*.patch` applied and points Cargo at it from the generated
//! `.cargo/config.toml`, which also sets `VELA_RUNE_SOURCE`. Without that file
//! Cargo would quietly build the unpatched upstream commit.

use std::{env, fs, path::Path, process::exit};

const MANIFEST: &str = "Cargo.toml";
const PATCHES: &str = "../../docs/upstream";

fn main() {
    println!("cargo:rerun-if-env-changed=VELA_RUNE_SOURCE");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={MANIFEST}");
    println!("cargo:rerun-if-changed={PATCHES}");

    let rev = pinned_rev();
    let expected = format!("{rev}-{:016x}", patches_hash(Path::new(PATCHES)));
    let problem = match env::var("VELA_RUNE_SOURCE") {
        Ok(found) if found == expected => return,
        Ok(found) if found == format!("{rev}-unpatched") => {
            println!("cargo:warning=building against upstream Rune without Vela's patches");
            return;
        }
        Ok(found) => {
            format!("The patched Rune source is stale: prepared {found}, expected {expected}.")
        }
        Err(_) => "The patched Rune source has not been prepared.".into(),
    };
    eprintln!(
        "\n{problem}\nRun this from the repository root, then build again:\n\n    \
         python3 scripts/rune-source.py\n"
    );
    exit(1);
}

/// The one Rune `rev` of this crate's manifest.
fn pinned_rev() -> String {
    let manifest = fs::read_to_string(MANIFEST).expect("the manifest is readable");
    manifest
        .split("rune\", rev = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the manifest pins Rune by rev")
        .to_owned()
}

/// FNV-1a over every patch's name and contents, as `source_id` in the script.
fn patches_hash(directory: &Path) -> u64 {
    let mut patches: Vec<_> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "patch")
        })
        .collect();
    patches.sort();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for path in patches {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let contents = fs::read(&path).expect("the patch is readable");
        let bytes = name
            .bytes()
            .chain([0])
            .chain(contents.into_iter().filter(|byte| *byte != b'\r'));
        for byte in bytes {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}
