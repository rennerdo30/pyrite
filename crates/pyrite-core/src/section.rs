//! 16x16x16 paletted block sections.
//!
//! Layout matches the client's packed-long storage: entries never span two
//! longs, each long holds `64 / bits` entries starting at the low bits, and the
//! index of a block is `y * 256 + z * 16 + x`.

/// Global block-state id (the client's registry id).
pub type BlockStateId = u32;

/// Number of blocks in one section.
pub const SECTION_VOLUME: usize = 4096;

/// Index of a block inside a section.
#[inline]
pub const fn block_index(x: u32, y: u32, z: u32) -> usize {
    ((y & 15) * 256 + (z & 15) * 16 + (x & 15)) as usize
}

/// Number of longs needed for `SECTION_VOLUME` entries of `bits` width.
#[inline]
pub const fn packed_len(bits: u32) -> usize {
    if bits == 0 {
        return 0;
    }
    let per_long = (64 / bits) as usize;
    SECTION_VOLUME.div_ceil(per_long)
}

#[inline]
fn mask(bits: u32) -> u64 {
    if bits >= 64 { u64::MAX } else { 1u64.wrapping_shl(bits) - 1 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Storage {
    Uniform(BlockStateId),
    Paletted { bits: u8, palette: Box<[BlockStateId]>, data: Box<[u64]> },
    Direct { bits: u8, data: Box<[u64]> },
}

/// A paletted section owned by Rust, shrunk to exact size with inline uniform
/// storage (zero heap allocation when a section holds a single state).
///
/// `bits == 0` means single-value: `palette[0]` fills the whole section.
/// When `palette` is empty the packed values are global ids (direct mode).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedSection {
    storage: Storage,
}

/// Why a section could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionError {
    BadBits,
    BadDataLen,
    EmptyPalette,
    PaletteIndexOutOfRange,
}

impl PackedSection {
    /// Section filled with one state.
    pub fn single(state: BlockStateId) -> Self {
        Self { storage: Storage::Uniform(state) }
    }

    /// Build from client data. Validates sizes and every palette index.
    pub fn new(bits: u32, palette: &[BlockStateId], data: &[u64]) -> Result<Self, SectionError> {
        if bits > 32 {
            return Err(SectionError::BadBits);
        }
        if bits == 0 {
            return match palette.first() {
                Some(&s) => Ok(Self::single(s)),
                None => Err(SectionError::EmptyPalette),
            };
        }
        Self::from_parts(bits, palette.to_vec(), data.to_vec())
    }

    /// Like [`PackedSection::new`] but takes ownership of the buffers and
    /// shrinks them to exact length.
    pub fn from_parts(bits: u32, palette: Vec<BlockStateId>, data: Vec<u64>) -> Result<Self, SectionError> {
        if bits > 32 {
            return Err(SectionError::BadBits);
        }
        if bits == 0 {
            return match palette.first() {
                Some(&s) => Ok(Self::single(s)),
                None => Err(SectionError::EmptyPalette),
            };
        }
        if data.len() != packed_len(bits) {
            return Err(SectionError::BadDataLen);
        }
        let storage = if palette.is_empty() {
            Storage::Direct { bits: bits as u8, data: data.into_boxed_slice() }
        } else {
            Storage::Paletted {
                bits: bits as u8,
                palette: palette.into_boxed_slice(),
                data: data.into_boxed_slice(),
            }
        };
        let s = Self { storage };
        if let Storage::Paletted { palette, .. } = &s.storage {
            let n = palette.len() as u32;
            if (0..SECTION_VOLUME).any(|i| s.raw(i) >= n) {
                return Err(SectionError::PaletteIndexOutOfRange);
            }
        }
        Ok(s)
    }

    /// Pack a full array of global ids with a minimal palette (test/bench helper).
    pub fn from_states(states: &[BlockStateId; SECTION_VOLUME]) -> Self {
        let mut palette: Vec<BlockStateId> = Vec::new();
        let mut idx = vec![0u32; SECTION_VOLUME];
        for (i, &s) in states.iter().enumerate() {
            idx[i] = match palette.iter().position(|&p| p == s) {
                Some(p) => p as u32,
                None => {
                    palette.push(s);
                    (palette.len() - 1) as u32
                }
            };
        }
        if palette.len() == 1 {
            return Self::single(palette[0]);
        }
        let bits = (32 - (palette.len() as u32 - 1).leading_zeros()).max(4);
        let data = pack(bits, &idx);
        Self {
            storage: Storage::Paletted {
                bits: bits as u8,
                palette: palette.into_boxed_slice(),
                data: data.into_boxed_slice(),
            },
        }
    }

