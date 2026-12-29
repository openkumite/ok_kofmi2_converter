//! The pack for OpenKumite, files under `assets/`:
//!
//! ```text
//! manifest.json                    {"pack": "kofmi2", "format": FORMAT, "source": {"image", "disc", "release"}, "skipped",
//!                                  "fighters": [{"name", "costumes": [{"file", what models::slim says, and the cloth and
//!                                  balls of profile.rs}..], "body" (profile.rs), and the commands, blows and motions
//!                                  of moves.rs}..],
//!                                  "arenas": [{"id", "file", "clips"..}], "pictures": [{"name", "file"}],
//!                                  "effects": {"files": {"effect" or "efNN..": [picture..]}, "cells": {picture: [[left, top,
//!                                  width, height]..] in parts of it}},
//!                                  "music": [{"name", "file", "seconds", "loop" ([from, to] in seconds, or null)}]}
//! assets/kofmi2/fighters/plNN_S.glb   fighter NN (hex) in costume S, its first colour, with its motions (models.rs)
//! assets/kofmi2/arenas/stNN[b].glb
//! assets/kofmi2/pictures/NAME.png     of the menus and the fight
//! assets/kofmi2/music/NAME.flac
//! assets/kofmi2/sounds/com_SSNN.flac  the common sounds, plXX_SSNN.flac fighter XX's own, by the numbers scripts use (hex: the
//!                                     set, which one)
//! assets/kofmi2/vfx/NAME.glb          the models of the common effects and of a fighter's; NAME.png their pictures
//! ```
//!
//! shortcut: only the first of the 8 colours; add the others when the game lets one choose.
use crate::archive::Disc;
use crate::media::{adx, cues};
use crate::{models, moves, profile, rw, texture};
use anyhow::{Context, Result, anyhow, ensure};
use ok_converter_common::io::{Ctx, DiscFile, Sub, Vfs};
use ok_converter_common::psx::{Pcm, flac};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub const FORMAT: u32 = 3;
pub const KIND: &str = "kofmi2";
/// What a conversion can leave out (`skip`), and about how many bytes it is.
pub const OPTIONAL: [(&str, u64); 1] = [("music", 220_000_000)];
const PREFIX: &str = "assets/kofmi2";
/// The menus' and the fight's pictures: a file of ALL.AFS and the names wanted from it (none: all).
const PICTURES: [(&str, &[&str]); 7] = [
    ("menu_m_chr_e.pak", &[]),
    ("menu_m_sta_e.pak", &[]),
    ("menu_m_main_e.pak", &[]),
    ("menu_back_j.pak", &[]),
    ("menu_g_meter1_e.pak", &[]),
    ("menu_g_anno1_e.pak", &[]),
    ("pdemologo.pak", &[]),
];

/// `f` of each item, on `jobs` threads (1: this one), in order; the first error ends it. The readers index the
/// disc's data directly, so a panic in them is an error too.
fn each<T: Sync, R: Send>(jobs: usize, items: &[T], f: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let work = || -> Result<Vec<(usize, R)>> {
        let mut done = Vec::new();
        loop {
            let n = next.fetch_add(1, Relaxed);
            let Some(item) = items.get(n) else { return Ok(done) };
            let r = catch_unwind(AssertUnwindSafe(|| f(item))).unwrap_or_else(|_| Err(anyhow!("unexpected data")));
            if r.is_err() {
                next.store(items.len(), Relaxed);
            }
            done.push((n, r?));
        }
    };
    let mut all = if jobs <= 1 {
        work()?
    } else {
        std::thread::scope(|s| {
            let threads: Vec<_> = (0..jobs).map(|_| s.spawn(work)).collect();
            let each = threads.into_iter().map(|t| t.join().unwrap_or_else(|_| Err(anyhow!("a thread stopped"))));
            each.collect::<Result<Vec<_>>>()
        })?
        .into_iter()
        .flatten()
        .collect()
    };
    all.sort_by_key(|r| r.0);
    Ok(all.into_iter().map(|r| r.1).collect())
}

fn sound(p: &crate::media::Pcm) -> Result<Vec<u8>> {
    let len = p.channels.first().map_or(0, Vec::len);
    let samples = (0..len).flat_map(|i| p.channels.iter().map(move |c| (c[i] * 32768.0) as i16)).collect();
    flac(&Pcm { rate: p.rate, channels: p.channels.len() as u16, samples })
}

