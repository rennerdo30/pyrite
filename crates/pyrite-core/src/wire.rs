//! Parser for the paletted-container network encoding.
//!
//! This is the most stable representation the client offers: the same layout
//! has been used for chunk packets since the 16x16x16 palette rework, and the
//! Java side can produce it on any game version by calling the container's own
//! network writer. Layout:
//!
//! ```text
//! u8      bits per entry
//! palette bits == 0            -> varint value (single-value container)
//!         0 < bits <= indirect  -> varint count, count x varint global id
//!         bits > indirect       -> nothing (values are global ids)
//! data    [legacy: varint long count] then big-endian u64 words
//! ```
//!
//! Older protocol versions prefix the word array with its length; newer ones
//! omit it because it follows from `bits`. Both are accepted.

use crate::section::{BlockStateId, PackedSection, SECTION_VOLUME, SectionError, packed_len};

/// Largest indirect-palette width for block states on every protocol so far.
pub const BLOCK_MAX_INDIRECT_BITS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Truncated,
    BadVarInt,
    BadLength,
    Section(SectionError),
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8, WireError> {
        let v = *self.b.get(self.pos).ok_or(WireError::Truncated)?;
        self.pos += 1;
        Ok(v)
    }

    fn varint(&mut self) -> Result<u32, WireError> {
        let mut out = 0u32;
        for i in 0..5 {
            let byte = self.u8()?;
            out |= ((byte & 0x7f) as u32) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(out);
            }
        }
        Err(WireError::BadVarInt)
    }

    fn remaining(&self) -> usize {
        self.b.len() - self.pos
    }
}

/// Parse one container. `max_indirect_bits` is the palette cut-off for this
/// container kind (use [`BLOCK_MAX_INDIRECT_BITS`] for block states).
pub fn parse_container(bytes: &[u8], max_indirect_bits: u32) -> Result<PackedSection, WireError> {
    let mut r = Reader { b: bytes, pos: 0 };
    let bits = r.u8()? as u32;
    if bits > 32 {
        return Err(WireError::Section(SectionError::BadBits));
    }
    let mut palette: Vec<BlockStateId> = Vec::new();
    if bits == 0 {
        palette.push(r.varint()?);
    } else if bits <= max_indirect_bits {
        let n = r.varint()? as usize;
        if n == 0 || n > SECTION_VOLUME || n > r.remaining() {
            return Err(WireError::BadLength);
        }
        palette.reserve_exact(n);
        for _ in 0..n {
            palette.push(r.varint()?);
        }
    }
    let words = packed_len(bits);
    if r.remaining() != words * 8 {
        let n = r.varint()? as usize;
        if n != words || r.remaining() != words * 8 {
            return Err(WireError::BadLength);
        }
    }
    let data: Vec<u64> = r.b[r.pos..].as_chunks::<8>().0.iter().map(|c| u64::from_be_bytes(*c)).collect();
    PackedSection::from_parts(bits, palette, data).map_err(WireError::Section)
}

/// Encode a section in the network layout (tests and benches).
pub fn encode_container(s: &PackedSection, legacy_length_prefix: bool) -> Vec<u8> {
    fn varint(out: &mut Vec<u8>, mut v: u32) {
        loop {
            if v & !0x7f == 0 {
                out.push(v as u8);
                return;
            }
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
    }
    let mut out = vec![s.bits() as u8];
    if s.bits() == 0 {
        varint(&mut out, s.palette()[0]);
    } else if !s.palette().is_empty() {
        varint(&mut out, s.palette().len() as u32);
        for &p in s.palette() {
            varint(&mut out, p);
        }
    }
    if legacy_length_prefix {
        varint(&mut out, s.data().len() as u32);
    }
    for &w in s.data() {
        out.extend_from_slice(&w.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section::pack;

    fn sample() -> PackedSection {
        let mut s = Box::new([0u32; SECTION_VOLUME]);
        for (i, v) in s.iter_mut().enumerate() {
            *v = ((i * 31) % 200) as u32 + 1;
        }
        PackedSection::from_states(&s)
    }

    #[test]
    fn round_trip_both_layouts() {
        let s = sample();
        for legacy in [false, true] {
            let bytes = encode_container(&s, legacy);
            assert_eq!(parse_container(&bytes, BLOCK_MAX_INDIRECT_BITS).unwrap(), s);
        }
    }

    #[test]
    fn single_value_both_layouts() {
        let s = PackedSection::single(7);
        assert_eq!(encode_container(&s, false), vec![0, 7]);
        assert_eq!(parse_container(&[0, 7], 8).unwrap(), s);
        assert_eq!(parse_container(&[0, 7, 0], 8).unwrap(), s);
    }

    #[test]
    fn direct_mode() {
        let vals: Vec<u32> = (0..SECTION_VOLUME as u32).map(|i| i * 5 % 30000).collect();
        let s = PackedSection::new(15, &[], &pack(15, &vals)).unwrap();
        let bytes = encode_container(&s, false);
        assert_eq!(bytes.len(), 1 + 1024 * 8);
        let p = parse_container(&bytes, 8).unwrap();
        assert_eq!(p.get_index(4095), vals[4095]);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_container(&[], 8), Err(WireError::Truncated));
        assert_eq!(parse_container(&[4, 1, 9], 8), Err(WireError::Truncated));
        assert_eq!(parse_container(&[4, 0], 8), Err(WireError::BadLength));
        assert_eq!(parse_container(&[65], 8), Err(WireError::Section(SectionError::BadBits)));
        assert_eq!(parse_container(&[255], 8), Err(WireError::Section(SectionError::BadBits)));
        assert_eq!(parse_container(&[33], 8), Err(WireError::Section(SectionError::BadBits)));
        let mut bytes = encode_container(&sample(), false);
        bytes.pop();
        assert!(parse_container(&bytes, 8).is_err());
    }
}
