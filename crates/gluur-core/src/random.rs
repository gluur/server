//! Numbers for tests that try much bad input. The same start gives the same numbers, so a failure can be repeated.

/// xorshift64*
pub struct Random(u64);

impl Random {
    pub fn new(start: u64) -> Self {
        Random(start.max(1))
    }

    pub fn number(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// From 0 to `n` - 1.
    pub fn below(&mut self, n: u64) -> u64 {
        (self.number() >> 32) % n
    }

    pub fn bytes(&mut self, most: u64) -> Vec<u8> {
        (0..self.below(most + 1))
            .map(|_| (self.number() >> 56) as u8)
            .collect()
    }

    /// Bytes that are nearly a good message: a known kind, small numbers, about the right length. Fully random ones hardly ever
    /// get past the first check.
    pub fn nearly(&mut self, kinds: u64, most: u64) -> Vec<u8> {
        let mut b = self.bytes(most);
        for x in &mut b {
            match self.below(4) {
                0 => *x = 0,
                1 => *x &= 0x0f,
                _ => {}
            }
        }
        if let Some(first) = b.first_mut() {
            *first = self.below(kinds + 2) as u8;
        }
        b
    }
}
