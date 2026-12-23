use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use vela_core::{
    Entry, Error, local,
    text::visible,
    transfer::{Choice, Conflict, numbered_name},
};

use super::source::Source;

pub struct Outcome {
    pub parents: BTreeSet<PathBuf>,
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub errors: Vec<String>,
}

pub async fn run(
    source: Source,
    mut sources: Vec<PathBuf>,
    folder: PathBuf,
    mut ask: impl FnMut(Conflict, bool) -> bool,
) -> Outcome {
    sources.sort();
    let mut paths: Vec<PathBuf> = Vec::new();
    for path in sources {
        // Paths sort by components, so descendants are consecutive.
        if !paths.last().is_some_and(|parent| path.starts_with(parent)) {
            paths.push(path);
        }
    }
    let mut result = Outcome {
        parents: paths
            .iter()
            .filter_map(|path| path.parent().map(Path::to_owned))
            .chain(std::iter::once(folder.clone()))
            .collect(),
        moved: Vec::new(),
        errors: Vec::new(),
    };
    let mut policy = None;
    for path in &paths {
        let Some(name) = path.file_name() else {
            continue;
        };
        let dest = source.join(&folder, name);
        if dest == *path {
            continue;
        }
        let attempt = source.rename(path.clone(), dest.clone()).await;
        let attempt = match attempt {
            Ok(()) => Ok(Some(dest)),
            Err(error) if already_exists(&error) => {
                let conflict = async {
                    let entry = stat(&source, path.clone()).await?;
                    let existing = stat(&source, dest.clone()).await?;
                    let allow_overwrite = allow_overwrite(&source, &paths, &dest).await?;
                    let choice = match policy
                        .filter(|choice| *choice != Choice::Overwrite || allow_overwrite)
                    {
                        Some(choice) => choice,
                        None => {
                            let (conflict, answer) = Conflict::new(dest.clone(), entry, existing);
                            if !ask(conflict, allow_overwrite) {
                                return Err(Error::Cancelled);
                            }
                            let answer = answer.recv().await.map_err(|_| Error::Cancelled)?;
                            if answer.apply_to_all {
                                policy = Some(answer.choice);
                            }
                            answer.choice
                        }
                    };
                    match choice {
                        Choice::Cancel => Err(Error::Cancelled),
                        Choice::Skip => Ok(None),
                        Choice::Rename => {
                            for n in 2.. {
                                let numbered = source.join(&folder, numbered_name(name, n));
                                match source.rename(path.clone(), numbered.clone()).await {
                                    Ok(()) => return Ok(Some(numbered)),
                                    Err(error) if already_exists(&error) => {}
                                    Err(error) => return Err(error),
                                }
                            }
                            unreachable!()
                        }
                        Choice::Overwrite => {
                            if !allow_overwrite
                                || !self::allow_overwrite(&source, &paths, &dest).await?
                            {
                                return Err(io::Error::other(
                                    "The destination contains an item being moved",
                                )
                                .into());
                            }
                            // The source may have disappeared while the dialog was open.
                            stat(&source, path.clone()).await?;
                            remove_destination(&source, dest.clone()).await?;
                            source.rename(path.clone(), dest.clone()).await?;
                            Ok(Some(dest))
                        }
                    }
                };
                conflict.await
            }
            Err(error) => Err(error),
        };
        match attempt {
            Ok(Some(dest)) => result.moved.push((path.clone(), dest)),
            Ok(None) => {}
            Err(Error::Cancelled) => break,
            Err(error) => result
                .errors
                .push(visible(&format!("{} · {error}", source.path_text(path))).into_owned()),
        }
    }
    result
}

fn already_exists(error: &Error) -> bool {
    matches!(error, Error::Io(error) if error.kind() == io::ErrorKind::AlreadyExists)
}

async fn stat(source: &Source, path: PathBuf) -> Result<Entry, Error> {
    match source {
        Source::Local => Ok(local::stat(&path)?),
        Source::Remote(session) => session.stat(path).await,
    }
}

