//! Where Termius keeps its IndexedDB, and how to read a stable copy of it.
//!
//! Termius may be running while the import happens, so files are copied to a
//! private temporary directory first. The copy is removed when the guard is
//! dropped, whether reading succeeded or not.

use std::path::{Path, PathBuf};

const IDB_DIR: &str = "Termius/IndexedDB";
const SQLITE_DIR: &str = "file__0";
const LEVELDB_DIR: &str = "file__0.indexeddb.leveldb";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StoreKind {
    Sqlite,
    LevelDb,
}

pub(super) struct Store {
    pub(super) kind: StoreKind,
    pub(super) dir: PathBuf,
}

/// Every Termius data directory this platform is known to use, in the order
/// they are tried.
fn candidates() -> Vec<PathBuf> {
    let mut found = Vec::new();

    #[cfg(target_os = "windows")]
    {
        // The classic installer and the per-user install. The Linux packages
        // run as "termius-app"; some Electron builds use that name on Windows.
        if let Some(roaming) = std::env::var_os("APPDATA") {
            found.push(PathBuf::from(&roaming).join(IDB_DIR));
            found.push(PathBuf::from(roaming).join("termius-app").join("IndexedDB"));
        }
        // The Microsoft Store build runs inside a package container.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let packages = PathBuf::from(local).join("Packages");
            if let Ok(entries) = std::fs::read_dir(packages) {
                for entry in entries.flatten() {
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("Crystalnix.Termius_")
                    {
                        found.push(
                            entry
                                .path()
                                .join("LocalCache")
                                .join("Roaming")
                                .join(IDB_DIR),
                        );
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            found.push(home.join("Library/Application Support").join(IDB_DIR));
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(config) = dirs::config_dir() {
            // The .deb/AppImage executable is "termius-app"; Electron may use
            // either that or the product name for its userData folder.
            found.push(config.join(IDB_DIR));
            found.push(config.join("termius-app").join("IndexedDB"));
        }
    }

    found
}

/// The IndexedDB stores that exist. SQLite is listed first: after an upgrade
/// Chromium may leave the old LevelDB directory behind, and the newer store
/// is the one Termius is writing to.
pub(super) fn stores() -> Result<Vec<Store>, String> {
    let candidates = candidates();
    let mut found = Vec::new();
    for root in &candidates {
        for (kind, name) in [
            (StoreKind::Sqlite, SQLITE_DIR),
            (StoreKind::LevelDb, LEVELDB_DIR),
        ] {
            let dir = root.join(name);
            if dir.is_dir() {
                found.push(Store { kind, dir });
            }
        }
    }
    if found.is_empty() {
        let looked = candidates
            .iter()
            .map(|p| format!("  {}", p.display()))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "Termius data was not found. Looked in:\n{looked}\n\
             Install Termius and sign in once, then try again."
        ));
    }
    Ok(found)
}

/// A private copy of one IndexedDB directory. Dropping it deletes the copy.
pub(super) struct TempCopy {
    path: PathBuf,
}

impl TempCopy {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Whether an import reads this file. LevelDB's lock, manifest and text logs
/// are not needed. Neither is SQLite's `-shm`, which is rebuilt from the `-wal`
/// and which Windows does not let others read while Termius has it locked.
fn is_data(kind: StoreKind, name: &str) -> bool {
    match kind {
        StoreKind::LevelDb => [".ldb", ".sst", ".log"].iter().any(|end| name.ends_with(end)),
        StoreKind::Sqlite => !name.ends_with("-shm"),
    }
}

/// Copy a store's data files into a fresh temporary directory. All of them or
/// none: with one missing, the import would show old rows, or fewer, as if
/// they were all there is.
pub(super) fn copy_to_temp(store: &Store) -> Result<TempCopy, String> {
    // A running Termius may delete a file between the listing and the copy.
    // The next listing has the file that replaced it.
    let mut attempts = 3;
    loop {
        attempts -= 1;
        match try_copy(store) {
            Err(e) if attempts > 0 => {
                tracing::debug!("Copying Termius's database again: {e}");
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            result => return result,
        }
    }
}

fn try_copy(store: &Store) -> Result<TempCopy, String> {
    let copy = TempCopy {
        path: std::env::temp_dir().join(format!("reach-termius-{}", uuid::Uuid::new_v4())),
    };
    let builder = std::fs::DirBuilder::new();
    // The copy holds encrypted secrets: for this user only, from the start.
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder
        .create(&copy.path)
        .map_err(|e| format!("Could not create a temporary folder for the import: {e}"))?;

    let unreadable = |path: &Path, e: std::io::Error| format!("Could not read {}: {e}", path.display());
    let mut copied = 0usize;
    for entry in std::fs::read_dir(&store.dir).map_err(|e| unreadable(&store.dir, e))? {
        let entry = entry.map_err(|e| unreadable(&store.dir, e))?;
        let path = entry.path();
        let is_file = entry.file_type().map_err(|e| unreadable(&path, e))?.is_file();
        if !is_file || !is_data(store.kind, &entry.file_name().to_string_lossy()) {
            continue;
        }
        std::fs::copy(&path, copy.path.join(entry.file_name())).map_err(|e| unreadable(&path, e))?;
        copied += 1;
    }
    if copied == 0 {
        return Err("Termius's database folder is empty.".to_string());
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_data_files_are_copied_and_the_copy_is_removed() {
        let dir = std::env::temp_dir().join(format!("reach-termius-src-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        for name in ["000003.log", "000005.ldb", "LOCK", "LOG", "MANIFEST-000001"] {
            std::fs::write(dir.join(name), name).unwrap();
        }
        let copy = copy_to_temp(&Store { kind: StoreKind::LevelDb, dir: dir.clone() }).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(copy.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["000003.log", "000005.ldb"]);

        let path = copy.path().to_path_buf();
        drop(copy);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_keeps_its_write_ahead_log_and_not_the_shared_memory() {
        assert!(is_data(StoreKind::Sqlite, "abc"));
        assert!(is_data(StoreKind::Sqlite, "abc-wal"));
        assert!(!is_data(StoreKind::Sqlite, "abc-shm"));
    }
}
