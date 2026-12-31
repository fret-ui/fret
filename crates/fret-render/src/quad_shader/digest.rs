//! Material fingerprints and the streaming digest shared with font hashing.

use std::fmt;

use super::MaterialShaderDigest;

impl MaterialShaderDigest {
    /// Returns the 32 digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Returns the digest as lowercase hexadecimal.
    pub fn to_hex(&self) -> String {
        self.to_string()
    }

    pub(super) fn from_source(
        source: &str,
        vertex: &str,
        fragment: &str,
        extra_groups: u32,
    ) -> Self {
        let mut bytes = b"fret.material.shader.v1\0".to_vec();
        bytes.extend_from_slice(&extra_groups.to_be_bytes());
        let source = source.replace("\r\n", "\n");
        for field in [vertex, fragment, &source] {
            bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
            bytes.extend_from_slice(field.as_bytes());
        }
        Self(sha256(&bytes))
    }
}

impl fmt::Display for MaterialShaderDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}
// FIPS 180-4 SHA-256 for fingerprints in the hostless renderer.
const SHA256_ROUND_CONSTANTS: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub(super) fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(bytes);
    digest.finish()
}

// Stream collection-sized font sources directly from borrowed memory.
pub(crate) struct Sha256 {
    hash: [u32; 8],
    tail: [u8; 64],
    len: u64,
}

impl Sha256 {
    pub(crate) fn new() -> Self {
        Self {
            tail: [0; 64],
            len: 0,
            hash: [
                0x6a09e667_u32,
                0xbb67ae85,
                0x3c6ef372,
                0xa54ff53a,
                0x510e527f,
                0x9b05688c,
                0x1f83d9ab,
                0x5be0cd19,
            ],
        }
    }

    pub(crate) fn update(&mut self, mut bytes: &[u8]) {
        let used = (self.len % 64) as usize;
        self.len = self.len.wrapping_add(bytes.len() as u64);
        if used != 0 {
            let count = (64 - used).min(bytes.len());
            self.tail[used..used + count].copy_from_slice(&bytes[..count]);
            if used + count < 64 {
                return;
            }
            sha256_compress(&mut self.hash, &self.tail);
            bytes = &bytes[count..];
        }
        let (blocks, tail) = bytes.as_chunks::<64>();
        for block in blocks {
            sha256_compress(&mut self.hash, block);
        }
        self.tail[..tail.len()].copy_from_slice(tail);
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        let mut hash = self.hash;
        let tail = &self.tail[..(self.len % 64) as usize];
        let mut last = [0; 64];
        last[..tail.len()].copy_from_slice(tail);
        last[tail.len()] = 0x80;
        if tail.len() >= 56 {
            sha256_compress(&mut hash, &last);
            last = [0; 64];
        }
        last[56..].copy_from_slice(&self.len.wrapping_mul(8).to_be_bytes());
        sha256_compress(&mut hash, &last);

        let mut digest = [0; 32];
        for (output, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(hash) {
            *output = word.to_be_bytes();
        }
        digest
    }
}

fn sha256_compress(hash: &mut [u32; 8], block: &[u8; 64]) {
    let mut words = [0_u32; 64];
    for (word, chunk) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*chunk);
    }
    for i in 16..64 {
        let x = words[i - 15];
        let y = words[i - 2];
        words[i] = words[i - 16]
            .wrapping_add(x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3))
            .wrapping_add(words[i - 7])
            .wrapping_add(y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10));
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *hash;
    for (constant, word) in SHA256_ROUND_CONSTANTS.into_iter().zip(words) {
        let t1 = h
            .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(constant)
            .wrapping_add(word);
        let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
            .wrapping_add((a & b) ^ (a & c) ^ (b & c));
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (state, word) in hash.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *state = state.wrapping_add(word);
    }
}