async fn allow_overwrite(
    source: &Source,
    paths: &[PathBuf],
    existing: &Path,
) -> Result<bool, Error> {
    if paths.iter().any(|path| path.starts_with(existing)) {
        return Ok(false);
    }
    // The tree can expand a symlink to a directory. Resolve parent components
    // so that a different spelling of the same source cannot bypass the guard.
    let existing = real_parent(source, existing).await?;
    for path in paths {
        if real_parent(source, path).await?.starts_with(&existing) {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn real_parent(source: &Source, path: &Path) -> Result<PathBuf, Error> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(path.to_owned());
    };
    let parent = parent.to_owned();
    let real = match source {
        Source::Local => parent.canonicalize()?,
        Source::Remote(session) => session.realpath(parent).await?,
    };
    Ok(source.join(&real, name))
}

async fn remove_destination(source: &Source, path: PathBuf) -> Result<(), Error> {
    source.delete(path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use vela_core::transfer::Answer;

    #[test]
    fn local_moves_to_folder_root_and_sibling() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        fs::create_dir_all(root.join("a/child")).unwrap();
        fs::create_dir(root.join("b")).unwrap();
        fs::write(root.join("file.txt"), "file").unwrap();
        fs::write(root.join("a/child/inside.txt"), "inside").unwrap();
        for (from, folder, to) in [
            ("file.txt", "a", "a/file.txt"),
            ("a/child", "", "child"),
            ("child", "b", "b/child"),
        ] {
            let from = root.join(from);
            let folder = root.join(folder);
            let to = root.join(to);
            let sources = if from.is_dir() {
                vec![from.join("inside.txt"), from.clone()]
            } else {
                vec![from.clone()]
            };
            let result = crate::worker::block_on(run(Source::Local, sources, folder, |_, _| {
                panic!("unexpected conflict");
            }));
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.moved, [(from.clone(), to.clone())]);
            assert!(!from.exists());
            assert!(to.exists());
        }
        assert_eq!(
            fs::read_to_string(root.join("b/child/inside.txt")).unwrap(),
            "inside"
        );
    }

    #[test]
    fn skips_numbers_and_cancels_local_conflicts() {
        for choice in [Choice::Skip, Choice::Rename, Choice::Cancel] {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path();
            fs::create_dir(root.join("dest")).unwrap();
            for name in ["0.txt", "a.txt", "b.txt"] {
                fs::write(root.join(name), "new").unwrap();
            }
            for name in ["a.txt", "b.txt"] {
                fs::write(root.join("dest").join(name), "existing").unwrap();
            }
            let mut prompts = 0;
            let result = crate::worker::block_on(run(
                Source::Local,
                ["0.txt", "a.txt", "b.txt"]
                    .map(|path| root.join(path))
                    .to_vec(),
                root.join("dest"),
                |conflict, allow_overwrite| {
                    assert!(allow_overwrite);
                    prompts += 1;
                    conflict.answer(Answer {
                        choice,
                        apply_to_all: true,
                    });
                    true
                },
            ));
            assert!(result.errors.is_empty());
            assert_eq!(prompts, 1);
            assert_eq!(
                fs::read_to_string(root.join("dest/a.txt")).unwrap(),
                "existing"
            );
            assert!(root.join("dest/0.txt").is_file());
            if choice == Choice::Rename {
                assert_eq!(
                    fs::read_to_string(root.join("dest/a (2).txt")).unwrap(),
                    "new"
                );
                assert_eq!(
                    fs::read_to_string(root.join("dest/b (2).txt")).unwrap(),
                    "new"
                );
            } else {
                assert!(root.join("a.txt").is_file());
                assert!(root.join("b.txt").is_file());
                assert_eq!(result.moved.len(), 1);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn overwrites_a_local_directory() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let data_home = root.join("data-home");
        let previous = std::env::var_os("XDG_DATA_HOME");
        unsafe { std::env::set_var("XDG_DATA_HOME", &data_home) };
        fs::create_dir_all(root.join("dest/a")).unwrap();
        fs::write(root.join("dest/a/old.txt"), "old").unwrap();
        fs::create_dir(root.join("a")).unwrap();
        fs::write(root.join("a/new.txt"), "new").unwrap();
        let result = crate::worker::block_on(run(
            Source::Local,
            vec![root.join("a")],
            root.join("dest"),
            |conflict, allow_overwrite| {
                assert!(allow_overwrite);
                conflict.answer(Answer {
                    choice: Choice::Overwrite,
                    apply_to_all: false,
                });
                true
            },
        ));
        match previous {
            Some(value) => unsafe { std::env::set_var("XDG_DATA_HOME", value) },
            None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
        }
        assert!(result.errors.is_empty());
        assert!(!root.join("dest/a/old.txt").exists());
        assert!(root.join("dest/a/new.txt").is_file());
        assert!(!root.join("a").exists());
        let trash = data_home.join("Trash");
        assert!(trash.join("files/a/old.txt").is_file());
        assert!(trash.join("info/a.trashinfo").is_file());
    }

    #[test]
    fn never_overwrites_a_source_ancestor() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        fs::create_dir_all(root.join("a/a")).unwrap();
        fs::write(root.join("a/a/keep.txt"), "keep").unwrap();
        let result = crate::worker::block_on(run(
            Source::Local,
            vec![root.join("a/a")],
            root.to_owned(),
            |conflict, allow_overwrite| {
                assert!(!allow_overwrite);
                conflict.answer(Answer {
                    choice: Choice::Overwrite,
                    apply_to_all: true,
                });
                true
            },
        ));
        assert_eq!(result.errors.len(), 1);
        assert!(result.moved.is_empty());
        assert!(root.join("a/a/keep.txt").is_file());
    }
}
