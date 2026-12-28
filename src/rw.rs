//! RenderWare 3.7 files, as the game's exporter for 3ds max wrote them (plain geometry, no PS2-native meshes).
//!
//! Chunk: u32 kind, u32 size, u32 version. 0x10 clump, 0x0b world, 0x16 texture dictionary (`texture`), 0x1b animation.
//! Plugins used: 0x11e HAnim (bone ids and order), 0x116 skin, 0x122 delta morph, 0x11f user data (3ds max names),
//! 0x120 material effects, 0x135 names of UV animations.
use crate::archive::{f32_at, text, u16_at, u32_at};
use anyhow::{Context, Result, bail, ensure};

/// Chunks as (kind, start, size) of what is inside; stops at padding.
pub fn chunks(d: &[u8], mut o: usize, end: usize) -> Vec<(u32, usize, usize)> {
    let mut out = Vec::new();
    while let (Ok(kind), Ok(size), Ok(version)) = (u32_at(d, o), u32_at(d, o + 4), u32_at(d, o + 8)) {
        let (start, size) = (o + 12, size as usize);
        if start + size > end.min(d.len()) || !matches!(version >> 16, 0x1c02 | 0x1803) {
            break;
        }
        out.push((kind, start, size));
        o = start + size;
    }
    out
}
fn inside(d: &[u8], c: (u32, usize, usize)) -> Vec<(u32, usize, usize)> {
    chunks(d, c.1, c.1 + c.2)
}
fn child(d: &[u8], c: (u32, usize, usize), kind: u32) -> Option<(u32, usize, usize)> {
    inside(d, c).into_iter().find(|c| c.0 == kind)
}

pub fn kind(d: &[u8]) -> u32 {
    chunks(d, 0, d.len()).first().map_or(0, |c| c.0)
}

/// The "name" and "3dsmax User Properties" that 3ds max left on a part.
fn user_data(d: &[u8], o: usize) -> Result<(String, Vec<String>)> {
    let (mut name, mut props, mut p) = (String::new(), Vec::new(), o + 4);
    for _ in 0..u32_at(d, o)? {
        let string = |p: &mut usize| -> Result<String> {
            let n = u32_at(d, *p)? as usize;
            let s = text(d.get(*p + 4..*p + 4 + n).context("user data is cut short")?);
            *p += 4 + n;
            Ok(s)
        };
        let key = string(&mut p)?;
        let (kind, n) = (u32_at(d, p)?, u32_at(d, p + 4)?);
        p += 8;
        for _ in 0..n {
            if kind == 3 {
                let s = string(&mut p)?;
                if key == "name" { name = s } else { props.push(s) }
            } else {
                p += 4;
            }
        }
    }
    Ok((name, props))
}

pub struct Frame {
    pub name: String,
    pub parent: Option<usize>,
    /// Column-major, local.
    pub matrix: [f32; 16],
    /// HAnim id.
    pub id: Option<u32>,
    /// "tag = 06" of the user properties: which bone of a fighter this is (written in decimal as the id is).
    pub tag: Option<u32>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Material {
    pub texture: String,
    pub color: [u8; 4],
    /// The UV animation's name.
    pub uv_anim: String,
    pub filter: u32,
}

pub struct Morph {
    pub name: String,
    pub pos: Vec<[f32; 3]>,
    pub normal: Vec<[f32; 3]>,
}

pub struct Skin {
    pub joints: Vec<[u8; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub inverse_bind: Vec<[f32; 16]>,
}

#[derive(Default)]
pub struct Geometry {
    pub name: String,
    pub pos: Vec<[f32; 3]>,
    pub normal: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub color: Vec<[u8; 4]>,
    /// Vertices and material of each triangle.
    pub tris: Vec<([u16; 3], u16)>,
    pub materials: Vec<Material>,
    pub skin: Option<Skin>,
    pub morphs: Vec<Morph>,
}

pub struct Clump {
    pub frames: Vec<Frame>,
    /// Bones in animation order: HAnim id.
    pub bones: Vec<u32>,
    pub geometries: Vec<Geometry>,
    /// (frame, geometry)
    pub atomics: Vec<(usize, usize)>,
}

impl Clump {
    /// The frame that bone `n` of an animation moves.
    pub fn bone_frame(&self, n: usize) -> Option<usize> {
        let id = *self.bones.get(n)?;
        self.frames.iter().position(|f| f.id == Some(id))
    }
}

struct Reader<'a>(&'a [u8], usize);
impl Reader<'_> {
    fn f<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut r = [0.0; N];
        for (i, v) in r.iter_mut().enumerate() {
            *v = f32_at(self.0, self.1 + 4 * i)?;
        }
        self.1 += 4 * N;
        Ok(r)
    }
    fn b<const N: usize>(&mut self) -> Result<[u8; N]> {
        let r = self.0.get(self.1..self.1 + N).context("cut short")?.try_into()?;
        self.1 += N;
        Ok(r)
    }
    fn u16s<const N: usize>(&mut self) -> Result<[u16; N]> {
        let mut r = [0; N];
        for (i, v) in r.iter_mut().enumerate() {
            *v = u16_at(self.0, self.1 + 2 * i)?;
        }
        self.1 += 2 * N;
        Ok(r)
    }
    fn many<T>(&mut self, n: usize, mut f: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        ensure!(n <= self.0.len(), "a count of {n} is more than the file holds");
        (0..n).map(|_| f(self)).collect()
    }
}

