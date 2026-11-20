//! Reading bits, most significant first, from bytes that came off the network (a
//! sequence parameter set, an AAC configuration). Every read is checked: running out of
//! data is an error that names what was being read, never a panic.

use anyhow::{Result, bail};

pub struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    what: &'static str,
}

impl<'a> Bits<'a> {
    /// `what` names the thing being read, for errors: "the AAC configuration".
    pub fn new(data: &'a [u8], what: &'static str) -> Self {
        Self { data, pos: 0, what }
    }

    pub fn bit(&mut self) -> Result<bool> {
        let Some(byte) = self.data.get(self.pos / 8) else {
            bail!("{} ends early", self.what);
        };
        let bit = byte >> (7 - self.pos % 8) & 1;
        self.pos += 1;
        Ok(bit == 1)
    }

    /// The next `n` bits as a number, 32 at most.
    pub fn bits(&mut self, n: u32) -> Result<u32> {
        let mut value = 0u32;
        for _ in 0..n.min(32) {
            value = value << 1 | self.bit()? as u32;
        }
        Ok(value)
    }

    /// Unsigned Exp-Golomb, up to 2^32 - 2 (a longer number is read as that, never
    /// wrapped around).
    pub fn ue(&mut self) -> Result<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                bail!("{} has a number out of range", self.what);
            }
        }
        let value = (1u64 << zeros) - 1 + self.bits(zeros)? as u64;
        Ok(value.min(u32::MAX as u64 - 1) as u32)
    }

    /// Signed Exp-Golomb.
    pub fn se(&mut self) -> Result<i64> {
        let k = self.ue()? as i64;
        Ok(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_and_exp_golomb_numbers_are_read_in_order() {
        // 101, then ue 0 (1), ue 1 (010), ue 2 (011), se -1 (011), padding.
        let mut r = Bits::new(&[0b1011_0100, 0b1101_1000], "the test");
        assert_eq!(r.bits(3).unwrap(), 0b101);
        assert_eq!(r.ue().unwrap(), 0);
        assert_eq!(r.ue().unwrap(), 1);
        assert_eq!(r.ue().unwrap(), 2);
        assert_eq!(r.se().unwrap(), -1);
    }

    #[test]
    fn running_out_names_what_was_read() {
        let mut r = Bits::new(&[0xff], "the test");
        assert_eq!(r.bits(8).unwrap(), 0xff);
        assert_eq!(r.bit().unwrap_err().to_string(), "the test ends early");
        // A run of zeros longer than any number is refused, not looped over.
        let mut r = Bits::new(&[0; 8], "the test");
        assert!(r.ue().is_err());
    }
}
