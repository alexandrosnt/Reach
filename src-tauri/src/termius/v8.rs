//! A reader for the V8 structured-clone format Chromium uses for IndexedDB
//! values (sometimes called SSV, "serialized script value").
//!
//! Only the tags Termius emits are handled. A tag we do not know stops the
//! current value rather than producing something plausible but wrong: a host
//! imported with a mangled address is worse than one not imported at all.

use serde_json::{Map, Number, Value};

/// Blink appends the byte offset of its own trailer (`0xfe`, then 8 bytes of
/// offset and 4 of size) after V8's version header. It can contain any byte,
/// including `o`, so it has to be skipped by length rather than searched for.
const BLINK_TRAILER_TAG: u8 = 0xfe;
const BLINK_TRAILER_LEN: usize = 1 + 8 + 4;

/// Termius nests two or three levels. Each level is a call, so without a limit
/// a damaged value could overflow the stack, which ends the whole app.
const MAX_DEPTH: usize = 64;

/// Decode one IndexedDB value into JSON. Returns `None` for anything that is
/// not an object, or that uses a tag this reader does not know.
pub(super) fn decode_envelope(bytes: &[u8]) -> Option<Value> {
    let mut reader = Reader {
        bytes,
        at: 0,
        depth: 0,
    };
    reader.skip_headers()?;
    if reader.byte()? != b'o' {
        return None;
    }
    reader.object()
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn byte(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.at += 1;
        Some(byte)
    }

    fn varint(&mut self) -> Option<u64> {
        super::read_varint(self.bytes, &mut self.at)
    }

    /// Skip V8 and Blink headers (`0xff <version>`, then an optional trailer).
    fn skip_headers(&mut self) -> Option<()> {
        while self.peek()? == 0xff {
            self.at += 1;
            self.varint()?;
            if self.peek() == Some(BLINK_TRAILER_TAG) {
                self.at = self.at.checked_add(BLINK_TRAILER_LEN)?;
                self.bytes.get(self.at)?;
            }
        }
        Some(())
    }

    /// V8 pads two-byte strings and some values to an even offset with zero
    /// bytes, and leaves `0xff` markers between values.
    fn skip_padding(&mut self) {
        while matches!(self.peek(), Some(0x00 | 0xff)) {
            self.at += 1;
        }
    }

    fn string(&mut self, tag: u8) -> Option<String> {
        let len = usize::try_from(self.varint()?).ok()?;
        let bytes = self.bytes.get(self.at..self.at.checked_add(len)?)?;
        self.at += len;
        match tag {
            // One-byte strings carry Latin-1 code points. For the ASCII that
            // Termius fields are made of, this is the same as UTF-8.
            b'"' => Some(bytes.iter().map(|&b| char::from(b)).collect()),
            b'c' => {
                if len % 2 != 0 {
                    return None;
                }
                let units: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
                Some(String::from_utf16_lossy(&units))
            }
            b'S' => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        }
    }

    fn value(&mut self) -> Option<Value> {
        self.skip_padding();
        let tag = self.byte()?;
        match tag {
            b'"' | b'c' | b'S' => self.string(tag).map(Value::String),
            // Smi, zigzag encoded.
            b'I' => {
                let raw = self.varint()?;
                let signed = ((raw >> 1) as i64) ^ -((raw & 1) as i64);
                Some(Value::Number(signed.into()))
            }
            // Heap number: unsigned integer.
            b'U' => Some(Value::Number(self.varint()?.into())),
            // Double, and Date (the same 8-byte IEEE 754 payload).
            b'N' | b'D' => {
                let bytes = self.bytes.get(self.at..self.at.checked_add(8)?)?;
                self.at += 8;
                let double = f64::from_le_bytes(bytes.try_into().ok()?);
                Some(Number::from_f64(double).map_or(Value::Null, Value::Number))
            }
            b'0' | b'_' => Some(Value::Null),
            b'T' => Some(Value::Bool(true)),
            b'F' => Some(Value::Bool(false)),
            b'o' => self.nested(Self::object),
            b'A' => self.nested(|reader| reader.array(b'$')),
            b'a' => self.nested(|reader| reader.array(b'@')),
            _ => None,
        }
    }

    fn nested(&mut self, read: impl FnOnce(&mut Self) -> Option<Value>) -> Option<Value> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let value = read(self);
        self.depth -= 1;
        value
    }

    fn object(&mut self) -> Option<Value> {
        let mut map = Map::new();
        loop {
            self.skip_padding();
            if self.peek()? == b'{' {
                self.at += 1;
                // Property count; the map already has them all.
                self.varint()?;
                return Some(Value::Object(map));
            }
            let tag = self.byte()?;
            let key = match tag {
                b'"' | b'c' | b'S' => self.string(tag)?,
                // A key this reader cannot read: keep what came before.
                _ => return Some(Value::Object(map)),
            };
            let value = self.value()?;
            map.insert(key, value);
        }
    }

    fn array(&mut self, terminator: u8) -> Option<Value> {
        // Length first; the actual values follow and the terminator repeats
        // the length with the property count.
        self.varint()?;
        let mut values = Vec::new();
        loop {
            self.skip_padding();
            if self.peek()? == terminator {
                self.at += 1;
                self.varint()?;
                self.varint()?;
                return Some(Value::Array(values));
            }
            values.push(self.value()?);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decode_envelope;

    /// The header Chromium writes before the object itself.
    fn envelope() -> Vec<u8> {
        let mut out = vec![0xff, 0x15, 0xfe];
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(&[0xff, 0x10, b'o']);
        out
    }

    fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                return;
            }
        }
    }

    fn text(value: &str, out: &mut Vec<u8>) {
        out.push(b'"');
        varint(value.len() as u64, out);
        out.extend_from_slice(value.as_bytes());
    }

    fn key(key: &str, out: &mut Vec<u8>) {
        text(key, out);
    }

    fn integer(value: i64, out: &mut Vec<u8>) {
        out.push(b'I');
        varint(((value << 1) ^ (value >> 63)) as u64, out);
    }

    fn close_object(out: &mut Vec<u8>, properties: u64) {
        out.push(b'{');
        varint(properties, out);
    }

    #[test]
    fn reads_plain_fields_and_a_foreign_key() {
        let mut bytes = envelope();
        key("id", &mut bytes);
        integer(7347589, &mut bytes);
        key("status", &mut bytes);
        text("SYNCHRONIZED", &mut bytes);
        key("ssh_config", &mut bytes);
        bytes.push(b'o');
        key("id", &mut bytes);
        integer(45672876, &mut bytes);
        close_object(&mut bytes, 1);
        key("group", &mut bytes);
        bytes.push(b'0');
        close_object(&mut bytes, 4);

        let value = decode_envelope(&bytes).expect("the envelope decodes");
        let object = value.as_object().expect("an object");
        assert_eq!(object.get("id").and_then(|v| v.as_i64()), Some(7347589));
        assert_eq!(
            object.get("status").and_then(|v| v.as_str()),
            Some("SYNCHRONIZED")
        );
        assert_eq!(
            object
                .get("ssh_config")
                .and_then(|v| v.get("id"))
                .and_then(|v| v.as_i64()),
            Some(45672876)
        );
        assert!(object.get("group").is_some_and(|v| v.is_null()));
    }

    #[test]
    fn reads_utf16_strings() {
        let mut bytes = envelope();
        key("label", &mut bytes);
        bytes.push(b'c');
        let label = "Café";
        let units: Vec<u16> = label.encode_utf16().collect();
        varint((units.len() * 2) as u64, &mut bytes);
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        close_object(&mut bytes, 1);

        let value = decode_envelope(&bytes).expect("the envelope decodes");
        assert_eq!(value.get("label").and_then(|v| v.as_str()), Some("Café"));
    }

    #[test]
    fn reads_a_dense_array() {
        let mut bytes = envelope();
        key("hosts_chain", &mut bytes);
        bytes.push(b'A');
        varint(2, &mut bytes);
        integer(2, &mut bytes);
        integer(3, &mut bytes);
        bytes.push(b'$');
        varint(2, &mut bytes);
        varint(0, &mut bytes);
        close_object(&mut bytes, 1);

        let value = decode_envelope(&bytes).expect("the envelope decodes");
        let chain = value
            .get("hosts_chain")
            .and_then(|v| v.as_array())
            .expect("an array");
        assert_eq!(
            chain.iter().filter_map(|v| v.as_i64()).collect::<Vec<_>>(),
            [2, 3]
        );
    }

    #[test]
    fn endless_nesting_is_refused() {
        let mut bytes = envelope();
        key("a", &mut bytes);
        for _ in 0..1_000_000 {
            bytes.extend_from_slice(&[b'A', 1]);
        }
        assert!(decode_envelope(&bytes).is_none());
    }

    #[test]
    fn an_unknown_tag_stops_the_value_instead_of_guessing() {
        let mut bytes = envelope();
        key("label", &mut bytes);
        bytes.push(b'X');
        close_object(&mut bytes, 1);
        assert!(decode_envelope(&bytes).is_none());
    }
}
