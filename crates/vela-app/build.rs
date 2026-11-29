//! Embeds the Vela icon and version information in `vela.exe`.
//!
//! The icon comes from `VELA_WINDOWS_ICON` or `packaging/icons/vela.ico`.
//! A development build without either still compiles, with the default icon.
//! Other targets don't need a resource, so the script does nothing for them.

fn main() {
    println!("cargo:rerun-if-env-changed=VELA_WINDOWS_ICON");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    #[cfg(windows)]
    windows::embed_resources();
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
