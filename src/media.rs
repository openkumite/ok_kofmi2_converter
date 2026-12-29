//! Music, voices, sounds, pictures and movies.
//!
//! ADX: u16 0x8000, u16 where the data is - 4, u8 3, u8 18 (bytes a block), u8 4 (bits), u8 channels, u32 rate, u32 samples, u16 cut
//! frequency, u8 version, u8 flags (all big-endian). A block: u16 scale, 32 four-bit samples; the channels take turns.
//!
//! Sound banks are Sony's: block 0 the header, whose "Vagi" part (at the u32 at +0x30 of the file) lists the sounds as u32
//! offset, u16 rate, u8 loops, u8; block 1 their PS-ADPCM. What scripts play are the sequences of block 2 (`cues`).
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

/// 16-byte frames: shift and filter, flags (bit 0: the last, bits 0 and 1: go back to the one with bit 2), 28 four-bit samples.
/// The samples, and where the part that repeats begins.
fn spu(d: &[u8]) -> (Vec<f32>, Option<usize>) {
    const F: [[i32; 2]; 5] = [[0, 0], [60, 0], [115, -52], [98, -55], [122, -60]];
    let (mut out, mut last, mut start, mut again) = (Vec::new(), [0i32; 2], 0, false);
    for f in d.as_chunks::<16>().0 {
        if f[1] & 4 != 0 {
            start = out.len();
        }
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
            again = f[1] & 2 != 0;
            break;
        }
    }
    (out, again.then_some(start))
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
        let (samples, start) = spu(body.get(at..).context("sound outside its bank")?);
        if samples.len() > 28 {
            let repeat = start.map(|s| (s, samples.len()));
            sounds.push((i, Pcm { rate, channels: vec![samples], repeat }));
        }
    }
    Ok(sounds)
}

/// The rate of what `cues` mixes.
const MIXED: u32 = 32000;
/// How long a sound that repeats goes on when nothing ends it, in milliseconds.
const HELD: u32 = 1500;

/// One note of a sequence: when it starts, its sound and loudness, when it is let go, and when it starts to fade and for
/// how long. All in milliseconds.
#[derive(Debug, PartialEq)]
struct Note {
    at: u32,
    key: [u8; 2],
    velocity: u8,
    off: Option<u32>,
    fade: Option<(u32, u32)>,
    /// The same of its pitch, and by how many cents.
    slide: Option<(u32, u32, i16)>,
}

/// A sequence: u32 where its events are, u8 volume, u8 pan, u16, u32 size, u32. An event: how many milliseconds after the one
/// before (seven bits a byte, the highest first), then 0x90 program, note, velocity: on; 0xa0 the same: off; 0xb0 program,
/// note, what, how long, to what: 7 is the volume and 12 the pan (a byte), 14 and 15 the pitch (i16, cents); 0xff the end.
fn sequence(d: &[u8]) -> Result<(u8, Vec<Note>)> {
    let volume = *d.get(4).context("a sequence outside its bank")?;
    let (mut at, mut now) = (u32_at(d, 0)? as usize, 0);
    let mut notes: Vec<Note> = Vec::new();
    let next = |at: &mut usize| -> Result<u8> {
        *at += 1;
        d.get(*at - 1).copied().context("a sequence without an end")
    };
    let number = |at: &mut usize| -> Result<u32> {
        let mut v = 0u32;
        loop {
            let b = next(at)?;
            v = v << 7 | u32::from(b & 127);
            if b < 128 {
                return Ok(v);
            }
        }
    };
    loop {
        now += number(&mut at)?;
        let kind = next(&mut at)?;
        if kind == 0xff {
            return Ok((volume, notes));
        }
        let key = [next(&mut at)?, next(&mut at)?];
        let what = next(&mut at)?;
        let open = notes.iter_mut().rev().find(|n| n.key == key && n.off.is_none());
        match kind {
            0x90 => notes.push(Note { at: now, key, velocity: what, off: None, fade: None, slide: None }),
            0xa0 => open.into_iter().for_each(|n| n.off = Some(now)),
            0xb0 => {
                let time = number(&mut at)?;
                match (what, open) {
                    (14 | 15, open) => {
                        let to = i16::from_le_bytes([next(&mut at)?, next(&mut at)?]);
                        open.into_iter().for_each(|n| n.slide = Some((now, time, to)));
                    }
                    (_, open) => {
                        if let (0, 7, Some(n)) = (next(&mut at)?, what, open) {
                            n.fade = Some((now, time));
                        }
                    }
                }
            }
            _ => anyhow::bail!("an event {kind:#x} in a sequence"),
        }
    }
}