fn materials(d: &[u8], list: (u32, usize, usize)) -> Result<Vec<Material>> {
    let parts = inside(d, list);
    let head = *parts.first().context("empty material list")?;
    let mut own = parts.iter().filter(|c| c.0 == 7);
    let mut out: Vec<Material> = Vec::new();
    for i in 0..u32_at(d, head.1)? as usize {
        // -1: a material of its own, else a copy of an earlier one
        let same = u32_at(d, head.1 + 4 + 4 * i)?;
        if same != u32::MAX {
            out.push(out.get(same as usize).context("material copies a later one")?.clone());
            continue;
        }
        let m = *own.next().context("missing material")?;
        let head = child(d, m, 1).context("material without its struct")?;
        let mut r = Material { color: Reader(d, head.1 + 4).b()?, ..Default::default() };
        if let Some(t) = child(d, m, 6) {
            r.filter = child(d, t, 1).map_or(Ok(0), |c| u32_at(d, c.1))?;
            r.texture = child(d, t, 2).map(|c| text(&d[c.1..c.1 + c.2])).unwrap_or_default().to_lowercase();
        }
        if let Some(uv) = child(d, m, 3).and_then(|e| child(d, e, 0x135)).and_then(|c| child(d, c, 1)) {
            r.uv_anim = text(&d[uv.1 + 4..uv.1 + uv.2]);
        }
        out.push(r);
    }
    Ok(out)
}

fn geometry(d: &[u8], c: (u32, usize, usize)) -> Result<Geometry> {
    let head = child(d, c, 1).context("geometry without its struct")?.1;
    let (flags, tris, verts) = (u32_at(d, head)?, u32_at(d, head + 4)? as usize, u32_at(d, head + 8)? as usize);
    ensure!(flags & 0x0100_0000 == 0, "PS2-native geometry");
    let mut r = Reader(d, head + 16);
    let mut g = Geometry::default();
    if flags & 8 != 0 {
        g.color = r.many(verts, |r| r.b())?;
    }
    let sets = match flags >> 16 & 0xff {
        0 if flags & 0x80 != 0 => 2,
        0 => (flags >> 2 & 1) as usize,
        n => n as usize,
    };
    for i in 0..sets {
        let uv = r.many(verts, |r| r.f())?;
        if i == 0 {
            g.uv = uv;
        }
    }
    g.tris = r.many(tris, |r| r.u16s().map(|[b, a, m, c]| ([a, b, c], m)))?;
    r.1 += 24; // a bounding sphere, and whether positions and normals follow
    g.pos = r.many(verts, |r| r.f())?;
    if flags & 0x10 != 0 {
        g.normal = r.many(verts, |r| r.f())?;
    }
    g.materials = materials(d, child(d, c, 8).context("geometry without materials")?)?;
    ensure!(
        g.tris.iter().all(|(t, m)| t.iter().all(|&v| (v as usize) < verts) && (*m as usize) < g.materials.len()),
        "a triangle names a vertex or material that is not there"
    );
    for e in child(d, c, 3).map(|e| inside(d, e)).unwrap_or_default() {
        match e.0 {
            0x11f => g.name = user_data(d, e.1)?.0,
            0x116 => g.skin = Some(skin(d, e, verts)?),
            0x122 => g.morphs = morphs(d, e.1, verts)?,
            _ => {}
        }
    }
    Ok(g)
}

