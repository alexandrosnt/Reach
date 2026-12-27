//! Turning decrypted IndexedDB rows into the snapshot the import dialog reads.
//!
//! No Termius-specific entity is built here: the frontend classifies rows by
//! `dbName` and joins them by id. Keeping this layer generic means a Termius
//! update that adds fields does not need a Rust change, and the relation graph
//! can be assembled where it is easiest to test — in TypeScript.

use super::keys;
use super::paths::{self, StoreKind};
use super::v8;
use super::IdbRecord;
use crypto_secretbox::aead::{Aead, KeyInit};
use crypto_secretbox::XSalsa20Poly1305;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use zeroize::{Zeroize, Zeroizing};

/// Termius's encrypted fields start with a version byte, then a 24-byte nonce,
/// then ciphertext with a 16-byte Poly1305 tag.
const BLOB_VERSION: u8 = 0x04;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 2 + NONCE_LEN;

/// The stores the import joins. Termius keeps others (account, history, known
/// hosts, …), and those are not even decrypted.
const STORES: [&str; 12] = [
    "hosts",
    "ssh_configs",
    "settings",
    "groups",
    "ssh_identities",
    "keys",
    "ssh_config_identities",
    "host_chains",
    "pf_rules",
    "snippets",
    "tags",
    "tag_hosts",
];

/// Fields that never leave with a scan, only through `secrets`.
const SECRETS: [&str; 3] = ["password", "private_key", "passphrase"];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TermiusRecord {
    /// IndexedDB database name: `hosts`, `keys`, `ssh_identities`, `groups`, …
    pub db_name: String,
    /// Primary key, from the envelope's top-level `id`.
    pub termius_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Relations carried as `{ "id": N }`, keyed by the field name
    /// (`ssh_config`, `group`, `ssh_key`, …).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub foreign_keys: BTreeMap<String, i64>,
    /// Relations carried as arrays of ids (`host_chains.hosts_chain`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub foreign_key_arrays: BTreeMap<String, Vec<i64>>,
    /// Plaintext envelope fields merged with the decrypted blobs. A secret is
    /// `true` here, meaning there is one.
    pub decrypted: Value,
}

#[derive(Serialize)]
pub struct TermiusSnapshot {
    pub version: u8,
    pub source: String,
    pub records: Vec<TermiusRecord>,
    /// Rows and fields that could not be decoded or decrypted.
    pub unreadable: usize,
}

