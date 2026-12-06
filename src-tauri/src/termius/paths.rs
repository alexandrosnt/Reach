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

/// Copy every file of `src` into a fresh temporary directory. LevelDB's LOCK
/// file is skipped: it exists to keep two writers apart, and copying it would
/// recreate the lock in a directory only this import reads.
pub(super) fn copy_to_temp(src: &Path) -> Result<TempCopy, String> {
    let path = std::env::temp_dir().join(format!("reach-termius-{}", uuid::Uuid::new_v4()));
    if path.exists() {
        let _ = std::fs::remove_dir_all(&path);
    }
    std::fs::create_dir_all(&path)
        .map_err(|e| format!("Could not create a temporary folder for the import: {e}"))?;
    // The database holds other people's encrypted secrets; keep the copy to
    // this user only (umask would normally be enough, this does not rely on it).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
    }

    let entries = std::fs::read_dir(src).map_err(|e| {
        format!(
            "Could not read Termius's database folder {}: {e}",
            src.display()
        )
    })?;
    let mut copied = 0usize;
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy() == "LOCK" {
            continue;
        }
        let target = path.join(entry.file_name());
        if std::fs::copy(entry.path(), target).is_ok() {
            copied += 1;
        }
    }
    if copied == 0 {
        let _ = std::fs::remove_dir_all(&path);
        return Err("Termius's database folder is empty.".to_string());
    }
    Ok(TempCopy { path })
}