/// u8 bones, u8 used, u8 most weights, u8; the used bones; 4 u8 and 4 f32 a vertex; a matrix for each bone.
fn skin(d: &[u8], c: (u32, usize, usize), verts: usize) -> Result<Skin> {
    let mut r = Reader(d, c.1);
    let [bones, used, _, _] = r.b()?;
    r.1 += used as usize;
    let joints: Vec<[u8; 4]> = r.many(verts, |r| r.b())?;
    let weights = r.many(verts, |r| r.f())?;
    let mut inverse_bind: Vec<[f32; 16]> = r.many(bones as usize, |r| r.f())?;
    for m in &mut inverse_bind {
        (m[3], m[7], m[11], m[15]) = (0.0, 0.0, 0.0, 1.0); // flags are kept here
    }
    ensure!(r.1 <= c.1 + c.2, "skin is longer than its chunk");
    ensure!(joints.iter().zip(&weights).all(|(j, w): (_, &[f32; 4])| (0..4).all(|i| w[i] == 0.0 || j[i] < bones)));
    Ok(Skin { joints, weights, inverse_bind })
}

/// u32 count, then for each: a name, u32 what changes (2 positions, 0x10 normals), u32, u32 size of the map, u32 changed
/// vertices, the map (runs: bit 7 set, that many change; else they stay), the changes, a bounding sphere.
fn morphs(d: &[u8], o: usize, verts: usize) -> Result<Vec<Morph>> {
    let mut r = Reader(d, o + 4);
    let mut out = Vec::new();
    for _ in 0..u32_at(d, o)? {
        let n = u32_at(d, r.1)? as usize;
        let name = text(d.get(r.1 + 4..r.1 + 4 + n).context("morph name")?);
        r.1 += 4 + n;
        let (what, map, changed) = (u32_at(d, r.1)?, u32_at(d, r.1 + 8)? as usize, u32_at(d, r.1 + 12)? as usize);
        r.1 += 16;
        let mut at = Vec::new();
        let mut v = 0;
        for &run in d.get(r.1..r.1 + map).context("morph map")? {
            let n = (run & 0x7f) as usize;
            if run & 0x80 != 0 {
                at.extend(v..v + n);
            }
            v += n;
        }
        r.1 += map;
        ensure!(at.len() == changed && v <= verts, "morph map: {} of {changed} vertices, {v} of {verts}", at.len());
        let mut spread = |on: bool| -> Result<Vec<[f32; 3]>> {
            let mut all = vec![[0.0; 3]; verts];
            for &i in at.iter().filter(|_| on) {
                all[i] = r.f()?;
            }
            Ok(all)
        };
        let (pos, normal) = (spread(what & 2 != 0)?, spread(what & 0x10 != 0)?);
        r.1 += 16;
        out.push(Morph { name, pos, normal });
    }
    Ok(out)
}

pub fn clump(d: &[u8]) -> Result<Clump> {
    let c = *chunks(d, 0, d.len()).first().context("no chunk")?;
    ensure!(c.0 == 0x10, "not a clump but {:#x}", c.0);
    let mut out = Clump { frames: vec![], bones: vec![], geometries: vec![], atomics: vec![] };
    for c in inside(d, c) {
        match c.0 {
            0xe => frames(d, c, &mut out)?,
            0x1a => {
                for g in inside(d, c).into_iter().filter(|g| g.0 == 0xf) {
                    out.geometries.push(geometry(d, g)?);
                }
            }
            0x14 => {
                let s = child(d, c, 1).context("atomic without its struct")?.1;
                let (f, g) = (u32_at(d, s)? as usize, u32_at(d, s + 4)? as usize);
                ensure!(f < out.frames.len() && g < out.geometries.len(), "atomic of a part that is not there");
                out.atomics.push((f, g));
            }
            _ => {}
        }
    }
    Ok(out)
}

