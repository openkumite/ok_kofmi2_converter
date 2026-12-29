//! Fighters, arenas and effects, put together from the disc's files and written as GLB.
use crate::archive::Disc;
use crate::glb::{Glb, Pictures};
use crate::rw::{self, Anim, Clump, Geometry};
use crate::texture;
use anyhow::{Context, Result, ensure};
use ok_converter_common::io::Vfs;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// In the order of the disc's file numbers; the names are those of the game's English profiles.
pub const FIGHTERS: [&str; 38] = [
    "Kyo Kusanagi",
    "Maxima",
    "K'",
    "Terry Bogard",
    "Ryo Sakazaki",
    "Ralf Jones",
    "Clark Still",
    "Chae Lim",
    "Mai Shiranui",
    "Athena Asamiya",
    "Yuri Sakazaki",
    "Iori Yagami",
    "Seth",
    "Rock Howard",
    "Leona",
    "Alba Meira",
    "Soiree Meira",
    "Lien Neville",
    "Mignon Beart",
    "Duke",
    "Kula Diamond",
    "Billy Kane",
    "Nagase",
    "Luise Meyrink",
    "Jivatma",
    "Kim",
    "Hanzo Hattori",
    "Lilly Kane",
    "Richard Meyer",
    "Nightmare Geese",
    "Ninon Beart",
    "Fio",
    "B. Jenet",
    "Wild Wolf",
    "Kyo Kusanagi Classic",
    "Mr. Karate",
    "Armor Ralf",
    "Hyena",
];
const COLOURS: [char; 8] = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'];

fn pictures(d: &[u8]) -> Result<Pictures> {
    Ok(texture::dictionary(d)?.into_iter().map(|p| (p.name.clone(), p)).collect())
}

/// A fighter's skeleton in the first costume, to tell whose a cutscene's motion is.
#[cfg(feature = "cli")]
pub struct Bones(Vec<[f32; 3]>);

#[cfg(feature = "cli")]
pub fn bones(disc: &Disc, n: usize) -> Result<Bones> {
    let c = rw::clump(&disc.pak("PLAYER", &format!("pl{n:02x}_1p_dff.pak"))?.blocks[&0])?;
    Ok(Bones(
        (0..c.bones.len())
            .map(|b| c.bone_frame(b).map_or([0.0; 3], |f| [12, 13, 14].map(|i| c.frames[f].matrix[i])))
            .collect(),
    ))
}

/// How far the middle bone is from where this skeleton has it (cm).
#[cfg(feature = "cli")]
fn misfit(b: &Bones, a: &Anim) -> f32 {
    if b.0.len() != a.tracks.len() {
        return f32::INFINITY;
    }
    let mut d: Vec<f32> =
        b.0.iter()
            .zip(&a.tracks)
            .skip(3) // the first bones carry the fighter about
            .map(|(b, t)| (0..3).map(|i| (b[i] - t.pos[0][i]).abs()).sum())
            .collect();
    d.sort_by(f32::total_cmp);
    d.iter().sum::<f32>() / d.len().max(1) as f32 + d[d.len() / 2]
}

