//! From nanokvm-libkvm (MIT, see LICENSE-MIT).
//!
//! MSB-first bit writer for H.264 RBSP data (ITU-T H.264 clauses 7.2 and 9.1).
//!
//! Provides fixed-width fields, unsigned and signed Exp-Golomb codes
//! (`ue(v)` / `se(v)`), byte alignment, RBSP trailing bits and the
//! emulation-prevention step that turns an RBSP into NAL unit payload bytes
//! (clause 7.4.1).

/// Accumulates bits, most significant bit first.
#[derive(Debug, Default, Clone)]
pub struct BitWriter {
    bytes: Vec<u8>,
    /// Pending bits, right-aligned in the low `nbits` bits.
    acc: u64,
    nbits: u32,
}

impl BitWriter {
    pub fn new() -> BitWriter {
        BitWriter::default()
    }

    pub fn with_capacity(cap: usize) -> BitWriter {
        BitWriter {
            bytes: Vec::with_capacity(cap),
            acc: 0,
            nbits: 0,
        }
    }

    /// Number of bits written so far.
    pub fn bit_len(&self) -> usize {
        self.bytes.len() * 8 + self.nbits as usize
    }

    pub fn is_byte_aligned(&self) -> bool {
        self.nbits == 0
    }

    /// `u(n)`: the low `n` bits of `value` (n <= 32).
    pub fn put_bits(&mut self, n: u32, value: u32) {
        debug_assert!(n <= 32);
        if n == 0 {
            return;
        }
        let v = u64::from(value) & ((1u64 << n) - 1);
        self.acc = (self.acc << n) | v;
        self.nbits += n;
        while self.nbits >= 8 {
            self.nbits -= 8;
            self.bytes.push((self.acc >> self.nbits) as u8);
        }
        self.acc &= (1u64 << self.nbits) - 1;
    }

    pub fn put_bit(&mut self, bit: bool) {
        self.put_bits(1, u32::from(bit));
    }

    /// `ue(v)`: unsigned Exp-Golomb code (clause 9.1).
    pub fn put_ue(&mut self, value: u32) {
        let v = u64::from(value) + 1;
        let len = 64 - v.leading_zeros(); // bits in v, >= 1
        let zeros = len - 1;
        // `zeros` leading zero bits, then v in `len` bits.
        if zeros > 0 {
            self.put_bits(zeros, 0);
        }
        // len can be 33 for value == u32::MAX; split in two writes.
        if len > 32 {
            self.put_bits(len - 32, (v >> 32) as u32);
            self.put_bits(32, v as u32);
        } else {
            self.put_bits(len, v as u32);
        }
    }

    /// `se(v)`: signed Exp-Golomb code (clause 9.1.1): 1 -> 1, -1 -> 2, 2 -> 3...
    pub fn put_se(&mut self, value: i32) {
        let mapped = if value > 0 {
            (value as u32) * 2 - 1
        } else {
            (value.unsigned_abs()) * 2
        };
        self.put_ue(mapped);
    }

    /// Pad with zero bits up to the next byte boundary.
    pub fn align_zero(&mut self) {
        if self.nbits > 0 {
            let pad = 8 - self.nbits;
            self.put_bits(pad, 0);
        }
    }

    /// Append whole bytes; the writer must be byte aligned.
    pub fn put_bytes(&mut self, data: &[u8]) {
        debug_assert!(self.is_byte_aligned());
        self.bytes.extend_from_slice(data);
    }

    /// `rbsp_trailing_bits()`: a one bit, then zero bits up to alignment.
    pub fn put_trailing_bits(&mut self) {
        self.put_bit(true);
        self.align_zero();
    }

    /// The finished bytes. The writer must be byte aligned.
    pub fn into_bytes(self) -> Vec<u8> {
        debug_assert!(self.is_byte_aligned());
        self.bytes
    }

}

