//! Music, voices, sounds, pictures and movies.
//!
//! ADX: u16 0x8000, u16 where the data is - 4, u8 3, u8 18 (bytes a block), u8 4 (bits), u8 channels, u32 rate, u32 samples, u16 cut
//! frequency, u8 version, u8 flags (all big-endian). A block: u16 scale, 32 four-bit samples; the channels take turns.
//!
//! Sound banks are Sony's: block 0 the header, whose "Vagi" part (at the u32 at +0x30 of the file) lists the sounds as u32
//! offset, u16 rate, u8 loops, u8; block 1 their PS-ADPCM.
use crate::archive::{Disc, u16_at, u32_at};
#[cfg(feature = "cli")]
use crate::models::FIGHTERS;
use crate::rw;
use crate::texture;
use anyhow::{Context, Result, ensure};
use ok_converter_common::io::Vfs;
use serde_json::{Value, json};
use std::collections::HashMap;
#[cfg(feature = "cli")]
use std::num::{NonZeroU8, NonZeroU32};
use std::sync::Mutex;

pub struct Pcm {
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
    /// First sample and the one after the last of the part that repeats.
    pub repeat: Option<(usize, usize)>,
}

pub fn adx(d: &[u8]) -> Result<Pcm> {
    let be32 = |o: usize| u32_at(d, o).map(u32::swap_bytes);
    let be16 = |o: usize| u16_at(d, o).map(u16::swap_bytes);
    ensure!(d.starts_with(&[0x80, 0]) && d.get(4..7) == Some(&[3, 18, 4]), "not ADX");
    let (from, n) = (be16(2)? as usize + 4, d[7] as usize);
    let (rate, samples, cut, version, flags) = (be32(8)?, be32(12)? as usize, be16(16)?, d[18], d[19]);
    ensure!((1..=2).contains(&n) && matches!(version, 3 | 4) && flags & 8 == 0, "ADX of a kind not known here");
    ensure!(d.get(from.wrapping_sub(6)..from) == Some(b"(c)CRI"), "ADX header is damaged");
    let (a, b) = (
        std::f64::consts::SQRT_2 - (std::f64::consts::TAU * cut as f64 / rate as f64).cos(),
        std::f64::consts::SQRT_2 - 1.0,
    );
    let c = (a - ((a + b) * (a - b)).max(0.0).sqrt()) / b;
    let (k1, k2) = ((c * 8192.0) as i32, (c * c * -4096.0) as i32);
    let mut channels = vec![Vec::with_capacity(samples + 32); n];
    let mut last = [[0i32; 2]; 2];
    for (i, f) in d[from..].as_chunks::<18>().0.iter().enumerate().take(samples.div_ceil(32) * n) {
        let (ch, scale) = (i % n, u16::from_be_bytes([f[0], f[1]]));
        if scale & 0x8000 != 0 {
            break; // the end mark
        }
        for v in f[2..].iter().flat_map(|b| [*b as i8 >> 4, (*b << 4) as i8 >> 4]) {
            let [h1, h2] = last[ch];
            let s = (v as i32 * (scale as i32 + 1) + ((k1 * h1 + k2 * h2) >> 12)).clamp(-32768, 32767);
            last[ch] = [s, h1];
            channels[ch].push(s as f32 / 32768.0);
        }
    }
    let have = channels.iter().map(Vec::len).min().unwrap_or(0).min(samples);
    channels.iter_mut().for_each(|c| c.truncate(have));
    // version 3 keeps its loop at +0x14, version 4 at +0x20: u32 on, u32 first sample, u32, u32 last sample
    let l = if version == 3 { 0x18 } else { 0x24 };
    let mut repeat = None;
    if from >= l + 26 && be32(l)? == 1 {
        repeat = Some((be32(l + 4)? as usize, be32(l + 12)? as usize)).filter(|r| r.0 < r.1 && r.1 <= have);
    }
    Ok(Pcm { rate, channels, repeat })
}

/// 16-byte frames: shift and filter, flags (bit 0: the last), 28 four-bit samples.
fn spu(d: &[u8]) -> Vec<f32> {
    const F: [[i32; 2]; 5] = [[0, 0], [60, 0], [115, -52], [98, -55], [122, -60]];
    let (mut out, mut last) = (Vec::new(), [0i32; 2]);
    for f in d.as_chunks::<16>().0 {
        if f[1] == 7 {
            break; // the silent frame after the end
        }
        let (shift, k) = ((f[0] & 15).min(12), F[(f[0] >> 4).min(4) as usize]);
        for n in f[2..].iter().flat_map(|b| [b & 15, b >> 4]) {
            let s = ((n as i16) << 12) as i32 >> shift;
            let v = (s + ((last[0] * k[0] + last[1] * k[1]) >> 6)).clamp(-32768, 32767);
            last = [v, last[0]];
            out.push(v as f32 / 32768.0);
        }
        if f[1] & 1 != 0 {
            break;
        }
    }
    out
}

