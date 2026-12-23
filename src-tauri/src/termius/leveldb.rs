//! Reading a Chromium IndexedDB LevelDB directory.
//!
//! Chromium sorts IndexedDB keys with its own comparator, so opening the live
//! database with a byte-wise LevelDB reader fails. The files are read directly
//! here instead: every table and write-ahead log is parsed, and for each key
//! the write with the highest sequence number wins. Obsolete files may contain
//! older versions of a key, never a newer one, so the manifest does not have to
//! be replayed.

use super::snappy;
use super::IdbRecord;
use std::collections::HashMap;
use std::path::Path;

const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const FOOTER_LEN: usize = 48;
const LOG_BLOCK: usize = 32 * 1024;
const LOG_HEADER: usize = 7;

/// `(key, value)` pairs after de-duplication, sorted by key.
type Entries = Vec<(Vec<u8>, Vec<u8>)>;

/// Every row of every object store, with the database's name attached.
pub(super) fn read_records(dir: &Path) -> Result<Vec<IdbRecord>, String> {
    let entries = read_entries(dir)?;
    let names = database_names(&entries);
    let mut records = Vec::new();
    for (key, value) in &entries {
        if key.len() < 4 || key[0] != 0x00 || key[2] != 0x01 || key[3] != 0x01 {
            continue;
        }
        let Some(name) = names.get(&key[1]) else {
            continue;
        };
        let Some(value) = super::without_idb_version(value) else {
            continue;
        };
        records.push(IdbRecord {
            db_name: name.clone(),
            value: value.to_vec(),
        });
    }
    Ok(records)
}