fn music(disc: &Disc, file: &str, out: &dyn Vfs) -> Result<Value> {
    let p = adx(&disc.read("BGM_J", file)?).with_context(|| file.to_string())?;
    let name = file.trim_end_matches(".adx").trim_start_matches("KOFMI2_");
    out.write(&format!("music/{name}.flac"), &sound(&p)?)?;
    let seconds = |n: usize| n as f64 / p.rate as f64;
    Ok(json!({"name": name, "file": format!("{KIND}/music/{name}.flac"), "seconds": seconds(p.channels[0].len()),
        "loop": p.repeat.map(|(a, b)| [seconds(a), seconds(b)])}))
}

fn pictures(disc: &Disc, file: &str, wanted: &[&str], out: &dyn Vfs) -> Result<Vec<Value>> {
    let mut list = Vec::new();
    for b in disc.pak("ALL", file)?.blocks.values().filter(|b| rw::kind(b) == 0x16) {
        for p in texture::dictionary(b)?.iter().filter(|p| wanted.is_empty() || wanted.contains(&p.name.as_str())) {
            out.write(&format!("pictures/{}.png", p.name), &p.png()?)?;
            list.push(json!({"name": p.name, "file": format!("{KIND}/pictures/{}.png", p.name)}));
        }
    }
    Ok(list)
}

/// The models of the fighters' effects and the common ones, and their pictures with the cells on them.
fn effects(disc: &Disc, jobs: usize, out: &dyn Vfs) -> Result<Value> {
    // "ef00ky.pak": fighter 0's
    let own =
        |n: &str| n.strip_prefix("ef").is_some_and(|n| n.get(..2).is_some_and(|n| u8::from_str_radix(n, 16).is_ok()));
    let files: Vec<&str> =
        disc.names("ALL").into_iter().filter(|n| *n == "effect.pak" || (own(n) && n.len() == 10)).collect();
    let shared = &models::shared(disc)?;
    let all = each(jobs, &files, |file| {
        let id = file.trim_end_matches(".pak");
        models::things(disc, file, shared, out).with_context(|| id.to_string())?;
        let mut names = Vec::new();
        for b in disc.pak("ALL", file)?.blocks.values().filter(|b| rw::kind(b) == 0x16) {
            for p in texture::dictionary(b)? {
                out.write(&format!("vfx/{}.png", p.name), &p.png()?)?;
                names.push(p.name);
            }
        }
        Ok((id.to_string(), json!(names)))
    })?;
    let mut cells = BTreeMap::new();
    for b in disc.pak("ALL", "effect.pak")?.blocks.values().filter(|b| b.starts_with(b"UVDB")) {
        for s in texture::sprites(b)? {
            let name = s["picture"].as_str().unwrap_or_default().to_string();
            let Some(p) = shared.get(&name) else { continue };
            let size = if s["pixels"] == true { [p.width as f64, p.height as f64] } else { [1., 1.] };
            let part = |r: &Value| [0, 1, 2, 3].map(|i| r[i].as_f64().unwrap_or(0.) / size[i % 2]);
            cells.insert(name, json!(s["rects"].as_array().context("no cells")?.iter().map(part).collect::<Vec<_>>()));
        }
    }
    Ok(json!({"files": all.into_iter().collect::<BTreeMap<_, _>>(), "cells": cells}))
}