#[cfg(feature = "cli")]
/// Writes Ogg Vorbis; the length in seconds.
fn ogg(out: &dyn Vfs, file: &str, p: &Pcm, title: &str) -> Result<f32> {
    let n = p.channels[0].len();
    ensure!(n > 0, "no sound");
    let mut b = vorbis_rs::VorbisEncoderBuilder::new(
        NonZeroU32::new(p.rate).context("rate 0")?,
        NonZeroU8::new(p.channels.len() as u8).context("no channels")?,
        Vec::new(),
    )?;
    let mut tags = vec![("TITLE", title.to_string())];
    if let Some((a, b)) = p.repeat {
        tags.extend([("LOOPSTART", a.to_string()), ("LOOPLENGTH", (b - a).to_string())]);
    }
    b.comment_tags(tags.iter().map(|(k, v)| (*k, v.as_str())))?;
    let mut e = b.build()?;
    for at in (0..n).step_by(4096) {
        e.encode_audio_block(p.channels.iter().map(|c| &c[at..(at + 4096).min(n)]).collect::<Vec<_>>())?;
    }
    out.write(file, &e.finish()?)?;
    Ok(n as f32 / p.rate as f32)
}

#[cfg(feature = "cli")]
pub fn music(disc: &Disc, file: &str, out: &dyn Vfs) -> Result<Value> {
    let p = adx(&disc.read("BGM_J", file)?)?;
    let id = file.trim_end_matches(".adx");
    let path = format!("music/{id}.ogg");
    let mut info = json!({"name": id.trim_start_matches("KOFMI2_").replace('_', " "), "file": path});
    info["seconds"] = json!(ogg(out, &path, &p, id)?);
    if let Some((a, b)) = p.repeat {
        info["loop"] = json!([a as f32 / p.rate as f32, b as f32 / p.rate as f32]);
    }
    Ok(info)
}

#[cfg(feature = "cli")]
fn fighter(hex: &str) -> Option<&'static str> {
    FIGHTERS.get(usize::from_str_radix(hex, 16).ok()?).copied()
}

#[cfg(feature = "cli")]
pub fn voice(disc: &Disc, language: &str, file: &str, out: &dyn Vfs) -> Result<Value> {
    let p = adx(&disc.read(&format!("VOICE_{language}"), file)?)?;
    let id = file.trim_end_matches(".adx");
    let path = format!("voices/{}/{id}.ogg", language.to_lowercase());
    let seconds = ogg(out, &path, &p, id)?;
    let who = id.strip_prefix('P').and_then(|s| fighter(s.get(..2)?)).unwrap_or("Announcer");
    Ok(json!({"who": who, "name": id, "language": language, "file": path, "seconds": seconds}))
}

/// The sounds of a bank of ALL.AFS ("se_...") by their numbers; empty places are left out.
pub fn bank_sounds(disc: &Disc, file: &str) -> Result<Vec<(usize, Pcm)>> {
    let blocks = disc.pak("ALL", file)?.blocks;
    let (h, body) = (blocks.get(&0).context("no header")?, blocks.get(&1).context("no sounds")?);
    ensure!(h.starts_with(b"IECSsreV"), "not a sound bank");
    let list = u32_at(h, 0x30)? as usize;
    ensure!(h.get(list..list + 8) == Some(b"IECSigaV"), "the bank has no list of sounds");
    let mut sounds = Vec::new();
    for i in 0..=u32_at(h, list + 12)? as usize {
        let o = u32_at(h, list + 16 + 4 * i)?;
        if o == u32::MAX {
            continue;
        }
        let o = list + o as usize;
        let (at, rate) = (u32_at(h, o)? as usize, u16_at(h, o + 4)? as u32);
        let samples = spu(body.get(at..).context("sound outside its bank")?);
        if samples.len() > 28 {
            sounds.push((i, Pcm { rate, channels: vec![samples], repeat: None }));
        }
    }
    Ok(sounds)
}

/// A bank of ALL.AFS: one Ogg for each sound.
#[cfg(feature = "cli")]
pub fn bank(disc: &Disc, file: &str, out: &dyn Vfs) -> Result<Value> {
    let id = file.trim_end_matches(".pak");
    let mut sounds = Vec::new();
    for (i, p) in bank_sounds(disc, file)? {
        let path = format!("sounds/{id}/{i:03}.ogg");
        sounds.push(json!({"file": path, "seconds": ogg(out, &path, &p, &format!("{id} {i}"))?}));
    }
    let language = if id.ends_with("_u") {
        " (English)"
    } else if id.ends_with("_j") {
        " (Japanese)"
    } else {
        ""
    };
    let key = id.trim_start_matches("se_");
    let (kind, name) = match key.strip_prefix("pl").and_then(|k| Some((fighter(k.get(..2)?)?, k.get(2..4)?))) {
        Some((_, "ca")) => ("Fighters", "Candy Diamond".to_string()),
        Some((f, _)) => ("Fighters", f.to_string()),
        None if key.starts_with("st") => ("Arenas", format!("Arena {}", &key[2..])),
        None => ("Common", if key.starts_with("mg") { "Minigames".into() } else { "Common".into() }),
    };
    Ok(json!({"kind": kind, "name": format!("{name}{language}"), "files": sounds}))
}

