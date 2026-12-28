//! The disc: CRI AFS archives of `.pak` files, each a set of numbered blocks.
//!
//! AFS: "AFS\0", u32 count, (u32 offset, u32 size) for each file, then the same for the list of names (0x30 bytes each).
//! PAK: a kind ("PLYM", "MENU"..), u32 id, u32 variant, u32 count, then a u32 offset for each block (0: none). A block is
//! packed (`lz`) or bare; its end is where the next starts.
use crate::lz;
use anyhow::{Context, Result, anyhow, bail, ensure};
use ok_converter_common::disc::Iso;
use ok_converter_common::io::DiscFile;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub struct Disc {
    iso: Mutex<Iso>,
    /// Each archive's files: name, byte offset from the start of the disc file, size.
    afs: BTreeMap<&'static str, Vec<(String, u64, usize)>>,
}

pub const ARCHIVES: [&str; 8] = ["ALL", "BGM_J", "DEMO", "PLAYER", "PSEL", "STAGE", "VOICE_J", "VOICE_U"];

/// `n` bytes from byte `at` of the file at sector `lba`.
fn bytes(iso: &mut Iso, lba: u32, at: u64, n: usize) -> Result<Vec<u8>> {
    let skip = (at % 2048) as usize;
    let mut d = iso.read_file(lba + u32::try_from(at / 2048)?, u32::try_from(skip + n)?)?;
    ensure!(d.len() == skip + n, "the disc image is cut short at sector {lba}");
    d.drain(..skip);
    Ok(d)
}

impl Disc {
    /// `src`: the disc's data track.
    pub fn open(src: &dyn DiscFile) -> Result<Disc> {
        let mut iso = Iso::open(src)?;
        let mut afs = BTreeMap::new();
        for name in ARCHIVES {
            let (lba, _) = iso
                .find(&format!("{name}.AFS"))
                .with_context(|| format!("{} is not King of Fighters: Maximum Impact 2: no {name}.AFS", src.name()))?;
            let head = bytes(&mut iso, lba, 0, 8)?;
            ensure!(head.starts_with(b"AFS\0"), "{name}.AFS is not an AFS archive");
            let n = u32_at(&head, 4)? as usize;
            ensure!(n < 0x10000, "{name}.AFS has too many files");
            let table = bytes(&mut iso, lba, 8, 8 * n + 8)?;
            let names = bytes(&mut iso, lba, u32_at(&table, 8 * n)? as u64, 0x30 * n)?;
            let files = (0..n)
                .map(|i| {
                    let (at, size) = (u32_at(&table, 8 * i)?, u32_at(&table, 8 * i + 4)?);
                    Ok((text(&names[0x30 * i..][..0x20]), lba as u64 * 2048 + at as u64, size as usize))
                })
                .collect::<Result<_>>()?;
            afs.insert(name, files);
        }
        Ok(Disc { iso: Mutex::new(iso), afs })
    }

    pub fn names(&self, afs: &str) -> Vec<&str> {
        self.afs.get(afs).into_iter().flatten().map(|f| f.0.as_str()).collect()
    }

    pub fn read(&self, afs: &str, name: &str) -> Result<Vec<u8>> {
        let (_, at, size) = self
            .afs
            .get(afs)
            .and_then(|a| a.iter().find(|f| f.0 == name))
            .with_context(|| format!("no {name} in {afs}.AFS"))?;
        bytes(&mut *self.iso.lock().map_err(|_| anyhow!("disc reader lost"))?, 0, *at, *size)
    }

    pub fn pak(&self, afs: &str, name: &str) -> Result<Pak> {
        Pak::parse(&self.read(afs, name)?).with_context(|| name.to_string())
    }

    /// A file outside the archives.
    pub fn file(&self, name: &str) -> Result<Vec<u8>> {
        let mut iso = self.iso.lock().map_err(|_| anyhow!("disc reader lost"))?;
        let (lba, size) = iso.find(name).with_context(|| format!("no {name} on the disc"))?;
        iso.read_file(lba, size)
    }
}

pub struct Pak {
    /// The numbered blocks, unpacked; bare ones run on to the next, padding and all.
    pub blocks: BTreeMap<usize, Vec<u8>>,
}

impl Pak {
    pub fn parse(d: &[u8]) -> Result<Pak> {
        let n = u32_at(d, 12)? as usize;
        if !d[..4].iter().all(u8::is_ascii_uppercase) || n > 4096 {
            bail!("not a pak");
        }
        let at = (0..n).map(|i| Ok(u32_at(d, 16 + 4 * i)? as usize)).collect::<Result<Vec<_>>>()?;
        let mut blocks = BTreeMap::new();
        for (i, &o) in at.iter().enumerate().filter(|a| *a.1 != 0) {
            let end = at.iter().copied().filter(|&e| e > o).min().unwrap_or(d.len());
            let b = d.get(o..end).with_context(|| format!("block {i} is outside the file"))?;
            let packed = b.starts_with(b"PK\0") && b.len() > 16;
            blocks.insert(i, if packed { lz::unpack(b).with_context(|| format!("block {i}"))? } else { b.to_vec() });
        }
        Ok(Pak { blocks })
    }
}

pub fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    let b = d.get(o..o + 4).with_context(|| format!("no u32 at {o:#x}"))?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}
pub fn u16_at(d: &[u8], o: usize) -> Result<u16> {
    let b = d.get(o..o + 2).with_context(|| format!("no u16 at {o:#x}"))?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}
pub fn f32_at(d: &[u8], o: usize) -> Result<f32> {
    Ok(f32::from_bits(u32_at(d, o)?))
}

/// The text up to the first NUL. Some names are half-width katakana in Shift-JIS, one byte each.
pub fn text(d: &[u8]) -> String {
    let katakana = |b| char::from_u32(0xff61 + b as u32 - 0xa1).unwrap_or('?');
    d.iter()
        .take_while(|&&b| b != 0)
        .map(|&b| match b {
            0xa1..=0xdf => katakana(b),
            0x80.. => '?',
            _ => b as char,
        })
        .collect()
}