/// The motions of the cutscenes: for each fighter, (name, motion). A scene has no word on who is in it but the bones' lengths;
/// `plNN_demo` scenes prefer fighter NN, whose double may have the same bones.
#[cfg(feature = "cli")]
pub fn cutscenes(disc: &Disc, bones: &[Bones]) -> (Vec<Vec<(String, Anim)>>, usize) {
    use rayon::prelude::*;
    let found: Vec<(Option<usize>, String, Anim)> = disc
        .names("DEMO")
        .into_par_iter()
        .flat_map_iter(|file| {
            let pak = disc.pak("DEMO", file).map_err(|e| eprintln!("{file}: {e:#}")).ok();
            let stem = file.trim_end_matches(".pak").to_string();
            let owner = stem.strip_prefix("pl").and_then(|s| usize::from_str_radix(&s[..2], 16).ok());
            let blocks = pak.map(|p| p.blocks).unwrap_or_default();
            blocks.into_iter().filter_map(move |(i, b)| {
                if rw::kind(&b) != 0x1b {
                    return None;
                }
                let a = rw::anim(&b).map_err(|e| eprintln!("{stem} {i}: {e:#}")).ok()?;
                if a.tracks.len() < 20 {
                    return None; // a camera or a thing
                }
                let fit: Vec<f32> = bones.iter().map(|b| misfit(b, &a)).collect();
                let best = (0..fit.len()).min_by(|&x, &y| fit[x].total_cmp(&fit[y]))?;
                let who = owner.filter(|&o| fit[o] < fit[best] + 0.2).unwrap_or(best);
                Some(((fit[who] < 1.0).then_some(who), format!("{stem}_{i}"), a))
            })
        })
        .collect();
    let mut out: Vec<Vec<(String, Anim)>> = bones.iter().map(|_| Vec::new()).collect();
    let mut lost = 0;
    for (who, name, a) in found {
        match who {
            Some(w) => out[w].push((name, a)),
            None => lost += 1,
        }
    }
    (out, lost)
}

/// Clothes and hair: their first frame is the bone's own place, the second says which bone and piece ("ky_0601": bone 6).
struct Piece {
    name: String,
    bone: u32,
    clump: Clump,
    data: Vec<u8>,
}

fn pieces(disc: &Disc, file: &str) -> Result<Vec<Piece>> {
    let mut out = Vec::new();
    for (i, data) in disc.pak("PLAYER", file)?.blocks.into_iter().filter(|b| rw::kind(&b.1) == 0x10) {
        let clump = rw::clump(&data).with_context(|| format!("{file} {i}"))?;
        let name = clump.frames.get(1).context("item without a bone")?.name.clone();
        let bone = name.rsplit('_').next().and_then(|n| n.get(..2)?.parse().ok());
        let bone = bone.with_context(|| format!("item {name:?} names no bone"))?;
        out.push(Piece { name, bone, clump, data });
    }
    Ok(out)
}

/// The body and pieces as nodes; the node of each bone.
fn dress<'a>(
    glb: &mut Glb,
    id: &str,
    body: &Clump,
    items: impl Iterator<Item = &'a Piece>,
    pics: &Pictures,
    keep: impl Fn(&Geometry) -> bool,
) -> Result<Vec<Option<usize>>> {
    let root = glb.node(json!({"name": id, "scale": [0.01, 0.01, 0.01]}), None);
    let nodes = glb.clump(body, 0, root, "", pics, keep)?;
    for p in items {
        let at = body.frames.iter().position(|f| f.tag == Some(p.bone)).and_then(|f| nodes[f]);
        glb.clump(&p.clump, 1, at.with_context(|| format!("no bone {}", p.bone))?, "", pics, |_| true)?;
    }
    (0..body.bones.len()).map(|b| Ok(body.bone_frame(b).and_then(|f| nodes[f]))).collect()
}

type Matrix = [f32; 16];
fn times(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}
fn matrix([x, y, z, w]: [f32; 4], p: [f32; 3]) -> Matrix {
    let a = [1. - 2. * (y * y + z * z), 2. * (x * y + z * w), 2. * (x * z - y * w), 0.];
    let b = [2. * (x * y - z * w), 1. - 2. * (x * x + z * z), 2. * (y * z + x * w), 0.];
    let c = [2. * (x * z + y * w), 2. * (y * z - x * w), 1. - 2. * (x * x + y * y), 0.];
    [a, b, c, [p[0], p[1], p[2], 1.]].concat().try_into().unwrap_or_default()
}
/// How a body lies at the end of a motion: whether on its back, and whether the head is ahead (along X) of the hips. None
/// if it does not lie.
fn lies(c: &Clump, a: &Anim) -> Option<[bool; 2]> {
    let mut place: Vec<Matrix> = c.frames.iter().map(|f| f.matrix).collect();
    for (b, t) in a.tracks.iter().enumerate() {
        place[c.bone_frame(b)?] = matrix(*t.rot.last()?, *t.pos.last()?);
    }
    // (parents come first)
    for (i, f) in c.frames.iter().enumerate() {
        if let Some(p) = f.parent {
            place[i] = times(&place[p], &place[i]);
        }
    }
    let at = |end: &str| c.frames.iter().position(|f| f.name.ends_with(end)).map(|i| [12, 13, 14].map(|k| place[i][k]));
    let (hips, head) = (at(" Pelvis")?, at(" Head")?);
    let (left, right) = (at(" L UpperArm")?, at(" R UpperArm")?);
    let up = [0, 1, 2].map(|k| head[k] - hips[k]);
    // the height of the way from the right shoulder to the left one across the way to the head: where the chest looks
    let chest = (left[2] - right[2]) * up[0] - (left[0] - right[0]) * up[2];
    (hips[1] < 40. && up[1].abs() < 30.).then_some([chest > 0., up[0] > 0.])
}

