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
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Termius's encrypted fields start with a version byte, then a 24-byte nonce,
/// then ciphertext with a 16-byte Poly1305 tag.
const BLOB_VERSION: u8 = 0x04;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 2 + NONCE_LEN;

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
    /// Plaintext envelope fields merged with the decrypted blobs.
    pub decrypted: Value,
}

#[derive(Serialize)]
pub struct TermiusSnapshot {
    pub version: u8,
    pub source: String,
    pub records: Vec<TermiusRecord>,
}

/// Read Termius's local database and return every live row, decrypted.
///
/// The command is async only because the SQLite reader is; the LevelDB reader
/// and the keychain lookup run on blocking threads so a large database does
/// not stall Tauri's runtime.
pub(super) async fn scan() -> Result<TermiusSnapshot, String> {
    let stores = paths::stores()?;
    let key = tokio::task::spawn_blocking(keys::master_key)
        .await
        .map_err(|e| format!("Termius key lookup failed: {e}"))??;

    let mut errors = Vec::new();
    for store in stores {
        let copy = paths::copy_to_temp(&store.dir)?;
        let raws = match store.kind {
            StoreKind::Sqlite => super::sqlite::read_records(copy.path()).await,
            StoreKind::LevelDb => {
                let path = copy.path().to_path_buf();
                tokio::task::spawn_blocking(move || super::leveldb::read_records(&path))
                    .await
                    .map_err(|e| format!("Termius database read failed: {e}"))?
            }
        };
        let records = match raws {
            Ok(raws) => {
                let key = Zeroizing::new(*key);
                tokio::task::spawn_blocking(move || decode_records(raws, &key))
                    .await
                    .map_err(|e| format!("Termius decryption failed: {e}"))?
            }
            Err(e) => Err(e),
        };
        match records {
            Ok(records) if !records.is_empty() => {
                tracing::info!(
                    "Termius import: read {} records from {}",
                    records.len(),
                    store.dir.display()
                );
                return Ok(TermiusSnapshot {
                    version: 1,
                    source: store.dir.display().to_string(),
                    records,
                });
            }
            Ok(_) => errors.push(format!(
                "{}: the database was readable but held no records",
                store.dir.display()
            )),
            Err(e) => errors.push(format!("{}: {e}", store.dir.display())),
        }
    }

    Err(format!(
        "Termius's data could not be read.\n{}\n\
         Sign in to Termius once, then try again. If Termius is running, close it \
         and retry. If it still fails, Termius's database format may have changed.",
        errors.join("\n")
    ))
}

struct Extracted {
    termius_id: i64,
    updated_at: Option<String>,
    status: Option<String>,
    foreign_keys: BTreeMap<String, i64>,
    foreign_key_arrays: BTreeMap<String, Vec<i64>>,
    body: Map<String, Value>,
}

fn decode_records(
    raws: Vec<IdbRecord>,
    key: &Zeroizing<[u8; 32]>,
) -> Result<Vec<TermiusRecord>, String> {
    let cipher = XSalsa20Poly1305::new(&(**key).into());
    let total = raws.len();
    let mut decoded = 0usize;
    let mut records = Vec::new();

    for raw in raws {
        let Some(envelope) = v8::decode_envelope(&raw.value) else {
            continue;
        };
        let Some(record) = extract_record(envelope, &cipher) else {
            continue;
        };
        decoded += 1;
        if is_inactive(record.status.as_deref()) {
            continue;
        }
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

    if records.is_empty() {
        return Err(format!(
            "read {total} IndexedDB rows, decoded {decoded}, kept none. \
             Termius's database schema may have changed."
        ));
    }
    records.sort_by(|a, b| {
        (a.db_name.as_str(), a.termius_id).cmp(&(b.db_name.as_str(), b.termius_id))
    });
    Ok(records)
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
                match decrypt_blob(cipher, encoded) {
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
                    // Unreadable ciphertext is noise; never pass it on.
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
        let nonce = [7u8; NONCE_LEN];
        let ciphertext = cipher.encrypt(&nonce.into(), plain.as_bytes()).unwrap();
        let mut blob = vec![BLOB_VERSION, 0];
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        base64::engine::general_purpose::STANDARD.encode(blob)
    }

    fn cipher() -> XSalsa20Poly1305 {
        XSalsa20Poly1305::new(&[3u8; 32].into())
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
        let cipher = cipher();
        assert_eq!(
            decrypt_blob(&cipher, &encrypted(&cipher, "example.com")).as_deref(),
            Some("example.com")
        );
    }

    #[test]
    fn a_blob_with_another_version_is_refused() {
        let cipher = cipher();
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
        let cipher = cipher();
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
}
