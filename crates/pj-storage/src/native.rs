use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn sibling(path: &Path) -> io::Result<NamedTempFile> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    NamedTempFile::new_in(parent)
}

pub(super) fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut stage = sibling(path)?;
    write(stage.as_file_mut())?;
    stage.flush()?;
    stage.as_file().sync_all()?;
    stage.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn publish_batch(
    paths: &[PathBuf],
    mut write: impl FnMut(usize, &mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut destinations = HashSet::new();
    let mut stages = Vec::with_capacity(paths.len());
    let mut backups = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("output must name a file"))?;
        if !destinations.insert(parent.canonicalize()?.join(name)) {
            return Err(io::Error::other("duplicate output destinations"));
        }
        if path
            .symlink_metadata()
            .is_ok_and(|metadata| !metadata.is_file())
        {
            return Err(io::Error::other(format!(
                "output is not a regular file: {}",
                path.display()
            )));
        }
        let mut stage = sibling(path)?;
        write(index, stage.as_file_mut())?;
        stage.flush()?;
        stage.as_file().sync_all()?;
        let backup = if path.exists() {
            let mut backup = sibling(path)?;
            io::copy(&mut File::open(path)?, backup.as_file_mut())?;
            backup.as_file().sync_all()?;
            Some(backup)
        } else {
            None
        };
        stages.push(stage);
        backups.push(backup);
    }
    for (index, stage) in stages.into_iter().enumerate() {
        if let Err(error) = stage.persist(&paths[index]) {
            let mut unrecovered = Vec::new();
            for previous in (0..index).rev() {
                let result = if let Some(backup) = backups[previous].take() {
                    // Keep a failed recovery backup and report its exact path.
                    match backup.persist(&paths[previous]) {
                        Ok(_) => Ok(()),
                        Err(restore) => {
                            let message = restore.error.to_string();
                            let recovery = restore.file.keep().map_or_else(
                                |keep| format!("could not retain backup: {keep}"),
                                |(_, p)| p.display().to_string(),
                            );
                            Err(io::Error::other(format!(
                                "{message}; recovery backup: {recovery}"
                            )))
                        }
                    }
                } else {
                    fs::remove_file(&paths[previous])
                };
                if let Err(restore) = result {
                    unrecovered.push(format!("{} ({restore})", paths[previous].display()));
                }
            }
            return Err(io::Error::other(format!(
                "failed to promote {}: {}; unrecovered partial results: {}",
                paths[index].display(),
                error.error,
                if unrecovered.is_empty() {
                    "none (previous outputs restored)".into()
                } else {
                    unrecovered.join(", ")
                }
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writer_failure_preserves_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.pjproj");
        fs::write(&path, b"original").unwrap();
        assert!(
            atomic_write(&path, |file| {
                file.write_all(b"partial")?;
                Err(io::Error::other("injected failure"))
            })
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn all_outputs_are_staged_before_any_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [dir.path().join("fronts.pdf"), dir.path().join("backs.pdf")];
        for path in &paths {
            fs::write(path, b"old").unwrap();
        }
        let result = publish_batch(&paths, |index, file| {
            if index == 1 {
                return Err(io::Error::other("injected second-output failure"));
            }
            file.write_all(b"new")
        });
        assert!(result.is_err());
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), b"old");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
