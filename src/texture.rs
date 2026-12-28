//! Pictures: RenderWare texture dictionaries of PS2-native rasters, and UVDB, the game's lists of where on a picture each
//! sprite is.
//!
//! A raster: a struct of u32 width, height, depth, format, the GS registers, and at +0x30 the size of the pixels and at +0x34
//! of the palette, both with a 0x50-byte GIF packet header, whose TRXREG (+0x20) is the size of the upload. Pixels of 8 bits
//! are uploaded as 32-bit ones and those of 4 bits as 16-bit ones, which leaves them scrambled inside each 256-byte block.
use crate::archive::{f32_at, text, u16_at, u32_at};
use crate::rw::chunks;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Picture {
    pub name: String,
    pub width: usize,
    pub height: usize,
    /// Alpha 255 is opaque (the PS2's 128).
    pub rgba: Vec<[u8; 4]>,
}

/// Where each 16-bit pixel of a 16 x 2 column is, and each 4-bit one of the first two rows of a 32 x 4 column.
const COLUMN16: [usize; 8] = [0, 2, 8, 10, 16, 18, 24, 26];

/// The byte (8-bit) or nibble (4-bit) inside a block's 64-byte column of the pixel at (x, y): the GS's own layouts. The
/// second half of a column has its two halves of 8 pixels swapped; odd columns begin with that.
fn in_column(x: usize, y: usize, column: usize, four: bool) -> usize {
    let swap = ((y >> 1) + column) & 1;
    let x = x ^ (swap * 4);
    if four {
        // eight pixels in a row are 8 nibbles apart: 0 8 32 40 64 72 96 104, the next eight start 2 later
        [0, 8, 32, 40, 64, 72, 96, 104][x & 7] + (x >> 3) * 2 + (y & 1) * 16 + (y >> 1)
    } else {
        [0, 4, 16, 20, 32, 36, 48, 52][x & 7] + (x >> 3) * 2 + (y & 1) * 8 + (y >> 1)
    }
}

/// Undoes the scrambling. `src` is rows of the upload; a pixel per output byte.
fn unscramble(src: &[u8], w: usize, h: usize, four: bool) -> Vec<u8> {
    // a block is 16 x 16 pixels of 8 bits (8 x 8 of 32), or 32 x 16 of 4 bits (16 x 8 of 16)
    let block_w = if four { 32 } else { 16 };
    let row = if four { w } else { 2 * w }; // bytes in a row of the upload
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (bx, by, column) = (x / block_w, y / 16, y % 16 / 4);
            let at = in_column(x % block_w, y % 4, column, four);
            let (byte, high) = if four { (at / 2, at & 1) } else { (at, 0) };
            // that byte's place in the upload's own layout of the column
            let (line, along) = if four {
                let half = byte / 2; // which 16-bit pixel
                let (line, i) = (half >> 2 & 1, half & !4);
                let along = if i & 1 == 0 {
                    COLUMN16.iter().position(|&c| c == i).unwrap_or(0)
                } else {
                    8 + COLUMN16.iter().position(|&c| c == i - 1).unwrap_or(0)
                };
                (line, along * 2 + byte % 2)
            } else {
                let word = byte / 4; // which 32-bit pixel: 0 1 4 5 8 9 12 13 above 2 3 6 7 10 11 14 15
                (word >> 1 & 1, ((word >> 2) * 2 + (word & 1)) * 4 + byte % 4)
            };
            let v = src.get((by * 8 + column * 2 + line) * row + bx * 32 + along).copied().unwrap_or(0);
            out.push(if four { v >> (4 * high) & 15 } else { v });
        }
    }
    out
}