fn frames(d: &[u8], c: (u32, usize, usize), out: &mut Clump) -> Result<()> {
    let parts = inside(d, c);
    let head = parts.first().context("empty frame list")?.1;
    for i in 0..u32_at(d, head)? as usize {
        let mut r = Reader(d, head + 4 + 56 * i);
        let m: [f32; 12] = r.f()?;
        let parent = u32_at(d, r.1)? as i32;
        ensure!(parent < i as i32, "a frame comes before its parent");
        let matrix = std::array::from_fn(|k| if k % 4 == 3 { (k == 15) as u8 as f32 } else { m[k / 4 * 3 + k % 4] });
        let mut f = Frame { name: String::new(), parent: usize::try_from(parent).ok(), matrix, id: None, tag: None };
        for e in parts.get(i + 1).map(|&e| inside(d, e)).unwrap_or_default() {
            if e.0 == 0x11f {
                let (name, props) = user_data(d, e.1)?;
                f.name = name;
                f.tag = props.iter().find_map(|p| {
                    let (k, v) = p.split_once('=')?;
                    (k.trim() == "tag").then(|| v.trim().parse().ok())?
                });
            }
            if e.0 == 0x11e {
                f.id = Some(u32_at(d, e.1 + 4)?).filter(|&i| i != u32::MAX);
                for k in 0..u32_at(d, e.1 + 8)? as usize {
                    out.bones.push(u32_at(d, e.1 + 20 + 12 * k)?);
                }
            }
        }
        out.frames.push(f);
    }
    Ok(())
}

/// A world: its sectors as one mesh. A sector is 11 u32 (first material, triangles, vertices, a box, ..) then positions,
/// normals (4 x i8), colours, texture coordinates and triangles (three vertices, material), as the world's flags say.
pub fn world(d: &[u8]) -> Result<Geometry> {
    let w = *chunks(d, 0, d.len()).first().context("no chunk")?;
    ensure!(w.0 == 0xb, "not a world");
    let head = child(d, w, 1).context("world without its struct")?;
    let flags = u32_at(d, head.1 + 36)?;
    let mut g = Geometry { materials: materials(d, child(d, w, 8).context("no materials")?)?, ..Default::default() };
    let mut todo = inside(d, w);
    let mut found = [0, 0];
    while let Some(c) = todo.pop() {
        match c.0 {
            0xa => todo.extend(inside(d, c)), // a plane, with a sector on either side
            9 => {
                let s = child(d, c, 1).context("sector without its struct")?.1;
                let (first, tris, verts) = (u32_at(d, s)?, u32_at(d, s + 4)? as usize, u32_at(d, s + 8)? as usize);
                let base = g.pos.len();
                ensure!(base + verts <= 0x10000, "a world of more than 65536 vertices");
                let mut r = Reader(d, s + 44);
                g.pos.extend(r.many(verts, |r| r.f())?);
                if flags & 0x10 != 0 {
                    let n = r.many(verts, |r| r.b::<4>())?;
                    g.normal.extend(n.iter().map(|n| [0, 1, 2].map(|i| n[i] as i8 as f32 / 127.0)));
                }
                if flags & 8 != 0 {
                    g.color.extend(r.many(verts, |r| r.b())?);
                }
                for i in 0..(flags >> 16 & 0xff).max(flags >> 2 & 1) {
                    let uv = r.many(verts, |r| r.f())?;
                    if i == 0 {
                        g.uv.extend(uv);
                    }
                }
                for [a, b, c, m] in r.many(tris, |r| r.u16s())? {
                    ensure!([a, b, c].iter().all(|&v| (v as usize) < verts), "world triangle outside its sector");
                    g.tris.push(([a, b, c].map(|v| v + base as u16), m + first as u16));
                }
                found = [found[0] + tris, found[1] + verts];
            }
            _ => {}
        }
    }
    let want = [u32_at(d, head.1 + 16)? as usize, u32_at(d, head.1 + 20)? as usize];
    ensure!(found == want, "the world has {want:?} triangles and vertices, its sectors {found:?}");
    ensure!(g.tris.iter().all(|t| (t.1 as usize) < g.materials.len()), "world material that is not there");
    Ok(g)
}