/// Adds the staff of Billy and Lilly, the motions of costume `side` of fighter n and those of `scenes`: name and frames of
/// each, and how many are left out for another skeleton (how an opponent with the other number of bones is thrown, things).
/// `other`: the bones of a skeleton of the other size, which gets the opponents' motions; those have a third item, true.
#[allow(clippy::too_many_arguments)]
fn moving(
    disc: &Disc,
    glb: &mut Glb,
    n: usize,
    side: u32,
    model: &BTreeMap<usize, Vec<u8>>,
    bones: &[Option<usize>],
    pics: &Pictures,
    scenes: &[(String, Anim)],
    other: &[Option<usize>],
    bodies: &[&Clump],
) -> Result<(Vec<Value>, Value, usize)> {
    let code = format!("pl{n:02x}");
    // blocks 1 to 3 are the body's shapes for hits, shadow and distance; the staff of Billy and Lilly follows
    let mut staff = None;
    for b in model.range(4..).map(|b| b.1).filter(|b| rw::kind(b) == 0x10) {
        let c = rw::clump(b)?;
        let nodes = glb.clump(&c, 0, 0, "staff_", pics, |_| true)?;
        staff = Some((0..c.bones.len()).map(|b| nodes[c.bone_frame(b)?]).collect::<Vec<_>>());
    }

    let mut motions = BTreeMap::new();
    for part in ["anm00", "anm01", "anm02"] {
        for (i, b) in disc.pak("PLAYER", &format!("{code}_{part}.pak"))?.blocks {
            if rw::kind(&b) == 0x1b {
                motions.insert(i, rw::anim(&b).with_context(|| format!("motion {i}"))?);
            }
        }
    }
    let mut named: Vec<_> =
        motions.iter().map(|(i, a)| (format!("motion_{i:03}"), a, motions.get(&(i + 410)))).collect();
    let mut select = Vec::new();
    for b in disc.pak("PSEL", &format!("{code}_{side}p_00.pak"))?.blocks.values().filter(|b| rw::kind(b) == 0x1b) {
        select.push(rw::anim(b)?);
    }
    named.extend(select.iter().map(|a| ("select".into(), a, None)));
    named.extend(scenes.iter().map(|(name, a)| (name.clone(), a, None)));
    let mut clips = Vec::new();
    let mut foreign = 0;
    let end = |(i, a): (&usize, &Anim)| {
        let body = bodies.iter().find(|b| b.bones.len() == a.tracks.len())?;
        Some((i.to_string(), json!(lies(body, a)?)))
    };
    let ends = motions.iter().filter_map(end).collect::<serde_json::Map<_, _>>();
    for (name, a, thing) in named {
        if a.tracks.len() == bones.len() {
            let mut parts = vec![(a, bones)];
            if let (Some(s), Some(t)) = (&staff, thing)
                && s.len() == t.tracks.len()
            {
                parts.push((t, s));
            }
            glb.animation(&name, &parts);
            clips.push(json!([name, (a.seconds * 60.0).round()]));
        } else if a.tracks.len() == other.len() {
            glb.animation(&name, &[(a, other)]);
            clips.push(json!([name, (a.seconds * 60.0).round(), true]));
        } else {
            foreign += 1;
        }
    }
    Ok((clips, ends.into(), foreign))
}

