//! Refuses to build against a Rune without Vela's patches, and embeds the Vela
//! icon and version information in `vela.exe`.
//!
//! `scripts/rune-source.py` prepares the pinned Rune commit with
//! `docs/upstream/*.patch` applied and points Cargo at it from the generated
//! `.cargo/config.toml`, which also sets `VELA_RUNE_SOURCE`. Without that file
//! Cargo would quietly build the unpatched upstream commit.
//!
//! The Windows icon comes from `VELA_WINDOWS_ICON` or
//! `packaging/icons/vela.ico`. A development build without either still
//! compiles, with the default icon. Other targets don't need a resource.

use std::{env, fs, path::Path, process::exit};

const MANIFEST: &str = "Cargo.toml";
const PATCHES: &str = "../../docs/upstream";

fn main() {
    check_rune_source();
    println!("cargo:rerun-if-env-changed=VELA_WINDOWS_ICON");
    #[cfg(windows)]
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows::embed_resources();
    }
}

fn check_rune_source() {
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

#[cfg(windows)]
mod windows {
    use std::{env, path::PathBuf};

    pub fn embed_resources() {
        let requested = env::var_os("VELA_WINDOWS_ICON").map(PathBuf::from);
        let icon = requested.clone().unwrap_or_else(|| {
            PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"))
                .join("../../packaging/icons/vela.ico")
        });
        println!("cargo:rerun-if-changed={}", icon.display());

        let mut resource = winresource::WindowsResource::new();
        resource
            .set("ProductName", "Vela")
            .set("FileDescription", "Vela")
            .set("InternalName", "vela.exe")
            .set("OriginalFilename", "vela.exe")
            .set("LegalCopyright", "GPL-3.0-or-later");
        if icon.is_file() {
            resource.set_icon(&icon.to_string_lossy());
        } else if let Some(icon) = &requested {
            panic!("VELA_WINDOWS_ICON does not exist: {}", icon.display());
        }
        // A release build asks for its icon explicitly and must not ship
        // without it. Development builds continue without resources.
        if let Err(error) = resource.compile() {
            if requested.is_some() {
                panic!("Couldn't embed the Windows resources: {error}");
            }
            println!("cargo:warning=Couldn't embed the Windows resources: {error}");
        }
    }
}