    /// Raw stored value at a block index: a palette index, or a global id in
    /// direct mode. Must not be called on single-value sections.
    #[inline]
    pub(crate) fn raw(&self, i: usize) -> u32 {
        let (bits, data) = match &self.storage {
            Storage::Uniform(_) => return 0,
            Storage::Paletted { bits, data, .. } => (*bits as u32, data),
            Storage::Direct { bits, data } => (*bits as u32, data),
        };
        let per_long = (64 / bits) as usize;
        let word = data[i / per_long];
        let shift = (i % per_long) as u32 * bits;
        (word.wrapping_shr(shift) & mask(bits)) as u32
    }

    /// State at a block index.
    #[inline]
    pub fn get_index(&self, i: usize) -> BlockStateId {
        match &self.storage {
            Storage::Uniform(s) => *s,
            Storage::Paletted { bits, palette, data } => {
                let b = *bits as u32;
                let per_long = (64 / b) as usize;
                let word = data[i / per_long];
                let shift = (i % per_long) as u32 * b;
                let idx = (word.wrapping_shr(shift) & mask(b)) as usize;
                palette[idx]
            }
            Storage::Direct { bits, data } => {
                let b = *bits as u32;
                let per_long = (64 / b) as usize;
                let word = data[i / per_long];
                let shift = (i % per_long) as u32 * b;
                (word.wrapping_shr(shift) & mask(b)) as u32
            }
        }
    }

    /// State at local coordinates.
    #[inline]
    pub fn get(&self, x: u32, y: u32, z: u32) -> BlockStateId {
        self.get_index(block_index(x, y, z))
    }

    /// True if the entire section holds a single state.
    #[inline]
    pub fn is_uniform(&self) -> bool {
        matches!(self.storage, Storage::Uniform(_))
    }

    /// The single state if this section is uniform, else `None`.
    #[inline]
    pub fn uniform_state(&self) -> Option<BlockStateId> {
        match self.storage {
            Storage::Uniform(s) => Some(s),
            _ => None,
        }
    }

    /// Unpacks all 4096 block states into `out` without per-block division.
    pub fn unpack_all(&self, out: &mut [BlockStateId; SECTION_VOLUME]) {
        match &self.storage {
            Storage::Uniform(s) => out.fill(*s),
            Storage::Paletted { bits, palette, data } => {
                let b = *bits as u32;
                let per_long = (64 / b) as usize;
                let m = mask(b);
                let mut i = 0usize;
                for &word in data.iter() {
                    let mut w = word;
                    let end = (i + per_long).min(SECTION_VOLUME);
                    while i < end {
                        out[i] = palette[(w & m) as usize];
                        w = w.wrapping_shr(b);
                        i += 1;
                    }
                }
            }
            Storage::Direct { bits, data } => {
                let b = *bits as u32;
                let per_long = (64 / b) as usize;
                let m = mask(b);
                let mut i = 0usize;
                for &word in data.iter() {
                    let mut w = word;
                    let end = (i + per_long).min(SECTION_VOLUME);
                    while i < end {
                        out[i] = (w & m) as BlockStateId;
                        w = w.wrapping_shr(b);
                        i += 1;
                    }
                }
            }
        }
    }

    pub fn bits(&self) -> u32 {
        match &self.storage {
            Storage::Uniform(_) => 0,
            Storage::Paletted { bits, .. } | Storage::Direct { bits, .. } => *bits as u32,
        }
    }

    pub fn palette(&self) -> &[BlockStateId] {
        match &self.storage {
            Storage::Uniform(s) => std::slice::from_ref(s),
            Storage::Paletted { palette, .. } => palette,
            Storage::Direct { .. } => &[],
        }
    }

    pub fn data(&self) -> &[u64] {
        match &self.storage {
            Storage::Uniform(_) => &[],
            Storage::Paletted { data, .. } | Storage::Direct { data, .. } => data,
        }
    }