/// Costume `side` (1 or 2) of fighter n: characters/plNN_S.glb in the first colour and the colours' pictures in
/// characters/plNN_S/<colour>/. The last two colours wear other accessories, whose pictures only they have:
/// characters/plNN_S_alt.glb has the same skeleton with these.
pub fn fighter(disc: &Disc, n: usize, side: u32, scenes: &[(String, Anim)], out: &dyn Vfs) -> Result<Value> {
    let (code, id) = (format!("pl{n:02x}"), format!("pl{n:02x}_{side}"));
    let model = disc.pak("PLAYER", &format!("{code}_{side}p_dff.pak"))?.blocks;
    let body = rw::clump(&model[&0])?;
    let mut colours = Vec::new();
    for c in COLOURS {
        let pak = disc.pak("PLAYER", &format!("{code}_{side}p{c}_txd.pak"))?;
        colours.push(pictures(pak.blocks.get(&0).context("no pictures")?)?);
    }
    let (first, last) = (&colours[0], &colours[6]);
    let usual = pieces(disc, &format!("{code}_{side}p_00itm.pak"))?;
    let other = pieces(disc, &format!("{code}_{side}p_01itm.pak"))?;
    let plain = |g: &Geometry| g.materials.iter().all(|m| m.texture.is_empty() || first.contains_key(&m.texture));

    let mut glb = Glb::default();
    let bones = dress(&mut glb, &id, &body, usual.iter(), first, plain)?;

    let (clips, _, foreign) = moving(disc, &mut glb, n, side, &model, &bones, first, scenes, &[], &[])?;
    let missing = std::mem::take(&mut glb.missing);
    out.write(&format!("characters/{id}.glb"), &glb.finish())?;
    let mut info = json!({
        "name": format!("{} {side}", FIGHTERS[n]), "file": format!("characters/{id}.glb"), "clips": clips,
        "otherSkeleton": foreign, "missing": missing,
    });

    let on: Vec<&Piece> = other.iter().filter(|p| !usual.iter().any(|u| u.data == p.data)).collect();
    let off: Vec<&str> =
        usual.iter().filter(|u| !other.iter().any(|p| u.data == p.data)).map(|u| u.name.as_str()).collect();
    if !on.is_empty() || !off.is_empty() || !body.geometries.iter().all(plain) {
        let mut alt = Glb::default();
        dress(&mut alt, &format!("{id}_alt"), &body, on.into_iter(), last, |g| !plain(g))?;
        info["alt"] = json!({"file": format!("characters/{id}_alt.glb"), "off": off, "missing": alt.missing});
        out.write(&format!("characters/{id}_alt.glb"), &alt.finish())?;
    }

    let mut list = Vec::new();
    for (i, (c, pics)) in COLOURS.iter().zip(&colours).enumerate() {
        let mut names: Vec<_> = pics.keys().cloned().collect();
        names.sort();
        for name in &names {
            out.write(&format!("characters/{id}/{c}/{name}.png"), &pics[name].png()?)?;
        }
        list.push(json!({"folder": format!("characters/{id}/{c}"), "pictures": names, "alt": i >= 6}));
    }
    info["colours"] = json!(list);
    Ok(info)
}

/// The weapons that a fighter does not have in the hand from the start, by the names of their parts.
fn spare(name: &str) -> bool {
    let name = name.trim_end_matches("Shape");
    let end = |list: &[&str]| list.iter().any(|e| name.ends_with(e));
    let sword = name.trim_end_matches(|c: char| c.is_ascii_digit());
    name.starts_with("W_")
        || end(&["boB_R", "boB_L", "bi_boL", "lk_armsL", "ougm"])
        || (name.len() - sword.len() < 2 && (sword.ends_with("swoadR") || sword.ends_with("swoadL")))
}

