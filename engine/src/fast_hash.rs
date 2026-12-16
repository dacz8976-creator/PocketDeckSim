//! A fast hasher for the engine's read-only lookup tables (effect text to mechanic, printed id to
//! `CardId`). The standard library's default, SipHash, resists hash flooding, which tables built
//! from the card database don't need, and it took a sixth of a km3 game's time. Nothing may depend
//! on these tables' iteration order, as nothing could with the default's random keys.
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

const MULTIPLIER: u64 = 0xf135_7aea_2e62_a9c5;

/// The FxHash construction: add each 8-byte word and multiply.
#[derive(Clone, Copy, Default)]
pub struct FastHasher {
    hash: u64,
}

impl FastHasher {
    #[inline(always)]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.wrapping_add(word)).wrapping_mul(MULTIPLIER);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.add(u64::from_le_bytes(chunk.try_into().expect("an 8-byte chunk")));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut word = [0u8; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word) ^ ((rest.len() as u64) << 56));
        }
    }

    #[inline(always)]
    fn write_u8(&mut self, value: u8) {
        self.add(value as u64);
    }

    #[inline(always)]
    fn write_u16(&mut self, value: u16) {
        self.add(value as u64);
    }

    #[inline(always)]
    fn write_u32(&mut self, value: u32) {
        self.add(value as u64);
    }

    #[inline(always)]
    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    #[inline(always)]
    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }

    #[inline(always)]
    fn finish(&self) -> u64 {
        // The multiply leaves the low bits weak, and the table's index comes from them.
        self.hash.rotate_left(26)
    }
}

/// A `HashMap` with [`FastHasher`]. Make one with `FastMap::default()`.
pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;