/// What the scripts play of a bank: every sequence, by its set and its number there, mixed down.
/// Block 2 lists the sets from +0x50 on, a set its sequences. A program of the header's "Sset" part is a list of notes, 50
/// bytes each: u16 sound, u8, u8 volume, u8 pan, i8 half tones.
pub fn cues(disc: &Disc, file: &str) -> Result<Vec<([u8; 2], Pcm)>> {
    const BASE: usize = 0x30;
    let blocks = disc.pak("ALL", file)?.blocks;
    let (h, d) = (blocks.get(&0).context("no header")?, blocks.get(&2).context("no sequences")?);
    ensure!(d.get(BASE..BASE + 8) == Some(b"IECSqseS"), "not a list of sequences");
    let sounds: HashMap<usize, Pcm> = bank_sounds(disc, file)?.into_iter().collect();
    let programs = u32_at(h, 0x34)? as usize;
    ensure!(h.get(programs..programs + 8) == Some(b"IECSbteS"), "the bank has no programs");
    let voice = |[program, note]: [u8; 2]| -> Result<Option<(&Pcm, f32, f32)>> {
        if u32::from(program) > u32_at(h, programs + 0x14)? {
            return Ok(None);
        }
        let from = u32_at(h, programs + 0x18 + 4 * program as usize)?;
        let Some(p) = (from != u32::MAX).then(|| programs + from as usize).and_then(|o| h.get(o..)) else {
            return Ok(None);
        };
        let start = u32_at(p, 0)? as usize;
        let Some(k) = p.get(5).and_then(|first| note.checked_sub(*first)).filter(|_| p.get(6) >= Some(&note)) else {
            return Ok(None);
        };
        let e = p.get(start + 50 * k as usize..).and_then(|e| e.get(..50)).context("a note outside its program")?;
        let pitch = (f32::from(e[5] as i8) / 12.).exp2();
        Ok(sounds.get(&(u16_at(e, 0)? as usize)).map(|s| (s, f32::from(e[3]) / 127., pitch)))
    };
    let mut out = Vec::new();
    for set in 0..=u32_at(d, BASE + 12)? as usize {
        let from = u32_at(d, 0x50 + 4 * set)?;
        if from == u32::MAX {
            continue;
        }
        let from = BASE + from as usize;
        let list = from + u32_at(d, from + 4)? as usize;
        for n in 0..=u32_at(d, from)? as usize {
            let at = u32_at(d, list + 4 * n)?;
            if at == u32::MAX {
                continue;
            }
            let bytes = d.get(BASE + at as usize..).context("a sequence outside its bank")?;
            let (volume, notes) = sequence(bytes).with_context(|| format!("sequence {n} of set {set}"))?;
            let mut mix: Vec<f32> = Vec::new();
            for note in notes {
                let Some((sound, gain, pitch)) = voice(note.key)? else { continue };
                let gain = gain * f32::from(note.velocity) / 127. * f32::from(volume) / 127.;
                blend(&mut mix, &note, sound, gain, pitch);
            }
            if !mix.is_empty() {
                out.push(([set as u8, n as u8], Pcm { rate: MIXED, channels: vec![mix], repeat: None }));
            }
        }
    }
    Ok(out)
}