/// Those with the larger of the two skeletons.
pub fn large(n: usize) -> bool {
    [1, 19, 24].contains(&n)
}

/// Costume `side` of fighter n for a fight: its first colour, without spare weapons, morph targets and cutscenes. The file
/// and `{"clips": [[name, frames, for a skeleton of the other size]..], "bones": [node..], "other": [node..] (that skeleton's),
/// "frame", "lies": {motion: [on the back, head ahead]} (those that end on the floor)}`, "frame" being for whom motions of
/// throws are chosen: 0 a man, 1 a woman, 2 a large one.
pub fn slim(disc: &Disc, n: usize, side: u32) -> Result<(Vec<u8>, Value)> {
    let (code, id) = (format!("pl{n:02x}"), format!("pl{n:02x}_{side}"));
    let model = disc.pak("PLAYER", &format!("{code}_{side}p_dff.pak"))?.blocks;
    let trim = |c: &mut Clump| {
        c.geometries.iter_mut().for_each(|g| g.morphs.clear());
        c.atomics.retain(|&(_, g)| !spare(&c.geometries[g].name));
    };
    let mut body = rw::clump(model.get(&0).context("no body")?)?;
    trim(&mut body);
    let pak = disc.pak("PLAYER", &format!("{code}_{side}pa_txd.pak"))?;
    let pics = pictures(pak.blocks.get(&0).context("no pictures")?)?;
    let mut items = pieces(disc, &format!("{code}_{side}p_00itm.pak"))?;
    items.iter_mut().for_each(|p| trim(&mut p.clump));
    let plain = |g: &Geometry| g.materials.iter().all(|m| m.texture.is_empty() || pics.contains_key(&m.texture));
    let mut glb = Glb::default();
    let bones = dress(&mut glb, &id, &body, items.iter(), &pics, plain)?;
    ensure!(large(n) == (body.bones.len() == 50), "a skeleton of {} bones", body.bones.len());
    let double = disc.pak("PLAYER", if large(n) { "pl00_1p_dff.pak" } else { "pl01_1p_dff.pak" })?.blocks;
    let double = rw::clump(double.get(&0).context("no body")?)?;
    let nodes = glb.clump(&double, 0, 0, "other_", &pics, |_| false)?;
    let other: Vec<Option<usize>> = (0..double.bones.len()).map(|b| nodes[double.bone_frame(b)?]).collect();
    let bodies = [&body, &double];
    let (clips, lies, _) = moving(disc, &mut glb, n, side, &model, &bones, &pics, &[], &other, &bodies)?;
    // a woman's upper arm is 22 cm long, a man's 28
    let arm = body.bone_frame(11).map_or(0., |f| body.frames[f].matrix[12]);
    let frame = if large(n) { 2 } else { u8::from(arm < 25.) };
    Ok((glb.finish(), json!({"clips": clips, "bones": bones, "other": other, "frame": frame, "lies": lies})))
}

/// The share of the bones that start an animation about where they are at rest: of the models with as many bones, it is
/// for the one that has most.
fn alike(c: &Clump, a: &rw::Anim) -> f32 {
    let near = |(b, t): &(usize, &rw::Track)| {
        let rest = c.bone_frame(*b).map_or([0.; 3], |f| [12, 13, 14].map(|i| c.frames[f].matrix[i]));
        let len = |v: [f32; 3]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
        t.pos.first().is_some_and(|p| len([0, 1, 2].map(|i| p[i] - rest[i])) <= 1. + 0.3 * len(rest))
    };
    a.tracks.iter().enumerate().filter(near).count() as f32 / a.tracks.len().max(1) as f32
}