/// Pictures written already, by their bytes: the languages share most of the menus.
pub type Written = Mutex<HashMap<Vec<u8>, String>>;

/// The pictures of a file of ALL.AFS and where the sprites on them are.
pub fn sheet(disc: &Disc, file: &str, out: &dyn Vfs, written: &Written) -> Result<Option<Value>> {
    let (id, kind_of) = file.split_once('.').context("no extension")?;
    let blocks = if kind_of == "txd" { [(0, disc.read("ALL", file)?)].into() } else { disc.pak("ALL", file)?.blocks };
    let (mut files, mut sprites) = (Vec::new(), Vec::new());
    for (i, b) in &blocks {
        if b.starts_with(b"UVDB") {
            sprites.extend(texture::sprites(b)?);
        }
        if rw::kind(b) != 0x16 {
            continue;
        }
        for (k, p) in texture::dictionary(b).with_context(|| format!("block {i}"))?.iter().enumerate() {
            let png = p.png()?;
            let mut done = written.lock().map_err(|_| anyhow::anyhow!("list of pictures lost"))?;
            let path = done.entry(png.clone()).or_insert_with(|| {
                format!("pictures/{id}/{i:02}_{k:02}_{}.png", p.name.replace(|c: char| !c.is_ascii_alphanumeric(), "_"))
            });
            let path = path.clone();
            drop(done);
            if !out.exists(&path) {
                out.write(&path, &png)?;
            }
            files.push(json!({"file": path, "name": p.name, "width": p.width, "height": p.height}));
        }
    }
    if files.is_empty() {
        return Ok(None);
    }
    let kind = match id {
        _ if id.starts_with("load") => "Loading screens",
        _ if id.starts_with("menu_g") => "In the fight",
        _ if id.starts_with("menu_o_secret") => "Secrets",
        _ if id.starts_with("menu_o_story") => "Story",
        _ if id.starts_with("menu") => "Menus",
        _ if id.starts_with("net") => "Network play",
        _ if id.starts_with("font") => "Fonts",
        _ if id.starts_with("ef") || id.starts_with("def") => "Effects",
        _ => "Other",
    };
    Ok(Some(json!({"kind": kind, "name": id, "files": files, "sprites": sprites})))
}

#[cfg(feature = "cli")]
pub const MOVIES: [(&str, &str); 3] =
    [("KOF_OP.SFD", "Opening"), ("STAFF.SFD", "Staff roll"), ("IGN_LOGO.SFD", "Publisher's logo")];

#[cfg(feature = "cli")]
/// CRI Sofdec is an MPEG stream with ADX sound: ffmpeg reads it as it is.
pub fn movie(disc: &Disc, n: usize, dir: &std::path::Path) -> Result<Value> {
    let (file, name) = MOVIES[n];
    let path = format!("movies/{}.mp4", file.trim_end_matches(".SFD").to_lowercase());
    let (to, raw) = (dir.join(&path), dir.join(format!("{file}.tmp")));
    std::fs::create_dir_all(dir.join("movies"))?;
    std::fs::write(&raw, disc.file(file)?)?;
    let mut ff = std::process::Command::new("ffmpeg");
    ff.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "mpeg", "-i"]).arg(&raw);
    ff.args(["-c:v", "libx264", "-preset", "fast", "-crf", "19", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k"]);
    let r = ff.args(["-movflags", "+faststart"]).arg(&to).output();
    std::fs::remove_file(&raw)?;
    let r = r.context("ffmpeg is needed for the movies (brew install ffmpeg)")?;
    if !r.status.success() {
        anyhow::bail!("ffmpeg: {}", String::from_utf8_lossy(&r.stderr));
    }
    Ok(json!({"name": name, "file": path}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adx_blocks() {
        let mut d = vec![0x80, 0, 0, 0x24, 3, 18, 4, 1];
        d.extend(48000u32.to_be_bytes());
        d.extend(3u32.to_be_bytes());
        d.extend([0x01, 0xf4, 3, 0]);
        d.resize(0x22, 0);
        d.extend(b"(c)CRI");
        d.extend([0, 9, 0x1f, 0x10]); // scale 10: 1, -1, 1
        d.resize(0x28 + 18, 0);
        let p = adx(&d).unwrap();
        assert_eq!(p.channels[0].iter().map(|v| (v * 32768.0) as i32).collect::<Vec<_>>(), [10, 8, 16]);
        d[18] = 9;
        assert!(adx(&d).is_err());
    }

    #[test]
    fn spu_frames() {
        let mut d = vec![8u8, 1];
        d.extend([0xf1; 14]);
        d.extend([0x1c; 16]);
        let s = spu(&d);
        assert_eq!((s.len(), s[0] * 32768.0, s[1] * 32768.0), (28, 16.0, -16.0)); // stops at the end flag
    }
}
