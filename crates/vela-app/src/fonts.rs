//! The fonts Vela draws with.
//!
//! Rune falls back to its symbol families before its bundled Inter, and the
//! last of them is the colour emoji font, which has glyphs for the digits, the
//! space, `#` and `*`. So every family list has to end in a text font that is
//! always there. On Linux nothing is, so IBM Plex is embedded: Sans for the
//! interface, Mono for the terminal when no other monospace font will do.
//!
//! The rest of this module maps installed fonts on Linux. Rune maps a font
//! file only under `/usr/share/fonts` and `/usr/local/share/fonts`. It copies
//! any other onto the heap, with every face of a named family: 40 MiB for a
//! Nerd Font in `~/.local/share/fonts`. The faces Vela draws are mapped and
//! registered with Rune's zero-copy `add_static_font` before Rune looks the
//! family up, so their pages stay in the page cache. Rune still loads whatever
//! is not registered here.
//!
//! A mapped file must not be truncated in place while Vela runs. Font packages
//! replace files instead.

/// The interface's families, as a CSS list.
///
/// On macOS Rune loads the system font for `system-ui`, ahead of the emoji
/// font, only while the list names no other family, so Inter stays out of it.
pub const UI: &str = if cfg!(target_os = "macos") {
    "system-ui"
} else if cfg!(windows) {
    "Segoe UI, Inter"
} else {
    "IBM Plex Sans"
};

/// What monospaced text falls back to: fonts of the system or the build, as a
/// CSS list.
pub const MONO_FALLBACK: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas, Inter"
} else {
    "IBM Plex Mono"
};