fn read_entries(dir: &Path) -> Result<Entries, String> {
    let list = std::fs::read_dir(dir)
        .map_err(|e| format!("Could not list Termius's database folder: {e}"))?;
    let mut newest = NewestWrites::default();
    let mut logs = Vec::new();
    let mut tables = Vec::new();
    for entry in list.flatten() {
        let path = entry.path();
        match path.extension().and_then(|e| e.to_str()) {
            Some("ldb") | Some("sst") => tables.push(path),
            Some("log") => logs.push(path),
            _ => {}
        }
    }
    for path in tables {
        let bytes =
            std::fs::read(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        read_table(&bytes, &mut newest)
            .ok_or_else(|| format!("{} is not a readable LevelDB table.", path.display()))?;
    }
    for path in logs {
        let bytes =
            std::fs::read(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        for batch in log_records(&bytes) {
            apply_batch(&batch, &mut newest);
        }
    }
    Ok(newest.into_sorted())
}

/// The name of each IndexedDB database. Chromium keeps it under a metadata
/// key shaped `00 <db> 00 00 32 01 00`, as UTF-16 big-endian.
fn database_names(entries: &Entries) -> HashMap<u8, String> {
    let mut names = HashMap::new();
    for (key, value) in entries {
        if key.len() < 7
            || key[0] != 0x00
            || key[2] != 0x00
            || key[3] != 0x00
            || key[4] != 0x32
            || key[5] != 0x01
            || key[6] != 0x00
        {
            continue;
        }
        let Some(name) = utf16_be(value) else {
            continue;
        };
        names.insert(key[1], name);
    }
    names
}

fn utf16_be(bytes: &[u8]) -> Option<String> {
    let bytes = if bytes.len() % 2 == 1 {
        // Some Chromium versions prefix the name with a byte and padding.
        &bytes[1..]
    } else {
        bytes
    };
    if bytes.is_empty() {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    String::from_utf16(&units).ok()
}

// ─── Newest write per key ────────────────────────────────────────────────────

#[derive(Default)]
struct NewestWrites(HashMap<Vec<u8>, (u64, Option<Vec<u8>>)>);

impl NewestWrites {
    fn put(&mut self, key: &[u8], sequence: u64, value: Option<&[u8]>) {
        if self
            .0
            .get(key)
            .is_some_and(|(newest, _)| *newest >= sequence)
        {
            return;
        }
        self.0
            .insert(key.to_vec(), (sequence, value.map(<[u8]>::to_vec)));
    }

    fn into_sorted(self) -> Entries {
        let mut entries: Entries = self
            .0
            .into_iter()
            .filter_map(|(key, (_, value))| Some((key, value?)))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }
}

// ─── Table files ─────────────────────────────────────────────────────────────

fn read_table(table: &[u8], newest: &mut NewestWrites) -> Option<()> {
    let footer = table.get(table.len().checked_sub(FOOTER_LEN)?..)?;
    let magic = u64::from_le_bytes(footer[FOOTER_LEN - 8..].try_into().ok()?);
    if magic != TABLE_MAGIC {
        return None;
    }

    // The footer holds two block handles: the metaindex (unused) and the index.
    let mut cursor = Input::new(footer);
    cursor.varint()?;
    cursor.varint()?;
    let index = read_block(table, &mut cursor)?;

    for (_, handle) in block_entries(&index)? {
        let block = read_block(table, &mut Input::new(handle))?;
        for (internal, value) in block_entries(&block)? {
            if internal.len() < 8 {
                continue;
            }
            let split = internal.len() - 8;
            let tag = u64::from_le_bytes(internal[split..].try_into().ok()?);
            let deleted = tag & 0xff == 0;
            newest.put(&internal[..split], tag >> 8, (!deleted).then_some(value));
        }
    }
    Some(())
}

fn read_block(table: &[u8], handle: &mut Input<'_>) -> Option<Vec<u8>> {
    let start = usize::try_from(handle.varint()?).ok()?;
    let len = usize::try_from(handle.varint()?).ok()?;
    let end = start.checked_add(len)?;
    let raw = table.get(start..end)?.to_vec();
    match *table.get(end)? {
        0 => Some(raw),
        1 => snappy::decompress(&raw),
        _ => None,
    }
}

/// Entries in a table block: prefix-compressed keys, then a restart array.
fn block_entries(block: &[u8]) -> Option<Vec<(Vec<u8>, &[u8])>> {
    let restarts_at = block.len().checked_sub(4)?;
    let restarts = u32::from_le_bytes(block[restarts_at..].try_into().ok()?);
    let entries_end = restarts_at.checked_sub(usize::try_from(restarts).ok()?.checked_mul(4)?)?;

    let mut input = Input::new(&block[..entries_end]);
    let mut key = Vec::new();
    let mut entries = Vec::new();
    while !input.done() {
        let shared = input.len()?;
        let own = input.len()?;
        let value_len = input.len()?;
        if shared > key.len() {
            return None;
        }
        key.truncate(shared);
        key.extend_from_slice(input.take(own)?);
        entries.push((key.clone(), input.take(value_len)?));
    }
    Some(entries)
}

// ─── Write-ahead logs ────────────────────────────────────────────────────────

/// Reassemble the logical records of a LevelDB log file, whose physical
/// records are split at 32 KiB block boundaries and may continue across them.
fn log_records(bytes: &[u8]) -> Vec<Vec<u8>> {
    const FULL: u8 = 1;
    const FIRST: u8 = 2;
    const MIDDLE: u8 = 3;
    const LAST: u8 = 4;

    let mut records = Vec::new();
    let mut pending: Option<Vec<u8>> = None;
    let mut at = 0usize;
    while at + LOG_HEADER <= bytes.len() {
        let left = LOG_BLOCK - at % LOG_BLOCK;
        if left < LOG_HEADER {
            at += left;
            continue;
        }
        let len = usize::from(u16::from_le_bytes([bytes[at + 4], bytes[at + 5]]));
        let kind = bytes[at + 6];
        let start = at + LOG_HEADER;
        let Some(fragment) = bytes.get(start..start.saturating_add(len)) else {
            break;
        };
        at = start + len;
        match kind {
            FULL => {
                pending = None;
                records.push(fragment.to_vec());
            }
            FIRST => pending = Some(fragment.to_vec()),
            MIDDLE => {
                if let Some(record) = pending.as_mut() {
                    record.extend_from_slice(fragment);
                }
            }
            LAST => {
                if let Some(mut record) = pending.take() {
                    record.extend_from_slice(fragment);
                    records.push(record);
                }
            }
            _ => {}
        }
    }
    records
}

/// One LevelDB write batch: a sequence number, then puts and deletes.
fn apply_batch(batch: &[u8], newest: &mut NewestWrites) {
    let mut input = Input::new(batch);
    let Some(mut sequence) = input.fixed64() else {
        return;
    };
    if input.take(4).is_none() {
        return;
    }
    while !input.done() {
        let Some(kind) = input.byte() else {
            return;
        };
        let Some(key) = input.length_prefixed() else {
            return;
        };
        match kind {
            0 => newest.put(key, sequence, None),
            1 => match input.length_prefixed() {
                Some(value) => newest.put(key, sequence, Some(value)),
                None => return,
            },
            _ => return,
        }
        sequence += 1;
    }
}

// ─── Byte cursor ─────────────────────────────────────────────────────────────

struct Input<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Input<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(len)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn fixed64(&mut self) -> Option<u64> {
        self.take(8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }

    fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn len(&mut self) -> Option<usize> {
        usize::try_from(self.varint()?).ok()
    }

    fn length_prefixed(&mut self) -> Option<&'a [u8]> {
        let len = self.len()?;
        self.take(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_database_name_is_utf16_be() {
        let key = vec![0x00, 0x10, 0x00, 0x00, 0x32, 0x01, 0x00];
        let mut value = Vec::new();
        for ch in "hosts".chars() {
            value.extend_from_slice(&(ch as u16).to_be_bytes());
        }
        let names = database_names(&vec![(key, value)]);
        assert_eq!(names.get(&0x10).map(String::as_str), Some("hosts"));
    }

    #[test]
    fn a_row_is_read_with_the_name_of_its_store() {
        let name: Vec<u8> = "hosts".encode_utf16().flat_map(u16::to_be_bytes).collect();
        let rows: [(&[u8], &[u8]); 3] = [
            (&[0x00, 0x0b, 0x00, 0x00, 0x32, 0x01, 0x00], &name),
            (&[0x00, 0x0b, 0x01, 0x01, 0x03], &[0x01, b'r', b'o', b'w']),
            // An index entry, not a row.
            (&[0x00, 0x0b, 0x01, 0x1e, 0x03], &[0x01, b'n', b'o']),
        ];
        let mut batch = 1u64.to_le_bytes().to_vec();
        batch.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        for (key, value) in rows {
            batch.push(1);
            batch.push(key.len() as u8);
            batch.extend_from_slice(key);
            batch.push(value.len() as u8);
            batch.extend_from_slice(value);
        }
        let mut log = vec![0u8; 4];
        log.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        log.push(1);
        log.extend_from_slice(&batch);

        let dir = std::env::temp_dir().join(format!("reach-termius-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("000001.log"), log).unwrap();
        let records = read_records(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        let records = records.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].db_name, "hosts");
        assert_eq!(records[0].value, b"row");
    }

    #[test]
    fn a_log_batch_keeps_the_newest_sequence() {
        // batch: sequence 42, count 2, put "k"="old", put "k"="new"
        let mut batch = 42u64.to_le_bytes().to_vec();
        batch.extend_from_slice(&2u32.to_le_bytes());
        for value in [b"old", b"new"] {
            batch.push(1);
            batch.push(1);
            batch.push(b'k');
            batch.push(value.len() as u8);
            batch.extend_from_slice(value);
        }
        let mut newest = NewestWrites::default();
        apply_batch(&batch, &mut newest);
        let entries = newest.into_sorted();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, b"new");
    }

    #[test]
    fn a_deletion_hides_an_earlier_value() {
        let mut batch = 7u64.to_le_bytes().to_vec();
        batch.extend_from_slice(&2u32.to_le_bytes());
        batch.push(1);
        batch.push(1);
        batch.push(b'k');
        batch.push(3);
        batch.extend_from_slice(b"old");
        batch.push(0);
        batch.push(1);
        batch.push(b'k');
        let mut newest = NewestWrites::default();
        apply_batch(&batch, &mut newest);
        assert!(newest.into_sorted().is_empty());
    }
}