pub struct Track {
    pub times: Vec<f32>,
    pub rot: Vec<[f32; 4]>,
    pub pos: Vec<[f32; 3]>,
}
pub struct Anim {
    pub seconds: f32,
    pub tracks: Vec<Track>,
}

/// RenderWare's 16-bit float: sign, 4 bits of exponent, 11 of fraction.
fn half(v: u16) -> f32 {
    let (sign, rest) = ((v as u32 & 0x8000) << 16, v as u32 & 0x7fff);
    f32::from_bits(sign | if rest == 0 { 0 } else { (rest << 12) + 0x3800_0000 })
}

/// u32 version, u32 kind, u32 keys, u32 flags, f32 seconds, then the keys. Kind 1, 36 bytes a key: f32 time, a rotation and a
/// position of f32, i32 the same bone's key before (x 36). Kind 2, 22 bytes: the same with 16-bit floats (x 24), and after
/// the keys an offset and a scale for the positions. The first keys are one for each bone at time 0; the others come in
/// the order the player needs them.
pub fn anim(d: &[u8]) -> Result<Anim> {
    let c = *chunks(d, 0, d.len()).first().context("no chunk")?;
    ensure!(c.0 == 0x1b, "not an animation");
    let (kind, n) = (u32_at(d, c.1 + 4)?, u32_at(d, c.1 + 8)? as usize);
    let (size, step, end) = match kind {
        1 => (36, 36, 0),
        2 => (22, 24, 24),
        _ => bail!("animation of kind {kind}"),
    };
    ensure!(c.2 == 20 + size * n + end, "animation of {n} keys has the wrong size");
    let small = kind == 2;
    let place: [f32; 6] = if small { Reader(d, c.1 + 20 + size * n).f()? } else { [0.0, 0.0, 0.0, 1.0, 1.0, 1.0] };
    let mut out = Anim { seconds: f32_at(d, c.1 + 16)?, tracks: Vec::new() };
    let mut bone = Vec::with_capacity(n);
    for i in 0..n {
        let k = c.1 + 20 + size * i;
        let t = f32_at(d, k)?;
        let mut r = Reader(d, k + 4);
        let v: [f32; 7] = if small { r.u16s()?.map(half) } else { r.f()? };
        let b = if t == 0.0 && bone.len() == out.tracks.len() {
            out.tracks.push(Track { times: vec![], rot: vec![], pos: vec![] });
            i
        } else {
            *bone.get(u32_at(d, r.1)? as usize / step).context("key follows one that is not there")?
        };
        bone.push(b);
        let len = v[..4].iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
        out.tracks[b].times.push(t);
        out.tracks[b].rot.push([0, 1, 2, 3].map(|i| v[i] / len));
        out.tracks[b].pos.push([0, 1, 2].map(|i| v[4 + i] * place[3 + i] + place[i]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_floats() {
        assert_eq!([half(0), half(0x7800), half(0xf800), half(0x7000)], [0.0, 1.0, -1.0, 0.5]);
    }

    #[test]
    fn animation_keys_find_their_bones() {
        // two bones at 0 s, then the second one's key and the first one's
        let mut d = [0x1bu32, 20 + 22 * 4 + 24, 0x1c02_000a, 0x100, 2, 4, 0].map(u32::to_le_bytes).concat();
        d.extend(1f32.to_le_bytes());
        for (t, x, before) in [(0f32, 0u16, 0u32), (0.0, 0x7800, 0), (0.5, 0x7000, 24), (1.0, 0xf800, 0)] {
            d.extend(t.to_le_bytes());
            d.extend([0, 0, 0, 0x7800, x, 0, 0].map(u16::to_le_bytes).concat());
            d.extend(before.to_le_bytes());
        }
        d.extend([10f32, 0.0, 0.0, 2.0, 1.0, 1.0].map(f32::to_le_bytes).concat());
        let a = anim(&d).unwrap();
        assert_eq!(a.tracks.iter().map(|t| t.times.clone()).collect::<Vec<_>>(), [[0.0, 1.0], [0.0, 0.5]]);
        assert_eq!(a.tracks[1].pos, [[12.0, 0.0, 0.0], [11.0, 0.0, 0.0]]);
        assert!(anim(&d[..80]).is_err());
    }
}