fn color([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    [r, g, b, (a as usize * 255 / 128).min(255) as u8]
}

/// The pictures of a texture dictionary (chunk 0x16).
pub fn dictionary(d: &[u8]) -> Result<Vec<Picture>> {
    let c = *chunks(d, 0, d.len()).first().context("no chunk")?;
    ensure!(c.0 == 0x16, "not a texture dictionary");
    chunks(d, c.1, c.1 + c.2)
        .into_iter()
        .filter(|t| t.0 == 0x15)
        .map(|t| {
            let p = chunks(d, t.1, t.1 + t.2);
            let name = p.get(1).map(|n| text(&d[n.1..n.1 + n.2]).to_lowercase()).context("texture without a name")?;
            raster(d, p.get(3).context("texture without a raster")?)
                .map(|(width, height, rgba)| Picture { name: name.clone(), width, height, rgba })
                .with_context(|| name.clone())
        })
        .collect()
}

fn raster(d: &[u8], r: &(u32, usize, usize)) -> Result<(usize, usize, Vec<[u8; 4]>)> {
    let p = chunks(d, r.1, r.1 + r.2);
    let [head, body] = p[..] else { anyhow::bail!("raster of {} parts", p.len()) };
    let at = |i: usize| u32_at(d, head.1 + 4 * i).map(|v| v as usize);
    let (w, h, depth, size) = (at(0)?, at(1)?, at(2)?, at(12)?);
    ensure!((1..=1024).contains(&w) && (1..=1024).contains(&h), "a picture of {w} x {h}");
    let b = &d[body.1..body.1 + body.2];
    let pixels = b.get(0x50..).context("no pixels")?;
    if depth == 32 {
        let px = pixels.as_chunks::<4>().0.get(..w * h).context("pixels are cut short")?;
        return Ok((w, h, px.iter().map(|&c| color(c)).collect()));
    }
    let four = depth == 4;
    ensure!(four || depth == 8, "pixels of {depth} bits");
    ensure!(b.len() >= 0x50 + w * h * depth / 8, "pixels are cut short");
    let index = if u32_at(b, 0x20)? as usize == w {
        // uploaded as they are
        if four { pixels.iter().flat_map(|v| [v & 15, v >> 4]).take(w * h).collect() } else { pixels[..w * h].to_vec() }
    } else {
        unscramble(pixels, w, h, four)
    };
    let palette = b.get(size + 0x50..).context("no palette")?.as_chunks::<4>().0;
    ensure!(palette.len() >= if four { 16 } else { 256 }, "palette of {} colours", palette.len());
    let rgba = index.iter().map(|&i| {
        // of every 32 colours of a large palette, 8..16 and 16..24 change places
        color(palette[if four { i } else { i & 0xe7 | (i & 8) << 1 | (i & 16) >> 1 } as usize])
    });
    Ok((w, h, rgba.collect()))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Alpha {
    Opaque,
    Mask,
    Blend,
}

impl Picture {
    pub fn alpha(&self) -> Alpha {
        let clear = self.rgba.iter().filter(|c| c[3] < 250).count();
        let between = self.rgba.iter().filter(|c| (24..232).contains(&c[3])).count();
        if clear == 0 {
            Alpha::Opaque
        } else if between * 12 > self.rgba.len() {
            Alpha::Blend
        } else {
            Alpha::Mask
        }
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        let mut palette = self.rgba.clone();
        palette.sort_unstable_by_key(|c| (c[3], *c)); // see-through colours first, so that tRNS is short
        palette.dedup();
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
        e.set_depth(png::BitDepth::Eight);
        if palette.len() <= 256 {
            e.set_color(png::ColorType::Indexed);
            e.set_palette(palette.iter().flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<_>>());
            let clear = palette.iter().take_while(|c| c[3] < 255).count();
            if clear > 0 {
                e.set_trns(palette[..clear].iter().map(|c| c[3]).collect::<Vec<_>>());
            }
            let index: Vec<u8> = self
                .rgba
                .iter()
                .map(|c| palette.binary_search_by_key(&(c[3], *c), |c| (c[3], *c)).unwrap_or(0) as u8)
                .collect();
            e.write_header()?.write_image_data(&index)?;
        } else {
            e.set_color(png::ColorType::Rgba);
            e.write_header()?.write_image_data(self.rgba.as_flattened())?;
        }
        Ok(out)
    }
}

/// UVDB: "UVDB", u32 date, u32 size, u32 count, u32 offsets. An entry: the picture's name (16 bytes), u16, u16 count, u32,
/// u32 where the rectangles are from the entry's start; a rectangle is f32 left, top, width, height, in parts of the picture.
pub fn sprites(d: &[u8]) -> Result<Vec<Value>> {
    ensure!(d.starts_with(b"UVDB"), "not a UVDB");
    let n = u32_at(d, 12)? as usize;
    ensure!(n < 4096, "too many sprites");
    // an offset of 0 is an entry that is not used
    let at = (0..n).map(|i| Ok(u32_at(d, 16 + 4 * i)? as usize)).collect::<Result<Vec<_>>>()?;
    at.into_iter()
        .filter(|&o| o > 0)
        .map(|o| {
            let name = text(d.get(o..o + 16).context("sprite outside its file")?).to_lowercase();
            let (kind, count, from) =
                (u16_at(d, o + 18)?, u16_at(d, o + 20)? as usize, o + u32_at(d, o + 24)? as usize);
            // a cell is x, y, width, height: in pixels (kind 0 has two more numbers) or as parts of the picture
            let size = match kind {
                0 => 12,
                4 => 8,
                13 => 16,
                _ => bail!("sprites of kind {kind}"),
            };
            let rects = (0..count)
                .map(|k| {
                    let at = from + size * k;
                    let mut v = [0.0; 4];
                    for (j, v) in v.iter_mut().enumerate() {
                        *v = if kind != 13 { u16_at(d, at + 2 * j)? as f32 } else { f32_at(d, at + 4 * j)? };
                    }
                    Ok(v)
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"picture": name, "pixels": kind != 13, "rects": rects}))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against the GS manual's own tables: the first row of an even and an odd column.
    #[test]
    fn columns() {
        let row = |y, c, four| (0..16).map(|x| in_column(x, y, c, four)).collect::<Vec<_>>();
        assert_eq!(row(0, 0, false), [0, 4, 16, 20, 32, 36, 48, 52, 2, 6, 18, 22, 34, 38, 50, 54]);
        assert_eq!(row(2, 0, false), [33, 37, 49, 53, 1, 5, 17, 21, 35, 39, 51, 55, 3, 7, 19, 23]);
        assert_eq!(row(0, 0, true), [0, 8, 32, 40, 64, 72, 96, 104, 2, 10, 34, 42, 66, 74, 98, 106]);
        assert_eq!(row(2, 0, true), [65, 73, 97, 105, 1, 9, 33, 41, 67, 75, 99, 107, 3, 11, 35, 43]);
    }

    #[test]
    fn sprite_cells() {
        let mut d = b"UVDB\0\0\0\0\0\0\0\0\x01\0\0\0\x20\0\0\0".to_vec();
        d.resize(0x20, 0);
        d.extend(b"PIC\0\0\0\0\0\0\0\0\0\0\0\0\0\x02\0\x04\0\x01\0\0\0\x1c\0\0\0");
        d.extend([48, 0, 0, 0, 208, 0, 64, 0]);
        assert_eq!(
            sprites(&d).unwrap(),
            [json!({"picture": "pic", "pixels": true, "rects": [[48.0, 0.0, 208.0, 64.0]]})]
        );
        d.pop();
        assert!(sprites(&d).is_err());
    }

    #[test]
    fn every_byte_is_used_once() {
        let src: Vec<u8> = (0..=255).collect();
        let mut out = unscramble(&src, 16, 16, false);
        out.sort_unstable();
        assert_eq!(out, src);
        let four = unscramble(&src, 32, 16, true);
        let mut count = [0; 16];
        four.iter().for_each(|&v| count[v as usize] += 1);
        assert_eq!(count, [32; 16]);
    }
}
