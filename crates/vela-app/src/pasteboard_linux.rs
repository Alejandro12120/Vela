//! Wayland file clipboard. The serving thread owns its Wayland connection.
use std::{
    ffi::OsStr,
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use wl_clipboard_rs::{copy, paste};

static GENERATION: AtomicIsize = AtomicIsize::new(0);
static OWNED: Mutex<Option<(isize, Vec<PathBuf>)>> = Mutex::new(None);

pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let available = std::env::var_os("WAYLAND_DISPLAY").is_some()
            && matches!(
                paste::get_mime_types(paste::ClipboardType::Regular, paste::Seat::Unspecified),
                Ok(_) | Err(paste::Error::ClipboardEmpty | paste::Error::NoMimeType)
            );
        if !available {
            crate::dev::log(
                "File clipboard unavailable: Wayland data-control required; using internal relay",
            );
        }
        available
    })
}

pub fn change_count() -> isize {
    GENERATION.load(Ordering::SeqCst)
}

fn file_uri(path: &Path) -> String {
    use std::fmt::Write;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").unwrap();
        }
    }
    uri
}

pub fn write(paths: &[(PathBuf, bool)]) -> io::Result<()> {
    if !available() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "File clipboard unavailable",
        ));
    }
    let paths: Vec<_> = paths.iter().map(|(path, _)| path.clone()).collect();
    if paths.is_empty() || paths.iter().any(|path| !path.is_absolute()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected absolute file paths",
        ));
    }
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("vela-clipboard".into())
        .spawn(move || {
            // Hold the lock through publication so a previous server cannot retire
            // this selection, and readers cannot observe partially published paths.
            let mut owned = OWNED.lock().unwrap();
            let generation = change_count().wrapping_add(1);
            let uris: Vec<_> = paths.iter().map(|path| file_uri(path)).collect();
            let plain = paths
                .iter()
                .map(|path| path.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\n");
            let sources = [
                ("text/uri-list", format!("{}\r\n", uris.join("\r\n"))),
                (
                    "x-special/gnome-copied-files",
                    format!("copy\n{}", uris.join("\n")),
                ),
                ("application/x-kde-cutselection", "0".into()),
                ("text/plain;charset=utf-8", plain.clone()),
                ("text/plain", plain),
                ("application/x-vela-clipboard", generation.to_string()),
            ]
            .into_iter()
            .map(|(mime, data)| copy::MimeSource {
                source: copy::Source::Bytes(data.into_bytes().into_boxed_slice()),
                mime_type: copy::MimeType::Specific(mime.into()),
            })
            .collect();
            let mut options = copy::Options::new();
            options
                .clipboard(copy::ClipboardType::Regular)
                .foreground(true)
                .omit_additional_text_mime_types(true);
            match options.prepare_copy_multi(sources) {
                Ok(prepared) => {
                    GENERATION.store(generation, Ordering::SeqCst);
                    *owned = Some((generation, paths));
                    drop(owned);
                    let _ = tx.send(Ok(()));
                    let result = prepared.serve();
                    let _owned = OWNED.lock().unwrap();
                    if GENERATION
                        .compare_exchange(
                            generation,
                            generation.wrapping_add(1),
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .is_ok()
                    {
                        crate::dev::log(format_args!(
                            "File clipboard: ownership lost; generation {generation} changed"
                        ));
                    }
                    if let Err(error) = result {
                        crate::dev::log(format_args!("File clipboard: {error}"));
                    }
                }
                Err(error) => {
                    let _ = tx.send(Err(io::Error::other(error.to_string())));
                }
            }
        })?;
    rx.recv().map_err(io::Error::other)?
}

pub fn paths() -> Vec<PathBuf> {
    if !available() {
        return Vec::new();
    }
    if let Some((generation, paths)) = &*OWNED.lock().unwrap()
        && *generation == change_count()
    {
        return paths.clone();
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("vela-clipboard-read".into())
        .spawn(move || {
            let paths = paste::get_contents(
                paste::ClipboardType::Regular,
                paste::Seat::Unspecified,
                paste::MimeType::Specific("text/uri-list"),
            )
            .ok()
            .and_then(|(mut reader, _)| {
                let mut bytes = Vec::new();
                reader.read_to_end(&mut bytes).ok()?;
                Some(parse_uri_list(&bytes))
            })
            .unwrap_or_default();
            let _ = tx.send(paths);
        });
    if spawned.is_err() {
        return Vec::new();
    }
    rx.recv_timeout(Duration::from_millis(500))
        .unwrap_or_default()
}

fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    bytes
        .split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let uri = line.strip_prefix(b"file://")?;
            let path = if uri.starts_with(b"/") {
                uri
            } else {
                uri.strip_prefix(b"localhost/")?;
                &uri[b"localhost".len()..]
            };
            let mut decoded = Vec::new();
            let mut i = 0;
            while i < path.len() {
                if path[i] == b'%' {
                    let hex = path.get(i + 1..i + 3)?;
                    let digit = |b: u8| (b as char).to_digit(16).map(|n| n as u8);
                    decoded.push(digit(hex[0])? * 16 + digit(hex[1])?);
                    i += 3;
                } else {
                    // Literal query/fragment syntax isn't a local filename URI.
                    if matches!(path[i], b'?' | b'#' | 0) {
                        return None;
                    }
                    decoded.push(path[i]);
                    i += 1;
                }
            }
            if decoded.contains(&0) {
                return None;
            }
            Some(PathBuf::from(OsStr::from_bytes(&decoded)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_file_uri_bytes() {
        assert_eq!(
            file_uri(Path::new("/tmp/un archivo # ñ.txt")),
            "file:///tmp/un%20archivo%20%23%20%C3%B1.txt"
        );
        let path = Path::new(OsStr::from_bytes(b"/tmp/%\xff"));
        assert_eq!(parse_uri_list(file_uri(path).as_bytes()), vec![path]);
    }

    #[test]
    fn parses_local_uris_and_ignores_other_content() {
        assert_eq!(parse_uri_list(b"# comment\r\n\r\nfile:///tmp/un%20archivo%20%23%20%C3%B1.txt\r\nfile://localhost/a%2Fb\nfile:///raw-\xc3\xb1\nsftp://host/x\nfile://remote/x\nfile:///bad%GG\nfile:///bad%00\n"), vec![PathBuf::from("/tmp/un archivo # ñ.txt"), PathBuf::from("/a/b"), PathBuf::from("/raw-ñ")]);
    }

    #[test]
    #[ignore = "requires a Wayland session; replaces the clipboard"]
    fn wayland_write_paths_and_replacement() {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            assert!(!available());
            assert!(self::paths().is_empty());
            assert!(write(&[(PathBuf::from("/tmp/unsupported"), false)]).is_err());
            return;
        }
        assert!(available());
        let paths = vec![(PathBuf::from("/tmp/un archivo # ñ.txt"), false)];
        write(&paths).unwrap();
        assert_eq!(self::paths(), vec![paths[0].0.clone()]);
        let before = change_count();
        write(&[(PathBuf::from("/tmp/second"), true)]).unwrap();
        assert_ne!(before, change_count());
        // A clipboard manager may already have persisted our selection and
        // cancelled its source. Compare against the generation we published.
        let before = OWNED.lock().unwrap().as_ref().unwrap().0;
        let mut child = std::process::Command::new("wl-copy")
            .args(["--type", "text/uri-list"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"file:///tmp/external%20%C3%B1\r\n")
            .unwrap();
        assert!(child.wait().unwrap().success());
        for _ in 0..100 {
            if change_count() != before {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(before, change_count());
        assert_eq!(self::paths(), vec![PathBuf::from("/tmp/external ñ")]);
    }
}
