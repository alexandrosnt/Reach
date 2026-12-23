//! Raw Snappy block decompression.
//!
//! LevelDB compresses table blocks with Snappy, and Chromium's older IndexedDB
//! SQLite backend can store records with it too. This is the block format
//! (a varint length followed by literal and copy tags), not Snappy's framing
//! format; a whole block is the unit.

/// Decompress one Snappy block. `None` for malformed input.
pub(super) fn decompress(input: &[u8]) -> Option<Vec<u8>> {
    let mut at = 0usize;
    let (expected, used) = read_varint(input, at)?;
    at = used;
    let expected = usize::try_from(expected).ok().filter(|n| *n <= super::MAX_ROW)?;

    let mut out: Vec<u8> = Vec::with_capacity(expected.min(1 << 24));
    while at < input.len() {
        let tag = *input.get(at)?;
        at += 1;
        match tag & 0x03 {
            // Literal: bits 2..7 hold length - 1, or how many extra length
            // bytes follow when that value is 60..63.
            0 => {
                let mut len = usize::from(tag >> 2) + 1;
                if len > 60 {
                    let extra = len - 60;
                    let mut value = 0usize;
                    for shift in 0..extra {
                        value |= usize::from(*input.get(at)?) << (shift * 8);
                        at += 1;
                    }
                    len = value.checked_add(1)?;
                }
                let literal = input.get(at..at.checked_add(len)?)?;
                out.extend_from_slice(literal);
                at += len;
            }
            // Copy with a 1-byte offset and a 3-bit length field.
            1 => {
                let len = 4 + usize::from((tag >> 2) & 0x07);
                let low = usize::from(*input.get(at)?);
                at += 1;
                copy(&mut out, (usize::from(tag >> 5) << 8) | low, len)?;
            }
            // Copy with a 2-byte offset.
            2 => {
                let len = usize::from(tag >> 2) + 1;
                let bytes = input.get(at..at.checked_add(2)?)?;
                at += 2;
                copy(
                    &mut out,
                    usize::from(u16::from_le_bytes([bytes[0], bytes[1]])),
                    len,
                )?;
            }
            // Copy with a 4-byte offset.
            _ => {
                let len = usize::from(tag >> 2) + 1;
                let bytes = input.get(at..at.checked_add(4)?)?;
                at += 4;
                copy(
                    &mut out,
                    usize::try_from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                        .ok()?,
                    len,
                )?;
            }
        }
        if out.len() > expected {
            return None;
        }
    }
    (out.len() == expected).then_some(out)
}

/// Copy `len` bytes from `offset` bytes back in `out`. The ranges overlap on
/// purpose: Snappy's copies repeat a short pattern.
fn copy(out: &mut Vec<u8>, offset: usize, len: usize) -> Option<()> {
    if offset == 0 || offset > out.len() {
        return None;
    }
    out.reserve(len);
    for _ in 0..len {
        let byte = out[out.len() - offset];
        out.push(byte);
    }
    Some(())
}

fn read_varint(bytes: &[u8], mut at: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(at)?;
        at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((value, at));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::decompress;

    #[test]
    fn literals_and_overlapping_copies() {
        // Length 12, literal "abc", then a copy of 9 bytes from offset 3.
        let mut block = vec![12u8, (3 - 1) << 2];
        block.extend_from_slice(b"abc");
        block.push(0x01 | ((9 - 4) << 2));
        block.push(3);
        assert_eq!(decompress(&block).as_deref(), Some(&b"abcabcabcabc"[..]));
    }

    #[test]
    fn a_long_literal() {
        let payload = vec![b'x'; 100];
        let mut block = vec![100u8];
        block.push((61 - 1) << 2);
        block.push(99);
        block.extend_from_slice(&payload);
        assert_eq!(decompress(&block), Some(payload));
    }

    #[test]
    fn bad_offsets_are_refused() {
        let mut block = vec![8u8, (4 - 1) << 2];
        block.extend_from_slice(b"abcd");
        block.push(0x01);
        block.push(0);
        assert_eq!(decompress(&block), None);
    }
}