/// Adds one note to a mix.
fn blend(mix: &mut Vec<f32>, note: &Note, sound: &Pcm, gain: f32, pitch: f32) {
    let ticks = |ms: u32| ms as usize * MIXED as usize / 1000;
    let samples = &sound.channels[0];
    let step = f64::from(sound.rate) * f64::from(pitch) / f64::from(MIXED);
    let start = ticks(note.at);
    let once = (samples.len() as f64 / step) as usize;
    let faded = note.fade.map(|(at, long)| at + long);
    let last = note.off.or(faded).map(|t| t.saturating_sub(note.at));
    let long = match (sound.repeat, last) {
        (Some(_), t) => ticks(t.unwrap_or(HELD)),
        (None, Some(t)) => ticks(t).min(once),
        (None, None) => once,
    };
    // what is cut off goes quiet softly
    let soft = if long < once || sound.repeat.is_some() { ticks(if last.is_some() { 20 } else { 400 }) } else { 0 };
    mix.resize(mix.len().max(start + long), 0.);
    let mut along = 0f64;
    for (i, out) in mix[start..start + long].iter_mut().enumerate() {
        let mut at = along;
        let bent = note.slide.map_or(1., |(from, time, cents)| {
            let gone = (start + i).saturating_sub(ticks(from)) as f64 / ticks(time).max(1) as f64;
            (f64::from(cents) / 1200. * gone.min(1.)).exp2()
        });
        along += step * bent;
        if let Some((a, b)) = sound.repeat.filter(|r| at >= r.1 as f64 && r.1 > r.0) {
            at = a as f64 + (at - a as f64) % (b - a) as f64;
        }
        let (k, part) = (at as usize, at.fract() as f32);
        let a = samples.get(k).copied().unwrap_or(0.);
        let b = samples.get(k + 1).copied().unwrap_or(a);
        let mut level = ((long - i) as f32 / soft.max(1) as f32).min(1.);
        if let Some((from, time)) = note.fade {
            let gone = (start + i).saturating_sub(ticks(from)) as f32 / ticks(time).max(1) as f32;
            level *= (1. - gone).max(0.);
        }
        *out += (a + (b - a) * part) * gain * level;
    }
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
        let (s, again) = spu(&d);
        assert_eq!((s.len(), s[0] * 32768.0, s[1] * 32768.0), (28, 16.0, -16.0)); // stops at the end flag
        assert_eq!(again, None);
        (d[1], d[17]) = (0, 4);
        d.extend([0x1c, 3]);
        d.extend([0; 14]);
        assert_eq!((spu(&d).0.len(), spu(&d).1), (84, Some(28)));
    }

    #[test]
    fn sequences() {
        let mut d = vec![16, 0, 0, 0, 100, 64, 0, 0];
        d.resize(16, 0);
        // two notes, the second after 200 ms and faded to nothing over 500 from 300 on; the first let go at 300 too
        d.extend([
            0, 0x90, 0, 5, 110, 0x81, 0x48, 0x90, 0, 6, 90, 0x64, 0xb0, 0, 6, 7, 0x83, 0x74, 0, 0, 0xa0, 0, 5, 0,
        ]);
        let note = |at, n, velocity| Note { at, key: [0, n], velocity, off: None, fade: None, slide: None };
        let (first, second) = (note(0, 5, 110), note(200, 6, 90));
        let whole = vec![Note { off: Some(300), ..first }, Note { fade: Some((300, 500)), ..second }];
        assert!(sequence(&d).is_err());
        d.extend([0, 0xb0, 0, 5, 14, 50, 0xb0, 4, 0, 0xff]);
        assert_eq!(sequence(&d).unwrap(), (100, whole));
    }

    #[test]
    fn notes_are_mixed_at_their_pitch_and_cut_where_they_end() {
        let sound = |repeat| Pcm { rate: MIXED / 2, channels: vec![vec![0.5; 160]], repeat };
        let note = |off| Note { at: 10, key: [0, 0], velocity: 127, off, fade: None, slide: None };
        let mix = |note: &Note, sound: &Pcm| {
            let mut m = vec![];
            blend(&mut m, note, sound, 1., 2.);
            m
        };
        // twice as high it lasts as long as at its own rate
        let once = mix(&note(None), &sound(None));
        assert_eq!((once.len(), once[319], once[320]), (320 + 160, 0., 0.5));
        assert_eq!(mix(&note(Some(110)), &sound(Some((0, 160)))).len(), 320 + 3200);
    }
}