/// Append `rbsp` to `out` with emulation prevention bytes inserted: inside
/// the payload, any `00 00` followed by a byte `<= 03` becomes `00 00 03 xx`.
pub fn escape_rbsp(rbsp: &[u8], out: &mut Vec<u8>) {
    out.reserve(rbsp.len() + rbsp.len() / 256 + 4);
    let mut zeros = 0u32;
    let mut start = 0;
    for (i, &b) in rbsp.iter().enumerate() {
        if zeros >= 2 && b <= 3 {
            out.extend_from_slice(&rbsp[start..i]);
            out.push(3);
            start = i;
            zeros = 0;
        }
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    out.extend_from_slice(&rbsp[start..]);
}

/// Append one NAL unit to an Annex-B stream: 4-byte start code, header byte
/// (`forbidden_zero_bit | nal_ref_idc | nal_unit_type`), escaped payload.
pub fn write_nal(out: &mut Vec<u8>, nal_ref_idc: u8, nal_unit_type: u8, rbsp: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1, (nal_ref_idc << 5) | nal_unit_type]);
    escape_rbsp(rbsp, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(w: BitWriter) -> String {
        let mut w = w;
        let n = w.bit_len();
        w.align_zero();
        let bytes = w.into_bytes();
        let mut s = String::new();
        for i in 0..n {
            s.push(if bytes[i / 8] & (0x80 >> (i % 8)) != 0 {
                '1'
            } else {
                '0'
            });
        }
        s
    }

    #[test]
    fn ue_codes_match_the_spec_table() {
        // Table 9-2.
        let cases: [(u32, &str); 8] = [
            (0, "1"),
            (1, "010"),
            (2, "011"),
            (3, "00100"),
            (4, "00101"),
            (5, "00110"),
            (6, "00111"),
            (7, "0001000"),
        ];
        for (v, expect) in cases {
            let mut w = BitWriter::new();
            w.put_ue(v);
            assert_eq!(bits(w), expect, "ue({v})");
        }
    }

    #[test]
    fn ue_large_values() {
        let mut w = BitWriter::new();
        w.put_ue(254); // 255 = 8 bits -> 7 zeros + 8 bits
        assert_eq!(bits(w), format!("{}{}", "0".repeat(7), "11111111"));
        let mut w = BitWriter::new();
        w.put_ue(u32::MAX);
        assert_eq!(w.bit_len(), 65);
    }

    #[test]
    fn se_codes_match_the_spec_table() {
        // Table 9-3: k -> codeNum.
        let cases: [(i32, &str); 5] = [
            (0, "1"),
            (1, "010"),
            (-1, "011"),
            (2, "00100"),
            (-2, "00101"),
        ];
        for (v, expect) in cases {
            let mut w = BitWriter::new();
            w.put_se(v);
            assert_eq!(bits(w), expect, "se({v})");
        }
    }

    #[test]
    fn fixed_width_fields_and_alignment() {
        let mut w = BitWriter::new();
        w.put_bits(3, 0b101);
        w.put_bits(8, 0xAB);
        w.put_bit(true);
        assert_eq!(w.bit_len(), 12);
        w.align_zero();
        assert_eq!(w.clone().into_bytes(), &[0b1011_0101, 0b0111_0000]);
    }

    #[test]
    fn trailing_bits() {
        let mut w = BitWriter::new();
        w.put_bits(3, 0b111);
        w.put_trailing_bits();
        assert_eq!(w.into_bytes(), vec![0b1111_0000]);
        let mut w = BitWriter::new();
        w.put_bits(8, 0xff);
        w.put_trailing_bits();
        assert_eq!(w.into_bytes(), vec![0xff, 0x80]);
    }

    #[test]
    fn emulation_prevention() {
        let mut out = Vec::new();
        escape_rbsp(&[0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0, 4, 0, 0], &mut out);
        assert_eq!(
            out,
            vec![0, 0, 3, 0, 0, 3, 1, 0, 0, 3, 2, 0, 0, 3, 3, 0, 0, 4, 0, 0]
        );
        // No zero runs, nothing changes.
        let mut out = Vec::new();
        escape_rbsp(&[1, 0, 2, 0, 3, 0xff, 0], &mut out);
        assert_eq!(out, vec![1, 0, 2, 0, 3, 0xff, 0]);
    }

    #[test]
    fn escaped_nal_never_contains_a_start_code() {
        let rbsp: Vec<u8> = (0..4096u32).map(|i| ((i * 7) % 4) as u8).collect();
        let mut out = Vec::new();
        write_nal(&mut out, 3, 5, &rbsp);
        assert_eq!(&out[..5], &[0, 0, 0, 1, 0x65]);
        for w in out[5..].windows(3) {
            assert!(!(w[0] == 0 && w[1] == 0 && w[2] <= 2), "found {w:?}");
        }
    }
}