/// A row whose secrets are wanted.
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SecretRef {
    pub db_name: String,
    pub termius_id: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TermiusSecret {
    pub db_name: String,
    pub termius_id: i64,
    pub password: Option<String>,
    pub private_key: Option<String>,
    pub passphrase: Option<String>,
}

/// Read Termius's database without its secrets.
pub(super) async fn scan() -> Result<TermiusSnapshot, String> {
    let mut snapshot = read().await?;
    for record in &mut snapshot.records {
        hide_secrets(&mut record.decrypted);
    }
    Ok(snapshot)
}

/// Read the database again for the secrets of `wanted`. Nothing decrypted is
/// kept between the two reads.
pub(super) async fn secrets(wanted: Vec<SecretRef>) -> Result<Vec<TermiusSecret>, String> {
    let snapshot = read().await?;
    let mut found = Vec::new();
    for mut record in snapshot.records {
        let row = SecretRef {
            db_name: record.db_name,
            termius_id: record.termius_id,
        };
        if wanted.contains(&row) {
            found.push(TermiusSecret {
                db_name: row.db_name,
                termius_id: row.termius_id,
                password: take_text(&mut record.decrypted, "password"),
                private_key: take_text(&mut record.decrypted, "private_key"),
                passphrase: take_text(&mut record.decrypted, "passphrase"),
            });
        }
        hide_secrets(&mut record.decrypted);
    }
    Ok(found)
}

fn take_text(body: &mut Value, field: &str) -> Option<String> {
    match body.get_mut(field).map(Value::take) {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

/// Put `true` where a secret was, and wipe the secret from memory.
fn hide_secrets(body: &mut Value) {
    for field in SECRETS {
        let secret = take_text(body, field);
        if let Some(object) = body.as_object_mut() {
            object.remove(field);
            if let Some(mut secret) = secret {
                secret.zeroize();
                object.insert(field.to_string(), Value::Bool(true));
            }
        }
    }
}

/// Every live row the import uses, decrypted.
///
/// Async only because the SQLite reader is; the file copy, the LevelDB reader
/// and the keychain lookup run on blocking threads so a large database does
/// not stall Tauri's runtime.
async fn read() -> Result<TermiusSnapshot, String> {
    let stores = paths::stores()?;
    let key = tokio::task::spawn_blocking(keys::master_key)
        .await
        .map_err(|e| format!("Termius key lookup failed: {e}"))??;

    let mut empty = Vec::new();
    for store in stores {
        let kind = store.kind;
        let source = store.dir.display().to_string();
        // A store that fails ends the import. The next one may be what an
        // upgrade left behind, and its old rows would pass for current ones.
        let failed = |e: String| {
            format!(
                "Termius's data could not be read.\n{source}: {e}\n\
                 If Termius is running, close it and try again. If it still fails, \
                 Termius's database format may have changed."
            )
        };
        let copy = tokio::task::spawn_blocking(move || paths::copy_to_temp(&store))
            .await
            .map_err(|e| format!("Termius database copy failed: {e}"))?
            .map_err(failed)?;
        let raws = match kind {
            StoreKind::Sqlite => super::sqlite::read_records(copy.path()).await,
            StoreKind::LevelDb => {
                let path = copy.path().to_path_buf();
                tokio::task::spawn_blocking(move || super::leveldb::read_records(&path))
                    .await
                    .map_err(|e| format!("Termius database read failed: {e}"))?
            }
        }
        .map_err(failed)?;

        let key = key.clone();
        let (records, unreadable) = tokio::task::spawn_blocking(move || decode_records(raws, &key))
            .await
            .map_err(|e| format!("Termius decryption failed: {e}"))?
            .map_err(failed)?;
        if records.is_empty() {
            empty.push(source);
            continue;
        }
        tracing::info!(
            "Termius import: read {} records, {unreadable} unreadable",
            records.len()
        );
        return Ok(TermiusSnapshot {
            version: 1,
            source,
            records,
            unreadable,
        });
    }

    Err(format!(
        "Termius's database holds no records. Looked in:\n{}\n\
         Sign in to Termius once, then try again.",
        empty.join("\n")
    ))
}

struct Extracted {
    termius_id: i64,
    updated_at: Option<String>,
    status: Option<String>,
    foreign_keys: BTreeMap<String, i64>,
    foreign_key_arrays: BTreeMap<String, Vec<i64>>,
    body: Map<String, Value>,
    /// Encrypted fields that opened, and that did not.
    opened: usize,
    unopened: usize,
}

/// The live rows, and how many rows and fields could not be read.
fn decode_records(
    raws: Vec<IdbRecord>,
    key: &Zeroizing<[u8; 32]>,
) -> Result<(Vec<TermiusRecord>, usize), String> {
    let cipher = XSalsa20Poly1305::new(&(**key).into());
    let mut records = Vec::new();
    let (mut bad_rows, mut opened, mut unopened) = (0usize, 0usize, 0usize);

    for raw in raws {
        if !STORES.contains(&raw.db_name.as_str()) {
            continue;
        }
        let Some(record) =
            v8::decode_envelope(&raw.value).and_then(|envelope| extract_record(envelope, &cipher))
        else {
            bad_rows += 1;
            continue;
        };
        if is_inactive(record.status.as_deref()) {
            continue;
        }
        opened += record.opened;
        unopened += record.unopened;
        records.push(TermiusRecord {
            db_name: raw.db_name,
            termius_id: record.termius_id,
            updated_at: record.updated_at,
            status: record.status,
            foreign_keys: record.foreign_keys,
            foreign_key_arrays: record.foreign_key_arrays,
            decrypted: Value::Object(record.body),
        });
    }

    if records.is_empty() && bad_rows > 0 {
        return Err(format!("none of its {bad_rows} rows could be decoded"));
    }
    // Every field failing is not damage but the wrong key, and must not read
    // as a Termius with no hosts in it.
    if unopened > 0 && opened == 0 {
        return Err("the key in the OS credential store does not open it. \
             Sign in to Termius again, then try again."
            .to_string());
    }
    records.sort_by(|a, b| {
        (a.db_name.as_str(), a.termius_id).cmp(&(b.db_name.as_str(), b.termius_id))
    });
    Ok((records, bad_rows + unopened))
}

fn extract_record(envelope: Value, cipher: &XSalsa20Poly1305) -> Option<Extracted> {
    let object = envelope.as_object()?.clone();
    let termius_id = object.get("id").and_then(Value::as_i64)?;
    let updated_at = object
        .get("updated_at")
        .and_then(Value::as_str)
        .map(str::to_string);
    let status = object
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut foreign_keys = BTreeMap::new();
    let mut foreign_key_arrays = BTreeMap::new();
    let mut body = Map::new();
    let (mut opened, mut unopened) = (0usize, 0usize);

    for (field, value) in object {
        if matches!(field.as_str(), "id" | "local_id" | "updated_at" | "status") {
            continue;
        }

        if let Some(id) = referenced_id(&value) {
            foreign_keys.insert(field, id);
            continue;
        }

        if let Some(ids) = referenced_ids(&value) {
            foreign_key_arrays.insert(field, ids);
            continue;
        }

        if let Some(encoded) = value.as_str() {
            if looks_encrypted(encoded) {
                let plain = decrypt_blob(cipher, encoded);
                match plain.is_some() {
                    true => opened += 1,
                    false => unopened += 1,
                }
                match plain {
                    Some(plain) if field == "content" => {
                        if let Ok(Value::Object(fields)) = serde_json::from_str(&plain) {
                            for (key, value) in fields {
                                // Envelope plaintext is authoritative when both
                                // carry the same field.
                                body.entry(key).or_insert(value);
                            }
                        }
                    }
                    Some(plain) => {
                        body.insert(field, Value::String(plain));
                    }
                    // Counted above; the ciphertext itself is of no use.
                    None => {}
                }
                continue;
            }
        }

        body.insert(field, value);
    }

    Some(Extracted {
        termius_id,
        updated_at,
        status,
        foreign_keys,
        foreign_key_arrays,
        body,
        opened,
        unopened,
    })
}

fn referenced_id(value: &Value) -> Option<i64> {
    value.as_object()?.get("id")?.as_i64()
}

fn referenced_ids(value: &Value) -> Option<Vec<i64>> {
    let array = value.as_array()?;
    let mut ids = Vec::with_capacity(array.len());
    for item in array {
        ids.push(match item {
            Value::Number(number) => number.as_i64()?,
            _ => referenced_id(item)?,
        });
    }
    (!ids.is_empty()).then_some(ids)
}

fn looks_encrypted(value: &str) -> bool {
    value.len() >= 32
        && value.starts_with("BA")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn decrypt_blob(cipher: &XSalsa20Poly1305, encoded: &str) -> Option<String> {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    if data.len() < HEADER_LEN + TAG_LEN || data[0] != BLOB_VERSION {
        return None;
    }
    let nonce: &[u8; NONCE_LEN] = data[2..HEADER_LEN].try_into().ok()?;
    let plain = cipher.decrypt(nonce.into(), &data[HEADER_LEN..]).ok()?;
    String::from_utf8(plain)
        .ok()
        .map(|text| text.trim_end_matches('\0').to_string())
}

/// A row Termius itself has removed. Synchronisation also leaves failed
/// writes behind, which must not come back as hosts.
fn is_inactive(status: Option<&str>) -> bool {
    let Some(status) = status else {
        return false;
    };
    let status = status.to_ascii_lowercase();
    matches!(status.as_str(), "deleted" | "removed" | "delete") || status.ends_with("_failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto_secretbox::aead::Aead;

    fn encrypted(cipher: &XSalsa20Poly1305, plain: &str) -> String {
        use base64::Engine;
        let nonce: [u8; NONCE_LEN] = rand::random();
        let ciphertext = cipher.encrypt(&nonce.into(), plain.as_bytes()).unwrap();
        let mut blob = vec![BLOB_VERSION, 0];
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        base64::engine::general_purpose::STANDARD.encode(blob)
    }

    fn random_key() -> Zeroizing<[u8; 32]> {
        Zeroizing::new(rand::random())
    }

    fn cipher(key: &Zeroizing<[u8; 32]>) -> XSalsa20Poly1305 {
        XSalsa20Poly1305::new(&(**key).into())
    }

    #[test]
    fn only_inactive_statuses_are_dropped() {
        assert!(is_inactive(Some("DELETED")));
        assert!(is_inactive(Some("SYNC_FAILED")));
        assert!(!is_inactive(Some("SYNCHRONIZED")));
        assert!(!is_inactive(None));
    }

    #[test]
    fn a_blob_decrypts_to_its_text() {
        let cipher = cipher(&random_key());
        assert_eq!(
            decrypt_blob(&cipher, &encrypted(&cipher, "example.com")).as_deref(),
            Some("example.com")
        );
    }

    #[test]
    fn a_blob_with_another_version_is_refused() {
        let cipher = cipher(&random_key());
        let encoded = encrypted(&cipher, "example.com");
        use base64::Engine;
        let mut bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        bytes[0] = 5;
        let changed = base64::engine::general_purpose::STANDARD.encode(bytes);
        assert_eq!(decrypt_blob(&cipher, &changed), None);
    }

    #[test]
    fn a_content_blob_merges_its_json_into_the_body() {
        let cipher = cipher(&random_key());
        let mut bytes = Vec::new();
        let push_text = |text: &str, out: &mut Vec<u8>| {
            out.push(b'"');
            out.push(text.len() as u8);
            out.extend_from_slice(text.as_bytes());
        };
        push_text("id", &mut bytes);
        bytes.push(b'I');
        bytes.push(2);
        push_text("content", &mut bytes);
        let blob = encrypted(&cipher, r#"{"address":"10.0.0.2","port":2222}"#);
        push_text(&blob, &mut bytes);
        bytes.push(b'{');
        bytes.push(2);

        let mut framed = vec![0xff, 0x15, b'o'];
        framed.extend_from_slice(&bytes);
        let envelope = v8::decode_envelope(&framed).unwrap();
        let record = extract_record(envelope, &cipher).unwrap();
        assert_eq!(
            record.body.get("address").and_then(|v| v.as_str()),
            Some("10.0.0.2")
        );
        assert_eq!(record.body.get("port").and_then(|v| v.as_i64()), Some(2222));
    }

    #[test]
    fn relation_arrays_are_detected_but_ordinary_arrays_are_not() {
        let value = serde_json::json!([{"id": 4}, 9]);
        assert_eq!(referenced_ids(&value), Some(vec![4, 9]));
        let ordinary = serde_json::json!(["a", "b"]);
        assert_eq!(referenced_ids(&ordinary), None);
        assert_eq!(referenced_id(&serde_json::json!({"id": 3})), Some(3));
    }

    fn text(value: &str, out: &mut Vec<u8>) {
        out.push(b'"');
        let mut len = value.len();
        while len > 0x7f {
            out.push((len & 0x7f) as u8 | 0x80);
            len >>= 7;
        }
        out.push(len as u8);
        out.extend_from_slice(value.as_bytes());
    }

    fn row(db_name: &str, field: &str, value: &str) -> IdbRecord {
        let mut bytes = vec![0xff, 0x15, b'o'];
        text("id", &mut bytes);
        bytes.extend_from_slice(&[b'I', 2]);
        text(field, &mut bytes);
        text(value, &mut bytes);
        bytes.extend_from_slice(&[b'{', 2]);
        IdbRecord {
            db_name: db_name.to_string(),
            value: bytes,
        }
    }

    #[test]
    fn stores_the_import_does_not_use_are_left_out() {
        let key = random_key();
        let blob = encrypted(&cipher(&key), "x");
        let rows = vec![row("hosts", "address", &blob), row("account", "token", &blob)];
        let (records, unreadable) = decode_records(rows, &key).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].db_name, "hosts");
        assert_eq!(unreadable, 0);
    }

    #[test]
    fn the_wrong_key_is_an_error_and_not_an_empty_termius() {
        let rows = vec![row("hosts", "address", &encrypted(&cipher(&random_key()), "x"))];
        assert!(decode_records(rows, &random_key()).is_err());
    }

    #[test]
    fn what_cannot_be_read_is_counted() {
        let key = random_key();
        let other = cipher(&random_key());
        let rows = vec![
            row("hosts", "address", &encrypted(&cipher(&key), "x")),
            row("ssh_identities", "password", &encrypted(&other, "x")),
            IdbRecord {
                db_name: "host_chains".to_string(),
                value: Vec::new(),
            },
        ];
        let (records, unreadable) = decode_records(rows, &key).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(unreadable, 2);
    }

    #[test]
    fn a_scan_says_a_secret_is_there_without_giving_it() {
        let mut body = serde_json::json!({
            "username": "root", "password": "hunter2", "private_key": "", "label": "x"
        });
        hide_secrets(&mut body);
        assert_eq!(
            body,
            serde_json::json!({ "username": "root", "password": true, "label": "x" })
        );
    }
}
