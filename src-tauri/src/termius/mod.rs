//! Import from Termius.
//!
//! Termius is an Electron app and keeps its data in Chromium's IndexedDB:
//! one database per entity type (`hosts`, `keys`, `ssh_identities`, `groups`,
//! …), each with a single object store. Every row is a V8 structured-clone
//! value. User-visible fields (address, label, password, private key, …) are
//! encrypted one by one with libsodium's `crypto_secretbox`
//! (XSalsa20-Poly1305); relations such as `ssh_config` or `group` stay in the
//! envelope as plain `{ "id": N }` objects.
//!
//! The 32-byte master key lives in the OS credential store under
//! (service `Termius`, account `localKey`) — `termius-app` on the Linux
//! packages, because keytar uses the executable's basename as the service.
//!
//! Old Chromium builds store IndexedDB in a LevelDB; newer ones use one SQLite
//! file per database. Both are read here. The file formats and the encryption
//! layout were established by the public reverse-engineering work in
//! `ZacharyZcR/termius-exporter`; the readers below are Reach's own and take
//! no code from it. Voltius's importer follows the same route.
//!
//! Only the desktop app can reach another application's data directory and
//! OS keychain, so the command is registered on desktop builds only.

mod extract;
mod keys;
mod leveldb;
mod paths;
mod snappy;
mod sqlite;
mod v8;

pub use extract::{SecretRef, TermiusRecord, TermiusSecret, TermiusSnapshot};

/// The largest a row may decompress to. Rows are a few KB; this only stops a
/// damaged or crafted one from filling the memory.
const MAX_ROW: usize = 64 * 1024 * 1024;

/// Read Termius's local database for the import dialog. Passwords, private
/// keys and passphrases stay here: a row only says which of them it has.
///
/// There is no first-party export: this is the only source. Desktop only —
/// another application's data directory and OS keychain are not reachable
/// from the phone builds.
#[tauri::command]
#[tracing::instrument]
pub async fn termius_scan() -> Result<TermiusSnapshot, String> {
    extract::scan().await
}

/// The secrets of the rows the user chose to import, and of no others.
#[tauri::command]
#[tracing::instrument(skip_all)]
pub async fn termius_secrets(rows: Vec<SecretRef>) -> Result<Vec<TermiusSecret>, String> {
    extract::secrets(rows).await
}

/// One row from an IndexedDB object store, after the backend's own framing
/// (the database id and record version) has been removed.
struct IdbRecord {
    db_name: String,
    value: Vec<u8>,
}

/// Little-endian base-128 integer, as used throughout LevelDB, V8's
/// serialization and Chromium's IndexedDB keys.
fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Chromium prefixes every IndexedDB value with a varint format version.
fn without_idb_version(value: &[u8]) -> Option<&[u8]> {
    let mut pos = 0;
    read_varint(value, &mut pos)?;
    value.get(pos..)
}
