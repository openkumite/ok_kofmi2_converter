//! The disc's compression. A block is "PK\0\2", u32 unpacked size, 8 bytes of zeros, then a stream whose control bits are read
//! from the top of a byte, a new byte when the last is used up:
//!   1: one byte as it is;
//!   00 ab: copy ab + 2 bytes from (a byte - 256) back;
//!   01: a big-endian u16, 11 bits of (offset - 0x800) and 5 bits of length - 2; length bits 0: a byte of length - 1 follows.
//! "PK\0\0" is the same header with the data stored.
use crate::archive::u32_at;
use anyhow::{Context, Result, bail};

pub fn unpack(d: &[u8]) -> Result<Vec<u8>> {
    let size = u32_at(d, 4)? as usize;
    let s = &d[16.min(d.len())..];
    match &d[..4] {
        b"PK\0\0" => Ok(s.get(..size).context("stored block is cut short")?.to_vec()),
        b"PK\0\x02" => stream(s, size).context("packed block is damaged"),
        _ => bail!("not a packed block"),
    }
}

fn stream(s: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(size.min(1 << 26));
    let mut input = s.iter().copied();
    let (mut flags, mut left) = (0, 0);
    while out.len() < size {
        let mut bit = |input: &mut dyn Iterator<Item = u8>| {
            if left == 0 {
                (flags, left) = (input.next()?, 8);
            }
            left -= 1;
            Some((flags >> left & 1) as usize)
        };
        if bit(&mut input)? == 1 {
            out.push(input.next()?);
            continue;
        }
        let (back, n) = if bit(&mut input)? == 1 {
            let w = u16::from_be_bytes([input.next()?, input.next()?]) as usize;
            (0x800 - (w >> 5), if w & 31 == 0 { input.next()? as usize + 1 } else { (w & 31) + 2 })
        } else {
            let n = bit(&mut input)? * 2 + bit(&mut input)? + 2;
            (256 - input.next()? as usize, n)
        };
        let from = out.len().checked_sub(back)?;
        for i in from..from + n {
            out.push(out[i]);
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_token() {
        // 1 'a', 1 'b', 00 01 back 2 (3 bytes) | 01 back 5, 4 bytes, 01 back 1, 6 bytes by the long form, 1 'c'
        let d = [b"PK\0\x02".as_slice(), &16u32.to_le_bytes(), &[0; 8]].concat();
        let s = [0b1100_0101, b'a', b'b', 254, 0xff, 0x62, 0b0110_0000, 0xff, 0xe0, 5, b'c'];
        assert_eq!(unpack(&[d.clone(), s.to_vec()].concat()).unwrap(), b"ababaababbbbbbbc");
        assert!(unpack(&[d, s[..5].to_vec()].concat()).is_err());
    }
}
