//! Reading Chromium's newer SQLite-backed IndexedDB.
//!
//! Chromium writes one SQLite database per IndexedDB database, named with a
//! random 27-character string. Two tables matter:
//!
//! * `indexed_db_metadata (name BLOB, version INTEGER)` — the database's name,
//!   UTF-16LE.
//! * `records (row_id, object_store_id, compression_type, key, value)` — the
//!   object store's rows. Compression 0 is plain, 1 is zstd and 2 is Snappy.
//!
//! libsql is used because Reach already links it for SQLite; adding a second
//! SQLite library would collide at link time.

use super::{snappy, IdbRecord};
use libsql::Value;
use std::io::Read;
use std::path::Path;

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const PRIMARY_OBJECT_STORE: i64 = 1;

pub(super) async fn read_records(dir: &Path) -> Result<Vec<IdbRecord>, String> {
    let list = std::fs::read_dir(dir)
        .map_err(|e| format!("Could not list Termius's database folder: {e}"))?;
    let mut records = Vec::new();
    let mut errors = Vec::new();
    for entry in list.flatten() {
        let path = entry.path();
        if !is_sqlite(&path) {
            continue;
        }
        match read_database(&path).await {
            Ok(mut found) => records.append(&mut found),
            Err(e) => errors.push(format!("{}: {e}", path.display())),
        }
    }
    // One table missing is not a smaller import but a wrong one: without the
    // host chains, hosts would come in with no jump host.
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok(records)
}

fn is_sqlite(path: &Path) -> bool {
    let mut header = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok_and(|()| &header == SQLITE_HEADER)
}

async fn read_database(path: &Path) -> Result<Vec<IdbRecord>, String> {
    let database = libsql::Builder::new_local(path)
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let connection = database.connect().map_err(|e| e.to_string())?;

    let name = {
        let mut rows = connection
            .query("SELECT name FROM indexed_db_metadata LIMIT 1", ())
            .await
            .map_err(|e| e.to_string())?;
        match rows.next().await.map_err(|e| e.to_string())? {
            Some(row) => match row.get_value(0).map_err(|e| e.to_string())? {
                Value::Blob(bytes) => Some(utf16le(&bytes)),
                Value::Text(text) => Some(text),
                _ => None,
            },
            None => None,
        }
    };
    let Some(name) = name else {
        return Ok(Vec::new());
    };

    let mut records = Vec::new();
    let mut rows = connection
        .query(
            "SELECT compression_type, value FROM records WHERE object_store_id = ?1",
            [PRIMARY_OBJECT_STORE],
        )
        .await
        .map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().await.map_err(|e| e.to_string())? {
        let compression = match row.get_value(0).map_err(|e| e.to_string())? {
            Value::Integer(n) => n,
            _ => continue,
        };
        let value = match row.get_value(1).map_err(|e| e.to_string())? {
            Value::Blob(bytes) => bytes,
            _ => continue,
        };
        records.push(IdbRecord {
            db_name: name.clone(),
            // Left empty, a row that cannot be unpacked is counted as unreadable.
            value: decompress(compression, value).unwrap_or_default(),
        });
    }
    Ok(records)
}

fn utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

fn decompress(kind: i64, value: Vec<u8>) -> Option<Vec<u8>> {
    match kind {
        0 => Some(value),
        1 => {
            let mut out = Vec::new();
            ruzstd::decoding::StreamingDecoder::new(value.as_slice())
                .ok()?
                .take(super::MAX_ROW as u64 + 1)
                .read_to_end(&mut out)
                .ok()?;
            (out.len() <= super::MAX_ROW).then_some(out)
        }
        2 => snappy::decompress(&value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_read_as_utf16_le() {
        let mut bytes = Vec::new();
        for ch in "hosts".chars() {
            bytes.extend_from_slice(&(ch as u16).to_le_bytes());
        }
        assert_eq!(utf16le(&bytes), "hosts");
    }

    #[test]
    fn unknown_compression_is_skipped_rather_than_guessed() {
        assert_eq!(decompress(9, vec![1, 2, 3]), None);
    }

    #[test]
    fn an_uncompressed_value_is_returned_unchanged() {
        assert_eq!(decompress(0, vec![4, 5]), Some(vec![4, 5]));
    }

    #[tokio::test]
    async fn reads_a_chromium_sqlite_database() {
        let dir =
            std::env::temp_dir().join(format!("reach-termius-sqlite-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("HOSTS");
        {
            let database = libsql::Builder::new_local(&path).build().await.unwrap();
            let connection = database.connect().unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE indexed_db_metadata (name BLOB NOT NULL, version INTEGER NOT NULL);
                     CREATE TABLE records (row_id INTEGER PRIMARY KEY, object_store_id INTEGER NOT NULL,
                       compression_type INTEGER NOT NULL, key BLOB NOT NULL, value BLOB NOT NULL);
                     INSERT INTO indexed_db_metadata VALUES (X'68006f00730074007300', 1);
                     INSERT INTO records (object_store_id, compression_type, key, value)
                       VALUES (1, 0, X'01', X'ff156f');",
                )
                .await
                .unwrap();
        }

        let records = read_records(&dir).await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].db_name, "hosts");
        assert_eq!(records[0].value, vec![0xff, 0x15, 0x6f]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