/// The clumps of a pak in one file, each under a node of its own; animations move the clump with as many bones in
/// about the same places, looked for in the order of the file (the game's code knows which).
fn scene(glb: &mut Glb, blocks: &BTreeMap<usize, Vec<u8>>, name: &str, pics: &Pictures) -> Result<(usize, Vec<Value>)> {
    let root = glb.node(json!({"name": name, "scale": [0.01, 0.01, 0.01]}), None);
    let mut models = Vec::new();
    for (&i, b) in blocks.iter().filter(|b| rw::kind(b.1) == 0x10) {
        let c = rw::clump(b).with_context(|| format!("model {i}"))?;
        if c.atomics.is_empty() {
            continue;
        }
        let holder = glb.node(json!({"name": format!("model_{i:02}")}), Some(root));
        let nodes = glb.clump(&c, 0, holder, &format!("m{i:02}_"), pics, |_| true)?;
        models.push((i, c, nodes, false));
    }
    let mut clips = Vec::new();
    let mut next = 0;
    for (&i, b) in blocks.iter().filter(|b| rw::kind(b.1) == 0x1b) {
        let a = rw::anim(b).with_context(|| format!("animation {i}"))?;
        let scores: Vec<_> =
            models.iter().map(|m| if m.1.bones.len() == a.tracks.len() { alike(&m.1, &a) } else { 0. }).collect();
        let best = scores.iter().copied().fold(0.5, f32::max);
        let free = |m: &usize| scores[*m] >= best - 0.1 && !models[*m].3;
        let pick = (next..models.len())
            .find(free)
            .or_else(|| (0..models.len()).find(free))
            .or_else(|| (0..models.len()).find(|&m| scores[m] >= best - 0.1));
        let Some(m) = pick else {
            clips.push(json!({"animation": i, "bones": a.tracks.len()}));
            continue;
        };
        let (model, c, nodes, used) = &mut models[m];
        let by_bone: Vec<_> = (0..c.bones.len()).map(|b| nodes[c.bone_frame(b)?]).collect();
        let name = format!("model_{model:02}_{i:02}");
        glb.animation(&name, &[(&a, &by_bone)]);
        clips.push(json!({"name": name, "first": !*used, "seconds": a.seconds}));
        *used = true;
        next = m + 1;
    }
    Ok((models.len(), clips))
}

pub fn arena(disc: &Disc, file: &str, out: &dyn Vfs) -> Result<Value> {
    let id = file.trim_end_matches(".pak");
    let pak = disc.pak("STAGE", file)?;
    let mut pics = Pictures::new();
    for b in pak.blocks.values().filter(|b| rw::kind(b) == 0x16) {
        pics.extend(pictures(b)?);
    }
    let mut glb = Glb::default();
    glb.unlit = true;
    let (models, clips) = scene(&mut glb, &pak.blocks, id, &pics)?;
    // the first world is seen, the second is what fighters and cameras bump into
    let world = pak.blocks.values().find(|b| rw::kind(b) == 0xb).context("no world")?;
    let mut g = rw::world(world)?;
    g.name = "world".into();
    if let Some(mesh) = glb.mesh(&g, &pics)? {
        glb.node(json!({"name": "world", "mesh": mesh}), Some(0));
    }
    let missing = std::mem::take(&mut glb.missing);
    let path = format!("arenas/{id}.glb");
    out.write(&path, &glb.finish())?;
    let time = match &id[4..] {
        "b" => " (B)",
        _ => "",
    };
    let name = format!("Arena {}{time}", &id[2..4]);
    Ok(json!({"name": name, "file": path, "models": models, "clips": clips, "missing": missing}))
}

/// The pictures that effects take from each other's files and from the fighters.
pub fn shared(disc: &Disc) -> Result<Pictures> {
    let mut out = Pictures::new();
    let all = disc.names("ALL").into_iter().filter(|n| n.starts_with("ef") || n.starts_with("m_")).map(|n| ("ALL", n));
    let bodies = disc.names("PLAYER").into_iter().filter(|n| n.ends_with("pa_txd.pak")).map(|n| ("PLAYER", n));
    // the common effects first: their names win
    for (afs, n) in [("ALL", "effect.pak")].into_iter().chain(all).chain(bodies) {
        for b in disc.pak(afs, n)?.blocks.values().filter(|b| rw::kind(b) == 0x16) {
            for (name, p) in pictures(b)? {
                out.entry(name).or_insert(p);
            }
        }
    }
    Ok(out)
}