/// Writes the pack of the disc whose data track is `src`, in place of an earlier one, without the parts `skip` names.
pub fn convert(ctx: &Ctx, src: &dyn DiscFile, skip: &[&str]) -> Result<()> {
    if let Some(s) = skip.iter().find(|s| !OPTIONAL.iter().any(|o| o.0 == **s)) {
        return Err(anyhow!("cannot leave out {s:?}; the parts that can be are {:?}", OPTIONAL.map(|o| o.0)));
    }
    let disc = &Disc::open(src)?;
    let program = &moves::Program::open(disc)?;
    ctx.out.remove_all("manifest.json")?;
    ctx.out.remove_all(PREFIX)?;
    let out = &Sub { inner: ctx.out, prefix: PREFIX.into() };

    let stages: Vec<&str> = disc.names("STAGE").into_iter().filter(|n| !n.starts_with("stpro")).collect();
    let arenas = each(ctx.jobs, &stages, |n| {
        let mut v = models::arena(disc, n, out).with_context(|| n.to_string())?;
        v["id"] = json!(n.trim_end_matches(".pak"));
        v["file"] = json!(format!("{KIND}/{}", v["file"].as_str().context("arena without a file")?));
        Ok(v)
    })?;
    ctx.log(&format!("arenas: {}", arenas.len()));

    let both: Vec<(usize, u32)> = (0..models::FIGHTERS.len()).flat_map(|n| [(n, 1), (n, 2)]).collect();
    let costumes = each(ctx.jobs, &both, |&(n, side)| {
        let file = format!("fighters/pl{n:02x}_{side}.glb");
        let (glb, mut about) = models::slim(disc, n, side).with_context(|| file.clone())?;
        out.write(&file, &glb)?;
        let (cloth, balls) = profile::cloth(program, n, side - 1)?;
        about["file"] = json!(format!("{KIND}/{file}"));
        (about["cloth"], about["balls"]) = (json!(cloth), json!(balls));
        Ok(about)
    })?;
    let numbers: Vec<usize> = (0..models::FIGHTERS.len()).collect();
    let fighters = each(ctx.jobs, &numbers, |&n| {
        let clips = costumes[2 * n]["clips"].as_array().context("no clips")?;
        let motion = |c: &Value| Some((c[0].as_str()?.strip_prefix("motion_")?.parse().ok()?, c[2] == true));
        let other: BTreeMap<usize, bool> = clips.iter().filter_map(motion).collect();
        let mut v = moves::fighter(disc, program, n, &other, models::large(n)).with_context(|| models::FIGHTERS[n])?;
        v["body"] = profile::body(program, n)?;
        v["name"] = json!(models::FIGHTERS[n]);
        v["costumes"] = json!(costumes[2 * n..2 * n + 2]);
        Ok(v)
    })?;
    ctx.log(&format!("fighters: {} in {} costumes", fighters.len(), costumes.len()));

    // "se_plNNxx_u.pak" (English); Mignon has another bank for what she does with a candy
    let banks: Vec<(String, &str)> = disc
        .names("ALL")
        .into_iter()
        .filter_map(|n| match n.strip_prefix("se_")?.strip_suffix("_u.pak")? {
            "com" => Some(("com".into(), n)),
            who if who.starts_with("pl") && !who.ends_with("ca") => Some((who.get(..4)?.into(), n)),
            _ => None,
        })
        .collect();
    ensure!(banks.iter().map(|b| &b.0).collect::<HashSet<_>>().len() == banks.len(), "two sound banks of a fighter");
    let sounds = each(ctx.jobs, &banks, |(who, file)| {
        let mut all = cues(disc, file).with_context(|| file.to_string())?;
        // later sets are for the menus, the minigames and the arenas
        all.retain(|(at, _)| if who == "com" { at[0] <= 0x0c || (0x50..=0x52).contains(&at[0]) } else { at[0] < 2 });
        for ([set, n], p) in &all {
            let set = if who == "com" { set | 0x80 } else { *set };
            out.write(&format!("sounds/{who}_{set:02x}{n:02x}.flac"), &sound(p)?)?;
        }
        Ok(all.len())
    })?;
    ctx.log(&format!("sounds: {}", sounds.iter().sum::<usize>()));

    let effects = effects(disc, ctx.jobs, out)?;

    let shown: Vec<Value> = PICTURES
        .iter()
        .map(|(file, wanted)| pictures(disc, file, wanted, out).with_context(|| file.to_string()))
        .collect::<Result<Vec<_>>>()?
        .concat();

    let mut songs = Vec::new();
    if !skip.contains(&"music") {
        // without the second take of a song, and those for other places than the pack has
        let kept = |n: &str| {
            let name = n.trim_start_matches("KOFMI2_").trim_end_matches(".adx");
            let stage = name.strip_prefix("Stage").is_some_and(|s| s.len() == 2);
            stage || ["MainMenu", "PlayerSelect", "Winner", "EndingTypeA"].contains(&name)
        };
        let files: Vec<&str> = disc.names("BGM_J").into_iter().filter(|n| kept(n)).collect();
        songs = each(ctx.jobs, &files, |n| music(disc, n, out))?;
        ctx.log(&format!("music: {}", songs.len()));
    }
    // last: a pack with a manifest is a whole one
    let manifest = json!({
        "pack": KIND, "format": FORMAT, "source": {"image": src.name(), "disc": "SLES-54255", "release": "Europe"},
        "fighters": fighters, "arenas": arenas, "pictures": shown, "effects": effects, "music": songs, "skipped": skip,
    });
    ctx.out.write("manifest.json", &serde_json::to_vec(&manifest)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_keep_order_and_report_what_fails() {
        let items: Vec<usize> = (0..50).collect();
        for jobs in [1, 4] {
            assert_eq!(each(jobs, &items, |n| Ok(n * 2)).unwrap(), (0..50).map(|n| n * 2).collect::<Vec<_>>());
            assert!(each(jobs, &items, |n| if *n == 7 { Err(anyhow!("bad")) } else { Ok(*n) }).is_err());
            assert!(each(jobs, &items, |n| Ok([1, 2][*n])).is_err());
        }
    }
}