    /// Heap bytes held directly by this section's palette and packed longs.
    pub fn heap_bytes(&self) -> usize {
        match &self.storage {
            Storage::Uniform(_) => 0,
            Storage::Paletted { palette, data, .. } => palette.len() * 4 + data.len() * 8,
            Storage::Direct { data, .. } => data.len() * 8,
        }
    }
}

/// Pack values into the client long layout.
pub fn pack(bits: u32, values: &[u32]) -> Vec<u64> {
    let per_long = (64 / bits) as usize;
    let mut out = vec![0u64; packed_len(bits)];
    for (i, &v) in values.iter().enumerate() {
        out[i / per_long] |= (v as u64).wrapping_shl((i % per_long) as u32 * bits);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern() -> Box<[BlockStateId; SECTION_VOLUME]> {
        let mut s = Box::new([0u32; SECTION_VOLUME]);
        for (i, v) in s.iter_mut().enumerate() {
            *v = ((i * 7919) % 37) as u32 + 1;
        }
        s
    }

    #[test]
    fn packed_len_matches_client() {
        assert_eq!(packed_len(4), 256);
        assert_eq!(packed_len(5), 342); // 12 per long, last long partial
        assert_eq!(packed_len(15), 1024);
    }

    #[test]
    fn round_trip_palette() {
        let states = pattern();
        let s = PackedSection::from_states(&states);
        assert_eq!(s.bits(), 6);
        for i in 0..SECTION_VOLUME {
            assert_eq!(s.get_index(i), states[i]);
        }
        let again = PackedSection::new(s.bits(), s.palette(), s.data()).unwrap();
        assert_eq!(again, s);
    }

    #[test]
    fn direct_mode() {
        let vals: Vec<u32> = (0..SECTION_VOLUME as u32).map(|i| i * 3 % 20000).collect();
        let s = PackedSection::new(15, &[], &pack(15, &vals)).unwrap();
        assert_eq!(s.get(5, 9, 3), vals[block_index(5, 9, 3)]);
    }

    #[test]
    fn single_and_errors() {
        let u = PackedSection::new(0, &[42], &[]).unwrap();
        assert_eq!(u.get(1, 2, 3), 42);
        assert!(u.is_uniform());
        assert_eq!(u.uniform_state(), Some(42));
        assert_eq!(u.heap_bytes(), 0);
        assert_eq!(PackedSection::new(0, &[], &[]), Err(SectionError::EmptyPalette));
        assert_eq!(PackedSection::new(4, &[1], &[0; 10]), Err(SectionError::BadDataLen));
        let bad = pack(4, &[3; SECTION_VOLUME]);
        assert_eq!(PackedSection::new(4, &[1, 2], &bad), Err(SectionError::PaletteIndexOutOfRange));
    }

    #[test]
    fn unpack_all_matches_get_index() {
        let mut buf = Box::new([0u32; SECTION_VOLUME]);

        // Uniform
        let u = PackedSection::single(77);
        u.unpack_all(&mut buf);
        assert!(buf.iter().all(|&v| v == 77));

        // 4-bit, 5-bit (non-power-of-two, partial last long), 6-bit paletted
        for count in [12u32, 24u32, 37u32] {
            let mut states = Box::new([0u32; SECTION_VOLUME]);
            for (i, v) in states.iter_mut().enumerate() {
                *v = ((i * 7919) % count as usize) as u32 + 1;
            }
            let s = PackedSection::from_states(&states);
            s.unpack_all(&mut buf);
            assert_eq!(*buf, *states);
        }

        // Direct 15-bit
        let vals: Vec<u32> = (0..SECTION_VOLUME as u32).map(|i| i * 3 % 20000).collect();
        let d = PackedSection::new(15, &[], &pack(15, &vals)).unwrap();
        d.unpack_all(&mut buf);
        assert_eq!(&buf[..], &vals[..]);
    }

    /// Fixture: one long holding indices 0..16 at 4 bits, as the client writes it.
    #[test]
    fn client_bit_order_fixture() {
        let mut data = vec![0u64; 256];
        data[0] = 0xFEDC_BA98_7654_3210;
        let palette: Vec<u32> = (100..116).collect();
        let s = PackedSection::new(4, &palette, &data).unwrap();
        for x in 0..16 {
            assert_eq!(s.get(x, 0, 0), 100 + x);
        }
        assert_eq!(s.get(0, 0, 1), 100);
    }
}