/// The models of a pak of ALL.AFS: effects, minigame things, menu backgrounds. `None` if it has none.
pub fn things(disc: &Disc, file: &str, shared: &Pictures, out: &dyn Vfs) -> Result<Option<Value>> {
    let id = file.trim_end_matches(".pak");
    let pak = disc.pak("ALL", file)?;
    if !pak.blocks.values().any(|b| rw::kind(b) == 0x10) {
        return Ok(None);
    }
    let mut pics = Pictures::new();
    for b in pak.blocks.values().filter(|b| rw::kind(b) == 0x16) {
        pics.extend(pictures(b)?);
    }
    for (name, p) in shared {
        if !pics.contains_key(name) {
            pics.insert(name.clone(), p.clone());
        }
    }
    let mut glb = Glb::default();
    glb.unlit = true;
    let (models, clips) = scene(&mut glb, &pak.blocks, id, &pics)?;
    if models == 0 {
        return Ok(None);
    }
    let who = |s: &str| usize::from_str_radix(s.get(..2)?, 16).ok().and_then(|n| FIGHTERS.get(n));
    let (kind, name) = match (id.strip_prefix("ef").and_then(who), id.strip_prefix("def").and_then(who)) {
        (Some(f), _) => ("Fighters' effects", f.to_string()),
        (_, Some(f)) => ("Fighters' cutscene effects", f.to_string()),
        _ if id.ends_with("effect") => ("Common effects", id.to_string()),
        _ => ("Things", id.to_string()),
    };
    let missing = std::mem::take(&mut glb.missing);
    let path = format!("vfx/{id}.glb");
    out.write(&path, &glb.finish())?;
    Ok(Some(json!({"kind": kind, "name": name, "file": path, "models": models, "clips": clips, "missing": missing})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_motion_tells_how_a_body_lies() {
        let frame = |name: &str, parent, p: [f32; 3], id| rw::Frame {
            name: name.into(),
            parent,
            matrix: matrix([0., 0., 0., 1.], p),
            id: Some(id),
            tag: None,
        };
        let c = Clump {
            frames: vec![
                frame("x Pelvis", None, [0.; 3], 1),
                frame("x Head", Some(0), [0., 60., 0.], 2),
                // it looks along X
                frame("x L UpperArm", Some(0), [0., 45., -15.], 3),
                frame("x R UpperArm", Some(0), [0., 45., 15.], 4),
            ],
            bones: vec![1],
            geometries: vec![],
            atomics: vec![],
        };
        let end = |rot: [f32; 4], high| Anim {
            seconds: 1.,
            tracks: vec![rw::Track { times: vec![0.], rot: vec![rot], pos: vec![[0., high, 0.]] }],
        };
        let h = 0.5f32.sqrt();
        // a quarter round Z: back or forward
        assert_eq!(lies(&c, &end([0., 0., h, h], 12.)), Some([true, false]));
        assert_eq!(lies(&c, &end([0., 0., -h, h], 12.)), Some([false, true]));
        assert_eq!(lies(&c, &end([0., 0., 0., 1.], 90.)), None);
    }

    #[test]
    fn an_animation_is_told_by_where_its_bones_are() {
        let model = |x: [f32; 2]| {
            let frame = |(i, x): (usize, f32)| {
                let mut matrix = [0.; 16];
                matrix[12] = x;
                rw::Frame { name: String::new(), parent: None, matrix, id: Some(i as u32), tag: None }
            };
            let frames = x.into_iter().enumerate().map(frame).collect();
            Clump { frames, bones: vec![0, 1], geometries: vec![], atomics: vec![] }
        };
        let track = |x| rw::Track { times: vec![0.], rot: vec![], pos: vec![[x, 0., 0.]] };
        let a = rw::Anim { seconds: 1., tracks: vec![track(0.), track(36.)] };
        assert_eq!([[0., 40.], [0., 900.], [-500., 0.]].map(|x| alike(&model(x), &a)), [1., 0.5, 0.]);
    }
}