/// The CSS list that draws `family`, a monospace family that may be missing.
pub fn mono_list(family: &str) -> String {
    let name = family.replace('\\', r"\\").replace('"', r#"\""#);
    format!("\"{name}\", {MONO_FALLBACK}")
}

/// Registers the embedded families. Call it before the first frame; repeated
/// calls do nothing.
pub fn register_embedded() {
    #[cfg(all(unix, not(target_os = "macos")))]
    embedded::register();
}

/// Registers the default monospace family. Call it before the window opens,
/// so the first frame already finds it.
pub fn register_monospace() {
    register(crate::theme::monospace(), &[400], false);
}

/// Registers a terminal family in regular and bold, upright and italic.
pub fn register_terminal(family: &str) {
    register(family, &[400, 700], true);
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn register(_: &str, _: &[u16], _: bool) {}

#[cfg(all(unix, not(target_os = "macos")))]
use mapped::register;

/// IBM Plex from IBM's releases; see `assets/fonts/README.md`.
#[cfg(all(unix, not(target_os = "macos")))]
mod embedded {
    use super::{MONO_FALLBACK, UI};

    macro_rules! faces {
        ($($name:literal),+ $(,)?) => {
            [$(include_bytes!(concat!("../assets/fonts/", $name, ".otf")).as_slice()),+]
        };
    }

    static FACES: [&[u8]; 7] = faces![
        "IBMPlexSans-Regular",
        "IBMPlexSans-Medium",
        "IBMPlexSans-SemiBold",
        "IBMPlexMono-Regular",
        "IBMPlexMono-Bold",
        "IBMPlexMono-Italic",
        "IBMPlexMono-BoldItalic",
    ];

    pub(super) fn register() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            for bytes in FACES {
                rune::text::add_static_font(bytes);
                super::mapped::release(bytes);
            }
        });
    }

    /// An installed copy of an embedded family is never mixed in.
    pub(super) fn has(family: &str) -> bool {
        [UI, MONO_FALLBACK]
            .iter()
            .any(|embedded| crate::theme::family_key_eq(embedded, family))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod mapped {
    use std::{
        collections::HashSet,
        fs::File,
        os::fd::AsRawFd,
        path::{Path, PathBuf},
        process::Command,
        sync::Mutex,
    };

    /// Rune ignores larger files.
    const MAX_BYTES: u64 = 64 * 1024 * 1024;

    /// One face as fontconfig lists it.
    #[derive(Clone, Debug, PartialEq)]
    pub(super) struct Face {
        pub path: PathBuf,
        /// The CSS weight, or `None` for a variable or unusual weight.
        pub weight: Option<u16>,
        pub italic: bool,
        pub normal_width: bool,
        pub version: u64,
    }

    pub(super) fn register(family: &str, weights: &[u16], italics: bool) {
        if super::embedded::has(family) {
            return;
        }
        type Asked = HashSet<(String, Vec<u16>, bool)>;
        static ASKED: Mutex<Option<Asked>> = Mutex::new(None);
        static FILES: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

        let new = ASKED
            .lock()
            .unwrap()
            .get_or_insert_with(HashSet::new)
            .insert((family.to_owned(), weights.to_vec(), italics));
        if !new {
            return;
        }
        let faces = installed(family);
        let Some(files) = choose(&faces, weights, italics) else {
            return;
        };
        let mut registered = FILES.lock().unwrap();
        let registered = registered.get_or_insert_with(HashSet::new);
        let files: Vec<_> = files
            .into_iter()
            .filter(|file| !registered.contains(file))
            .collect();
        // All or nothing: Rune skips a family that already has a face.
        let Some(maps) = files
            .iter()
            .map(|file| map(file))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        for bytes in maps {
            rune::text::add_static_font(bytes);
            release(bytes);
        }
        registered.extend(files);
    }

    /// The family's faces in files Rune would copy. Empty when Rune maps them
    /// itself.
    fn installed(family: &str) -> Vec<Face> {
        let mut pattern = String::new();
        for c in family.chars() {
            if matches!(c, '\\' | '-' | ':' | ',') {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        Command::new("fc-list")
            .args([
                "-f",
                "%{file}\t%{weight}\t%{slant}\t%{width}\t%{fontversion}\n",
                pattern.as_str(),
            ])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| parse(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or_default()
            .into_iter()
            .filter(|face| !mapped_by_rune(&face.path))
            .collect()
    }

    fn mapped_by_rune(path: &Path) -> bool {
        path.canonicalize().is_ok_and(|path| {
            path.starts_with("/usr/share/fonts") || path.starts_with("/usr/local/share/fonts")
        })
    }

    pub(super) fn parse(list: &str) -> Vec<Face> {
        let mut faces: Vec<_> = list
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let path = PathBuf::from(fields.next()?);
                // Web fonts have to be decoded, so mapping them saves nothing.
                let extension = path.extension()?.to_str()?.to_ascii_lowercase();
                if !matches!(extension.as_str(), "ttf" | "otf" | "ttc" | "otc") {
                    return None;
                }
                Some(Face {
                    path,
                    weight: css_weight(fields.next()?),
                    italic: fields.next()? != "0",
                    normal_width: fields.next()? == "100",
                    version: fields.next()?.parse().unwrap_or(0),
                })
            })
            .collect();
        // The newest of several installed copies wins, as in fontconfig: an old
        // Nerd Font lacks icons. The path settles ties, because fontconfig's
        // order changes with its cache.
        faces.sort_by(|a, b| b.version.cmp(&a.version).then_with(|| a.path.cmp(&b.path)));
        faces
    }

    /// fontconfig's named weights that Vela asks for.
    fn css_weight(weight: &str) -> Option<u16> {
        Some(match weight {
            "80" => 400,
            "100" => 500,
            "180" => 600,
            "200" => 700,
            _ => return None,
        })
    }

    /// The files holding exactly the asked faces. `None` leaves the family to
    /// Rune when one is missing, because the nearest face has to be found
    /// among all of them. A family without italics gets synthetic ones.
    pub(super) fn choose(faces: &[Face], weights: &[u16], italics: bool) -> Option<Vec<PathBuf>> {
        let mut files = Vec::new();
        let slanted = italics && faces.iter().any(|face| face.italic);
        for italic in [false, true] {
            if italic && !slanted {
                break;
            }
            for weight in weights {
                let face = faces.iter().find(|face| {
                    face.weight == Some(*weight) && face.italic == italic && face.normal_width
                })?;
                if !files.contains(&face.path) {
                    files.push(face.path.clone());
                }
            }
        }
        Some(files)
    }

    /// Maps a font file for the rest of the run: Rune keeps registered faces.
    fn map(path: &Path) -> Option<&'static [u8]> {
        let file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_BYTES {
            return None;
        }
        let len = metadata.len() as usize;
        // SAFETY: a new read-only private mapping of an open regular file.
        // It is never unmapped, so the slice stays valid for 'static.
        unsafe {
            let address = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            );
            (address != libc::MAP_FAILED)
                .then(|| std::slice::from_raw_parts(address.cast::<u8>(), len))
        }
    }

    /// Registering hashes the whole font. Drops its pages from this process;
    /// the few that glyphs need come back from the page cache. An embedded
    /// font shares its first and last page with other data, so only whole
    /// pages go.
    pub(super) fn release(bytes: &'static [u8]) {
        // SAFETY: sysconf only reads a constant of the system.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as usize;
        let start = bytes.as_ptr().align_offset(page);
        let Some(len) = bytes.len().checked_sub(start).map(|len| len / page * page) else {
            return;
        };
        // SAFETY: these whole pages are inside `bytes`, a read-only private
        // mapping of a font file or of this executable. Nothing writes to
        // them, so the kernel reads the same bytes again on the next access.
        unsafe {
            libc::madvise(
                bytes[start..].as_ptr().cast_mut().cast(),
                len,
                libc::MADV_DONTNEED,
            );
        }
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use std::path::PathBuf;

    use super::mapped::{choose, parse};

    const FAMILY: &str = "\
/f/Mono-Italic.ttf\t80\t100\t100\t65536
/f/Mono-Regular.woff2\t80\t0\t100\t65536
/f/Mono-Regular.ttf\t80\t0\t100\t65536
/f/Mono-Condensed.ttf\t80\t0\t75\t65536
/f/Mono-Light.ttf\t50\t0\t100\t65536
/f/Mono-Bold.ttf\t200\t0\t100\t65536
/f/Mono-BoldItalic.ttf\t200\t110\t100\t65536
";

    fn files(names: &[&str]) -> Option<Vec<PathBuf>> {
        Some(
            names
                .iter()
                .map(|name| PathBuf::from("/f").join(name))
                .collect(),
        )
    }

    #[test]
    fn only_the_asked_faces_are_mapped() {
        let faces = parse(FAMILY);
        assert_eq!(choose(&faces, &[400], false), files(&["Mono-Regular.ttf"]));
        assert_eq!(
            choose(&faces, &[400, 700], true),
            files(&[
                "Mono-Regular.ttf",
                "Mono-Bold.ttf",
                "Mono-Italic.ttf",
                "Mono-BoldItalic.ttf",
            ])
        );
    }

    #[test]
    fn the_newest_copy_of_a_face_wins() {
        let faces = parse(
            "/a/Mono-Regular.ttf\t80\t0\t100\t131072\n/b/Mono-Regular.ttf\t80\t0\t100\t196608\n",
        );
        assert_eq!(
            choose(&faces, &[400], false),
            Some(vec![PathBuf::from("/b/Mono-Regular.ttf")])
        );
    }

    #[test]
    fn a_family_missing_an_asked_face_is_left_to_rune() {
        let faces = parse(FAMILY);
        assert_eq!(choose(&faces, &[400, 500], false), None);
        // A variable font lists a weight range.
        let variable = parse("/f/Mono[wght].ttf\t[0 210]\t0\t100\t65536\n");
        assert_eq!(choose(&variable, &[400], false), None);
        assert_eq!(choose(&[], &[400], false), None);
    }

    #[test]
    fn a_family_without_italics_keeps_its_upright_faces() {
        let upright = parse("/f/M-R.ttf\t80\t0\t100\t65536\n/f/M-B.ttf\t200\t0\t100\t65536\n");
        assert_eq!(
            choose(&upright, &[400, 700], true),
            files(&["M-R.ttf", "M-B.ttf"])
        );
    }
}
