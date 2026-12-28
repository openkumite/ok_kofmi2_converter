//! Writes glTF 2.0 binary files from RenderWare parts. The game measures in centimetres: the root node scales to metres.
use crate::rw::{Anim, Clump, Frame, Geometry, Material};
use crate::texture::{Alpha, Picture};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;

pub type Pictures = HashMap<String, Picture>;

const F32: u32 = 5126;
const U16: u32 = 5123;

#[derive(Default)]
pub struct Glb {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    pub nodes: Vec<Value>,
    meshes: Vec<Value>,
    materials: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
    skins: Vec<Value>,
    animations: Vec<Value>,
    /// What is written already, so that equal data is stored once.
    seen: HashMap<(Vec<u8>, String), usize>,
    material_of: HashMap<String, usize>,
    image_of: HashMap<String, (usize, Alpha)>,
    /// Names of textures that no dictionary had.
    pub missing: Vec<String>,
    /// Drawn with the light baked into its vertex colours (arenas and effects).
    pub unlit: bool,
}

fn raw<const N: usize>(v: &[[f32; N]]) -> Vec<u8> {
    v.as_flattened().iter().flat_map(|x| x.to_le_bytes()).collect()
}
/// The game multiplies colours as they are stored; glTF multiplies them as light.
fn linear(v: u8) -> u16 {
    ((v as f32 / 255.0).powf(2.2) * 65535.0).round() as u16
}

impl Glb {
    pub fn node(&mut self, node: Value, parent: Option<usize>) -> usize {
        self.nodes.push(node);
        let n = self.nodes.len() - 1;
        if let Some(p) = parent {
            match self.nodes[p]["children"].as_array_mut() {
                Some(c) => c.push(json!(n)),
                None => self.nodes[p]["children"] = json!([n]),
            }
        }
        n
    }

    fn view(&mut self, data: &[u8]) -> usize {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        self.views.push(json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": data.len()}));
        self.bin.extend(data);
        self.views.len() - 1
    }

    fn accessor(&mut self, data: Vec<u8>, count: usize, mut about: Value) -> usize {
        about["count"] = json!(count);
        let key = (data, about.to_string());
        if let Some(&a) = self.seen.get(&key) {
            return a;
        }
        about["bufferView"] = json!(self.view(&key.0));
        self.accessors.push(about);
        self.seen.insert(key, self.accessors.len() - 1);
        self.accessors.len() - 1
    }

    fn floats<const N: usize>(&mut self, v: &[[f32; N]], bounds: bool) -> usize {
        let kind = ["SCALAR", "VEC2", "VEC3", "VEC4", "MAT4"][if N == 16 { 4 } else { N - 1 }];
        let mut about = json!({"componentType": F32, "type": kind});
        if bounds {
            let of = |f: fn(f32, f32) -> f32, from: f32| -> Vec<f32> {
                (0..N).map(|i| v.iter().fold(from, |m, p| f(m, p[i]))).collect()
            };
            about["min"] = json!(of(f32::min, f32::INFINITY));
            about["max"] = json!(of(f32::max, f32::NEG_INFINITY));
        }
        self.accessor(raw(v), v.len(), about)
    }

    /// The picture's texture; `None` (and noted) if there is no such picture.
    fn texture(&mut self, name: &str, pics: &Pictures) -> Result<Option<(usize, Alpha)>> {
        if let Some(&t) = self.image_of.get(name) {
            return Ok(Some(t));
        }
        let Some(p) = pics.get(name) else {
            if !self.missing.iter().any(|m| m == name) {
                self.missing.push(name.into());
            }
            return Ok(None);
        };
        let view = self.view(&p.png()?);
        self.images.push(json!({"name": name, "bufferView": view, "mimeType": "image/png"}));
        self.textures.push(json!({"source": self.images.len() - 1}));
        let t = (self.textures.len() - 1, p.alpha());
        self.image_of.insert(name.into(), t);
        Ok(Some(t))
    }

    fn material(&mut self, m: &Material, clear: bool, pics: &Pictures) -> Result<usize> {
        let key = format!("{} {:?} {clear} {}", m.texture, m.color, m.uv_anim);
        if let Some(&i) = self.material_of.get(&key) {
            return Ok(i);
        }
        let c = m.color.map(|c| c as f32 / 255.0);
        let lin = [c[0].powf(2.2), c[1].powf(2.2), c[2].powf(2.2), c[3]];
        let mut pbr = json!({"baseColorFactor": lin, "metallicFactor": 0, "roughnessFactor": 0.85});
        let mut alpha = Alpha::Opaque;
        if !m.texture.is_empty()
            && let Some((t, a)) = self.texture(&m.texture, pics)?
        {
            pbr["baseColorTexture"] = json!({"index": t});
            alpha = a;
        }
        if clear || c[3] < 1.0 {
            alpha = Alpha::Blend;
        }
        // the PS2 draws both sides of every triangle
        let mut out = json!({"name": m.texture, "pbrMetallicRoughness": pbr, "doubleSided": true});
        match alpha {
            Alpha::Opaque => {}
            Alpha::Mask => {
                out["alphaMode"] = json!("MASK");
                out["alphaCutoff"] = json!(0.35);
            }
            Alpha::Blend => out["alphaMode"] = json!("BLEND"),
        }
        if self.unlit {
            out["extensions"] = json!({"KHR_materials_unlit": {}});
        }
        if !m.uv_anim.is_empty() {
            out["extras"] = json!({"uvAnim": m.uv_anim});
        }
        self.materials.push(out);
        self.material_of.insert(key, self.materials.len() - 1);
        Ok(self.materials.len() - 1)
    }

    pub fn mesh(&mut self, g: &Geometry, pics: &Pictures) -> Result<Option<usize>> {
        let mut prims = Vec::new();
        for (mi, m) in g.materials.iter().enumerate() {
            let (mut to, mut from, mut index) = (HashMap::new(), Vec::new(), Vec::new());
            for (t, _) in g.tris.iter().filter(|t| t.1 as usize == mi) {
                let p = t.map(|v| g.pos[v as usize]);
                if p[0] == p[1] || p[1] == p[2] || p[0] == p[2] {
                    continue; // joins of strips
                }
                for &v in t {
                    index.push(*to.entry(v).or_insert_with(|| {
                        from.push(v as usize);
                        from.len() as u16 - 1
                    }));
                }
            }
            if index.is_empty() {
                continue;
            }
            let pick = |v: &[[f32; 3]]| from.iter().map(|&i| v[i]).collect::<Vec<_>>();
            let mut attr = json!({"POSITION": self.floats(&pick(&g.pos), true)});
            if !g.normal.is_empty() && !self.unlit {
                let n: Vec<_> = pick(&g.normal)
                    .iter()
                    .map(|n| {
                        let l = n.iter().map(|x| x * x).sum::<f32>().sqrt();
                        if l > 1e-6 { n.map(|x| x / l) } else { [0.0, 1.0, 0.0] }
                    })
                    .collect();
                attr["NORMAL"] = json!(self.floats(&n, false));
            }
            if !g.uv.is_empty() {
                attr["TEXCOORD_0"] = json!(self.floats(&from.iter().map(|&i| g.uv[i]).collect::<Vec<_>>(), false));
            }
            let mut clear = false;
            if !g.color.is_empty() {
                let c: Vec<u8> = from
                    .iter()
                    .flat_map(|&i| {
                        let [r, gr, b, a] = g.color[i];
                        clear |= a < 255;
                        [linear(r), linear(gr), linear(b), a as u16 * 257]
                    })
                    .flat_map(u16::to_le_bytes)
                    .collect();
                attr["COLOR_0"] = json!(self.accessor(
                    c,
                    from.len(),
                    json!({"componentType": U16, "normalized": true, "type": "VEC4"})
                ));
            }
            if let Some(s) = &g.skin {
                // glTF wants the bones of weight 0 to be 0, and weights that add up to 1
                let (mut joints, mut weights) = (Vec::new(), Vec::new());
                for &i in &from {
                    let sum: f32 = s.weights[i].iter().sum();
                    ensure!(sum > 0.01, "vertex without a bone");
                    for k in 0..4 {
                        let w = s.weights[i][k] / sum;
                        joints.push(if w > 0.0 { s.joints[i][k] } else { 0 });
                        weights.push(w);
                    }
                }
                attr["JOINTS_0"] =
                    json!(self.accessor(joints, from.len(), json!({"componentType": 5121, "type": "VEC4"})));
                attr["WEIGHTS_0"] = json!(self.floats(weights.as_chunks::<4>().0, false));
            }
            let count = index.len();
            let index = self.accessor(
                index.iter().flat_map(|i: &u16| i.to_le_bytes()).collect(),
                count,
                json!({"componentType": U16, "type": "SCALAR"}),
            );
            let material = self.material(m, clear, pics)?;
            let mut prim = json!({"attributes": attr, "indices": index, "material": material});
            if !g.morphs.is_empty() {
                prim["targets"] = g
                    .morphs
                    .iter()
                    .map(|t| {
                        json!({"POSITION": self.floats(&pick(&t.pos), true), "NORMAL": self.floats(&pick(&t.normal), false)})
                    })
                    .collect();
            }
            prims.push(prim);
        }
        if prims.is_empty() {
            return Ok(None);
        }
        let mut mesh = json!({"name": g.name, "primitives": prims});
        if !g.morphs.is_empty() {
            mesh["weights"] = json!(vec![0; g.morphs.len()]);
            mesh["extras"] = json!({"targetNames": g.morphs.iter().map(|m| &m.name).collect::<Vec<_>>()});
        }
        self.meshes.push(mesh);
        Ok(Some(self.meshes.len() - 1))
    }

    /// Adds a clump's frames from `first` on under `parent` and those meshes that `keep` wants; returns each frame's node.
    /// Frames that lose their parent (before `first`) hang on `parent`.
    pub fn clump(
        &mut self,
        c: &Clump,
        first: usize,
        parent: usize,
        prefix: &str,
        pics: &Pictures,
        keep: impl Fn(&Geometry) -> bool,
    ) -> Result<Vec<Option<usize>>> {
        let mut node = vec![None; c.frames.len()];
        for (i, f) in c.frames.iter().enumerate().skip(first) {
            let up = f.parent.and_then(|p| node[p]).unwrap_or(parent);
            let name = if f.name.is_empty() { format!("{prefix}frame{i}") } else { format!("{prefix}{}", f.name) };
            // what an animation moves must be told as position and turn
            let mut n = if f.id.is_some() && !c.bones.is_empty() { pose(f) } else { json!({"matrix": f.matrix}) };
            n["name"] = json!(name);
            node[i] = Some(self.node(n, Some(up)));
        }
        for &(f, g) in &c.atomics {
            let g = &c.geometries[g];
            if !keep(g) {
                continue;
            }
            let Some(mesh) = self.mesh(g, pics)? else { continue };
            let mut n = json!({"name": format!("{prefix}{}", g.name), "mesh": mesh});
            if let Some(s) = &g.skin {
                let joints = (0..s.inverse_bind.len())
                    .map(|b| c.bone_frame(b).and_then(|f| node[f]).with_context(|| format!("no bone {b}")))
                    .collect::<Result<Vec<_>>>()?;
                let ibm = self.floats(&s.inverse_bind, false);
                let skin = json!({"joints": joints, "inverseBindMatrices": ibm});
                n["skin"] = json!(self.skins.iter().position(|s| *s == skin).unwrap_or_else(|| {
                    self.skins.push(skin);
                    self.skins.len() - 1
                }));
                // a skinned mesh stands where its bones are, whatever node holds it
                self.node(n, Some(0));
            } else {
                self.node(n, node[f].or(Some(parent)));
            }
        }
        Ok(node)
    }

    /// Each part is an animation and what its bones move.
    pub fn animation(&mut self, name: &str, parts: &[(&Anim, &[Option<usize>])]) {
        let (mut samplers, mut channels) = (Vec::new(), Vec::new());
        for (t, &n) in parts.iter().flat_map(|(a, node)| a.tracks.iter().zip(*node)) {
            let Some(n) = n else { continue };
            let mut add = |me: &mut Self, path: &str, times: &[f32], output: usize| {
                let times: Vec<[f32; 1]> = times.iter().map(|&t| [t]).collect();
                samplers.push(json!({"input": me.floats(&times, true), "output": output}));
                channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": n, "path": path}}));
            };
            // keys may repeat a time at the end; glTF wants them to grow
            let keep: Vec<usize> =
                (0..t.times.len()).filter(|&i| i + 1 == t.times.len() || t.times[i] < t.times[i + 1]).collect();
            let still = |near: &dyn Fn(usize) -> bool| keep.iter().all(|&i| near(i));
            let times: Vec<f32> = keep.iter().map(|&i| t.times[i]).collect();
            let one = still(&|i| (0..4).all(|k| (t.rot[i][k] - t.rot[0][k]).abs() < 2e-4));
            let used = if one { &keep[..1] } else { &keep[..] };
            let q: Vec<u8> = used
                .iter()
                .flat_map(|&i| t.rot[i])
                .flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
                .collect();
            let out = self.accessor(q, used.len(), json!({"componentType": 5122, "normalized": true, "type": "VEC4"}));
            add(self, "rotation", if one { &[0.0] } else { &times }, out);
            let one = still(&|i| (0..3).all(|k| (t.pos[i][k] - t.pos[0][k]).abs() < 0.02));
            let used = if one { &keep[..1] } else { &keep[..] };
            let p: Vec<[f32; 3]> = used.iter().map(|&i| t.pos[i]).collect();
            let out = self.floats(&p, false);
            add(self, "translation", if one { &[0.0] } else { &times }, out);
        }
        if !channels.is_empty() {
            self.animations.push(json!({"name": name, "samplers": samplers, "channels": channels}));
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut j = json!({
            "asset": {"version": "2.0", "generator": "kofmi2_convert"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": self.nodes,
            "buffers": [{"byteLength": self.bin.len()}],
        });
        for (key, list) in [
            ("bufferViews", self.views),
            ("accessors", self.accessors),
            ("meshes", self.meshes),
            ("materials", self.materials),
            ("images", self.images),
            ("textures", self.textures),
            ("skins", self.skins),
            ("animations", self.animations),
        ] {
            if !list.is_empty() {
                j[key] = json!(list); // glTF allows no empty lists
            }
        }
        if self.unlit {
            j["extensionsUsed"] = json!(["KHR_materials_unlit"]);
        }
        let mut text = j.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut out = b"glTF".to_vec();
        out.extend([2, 28 + (text.len() + self.bin.len()) as u32, text.len() as u32].map(u32::to_le_bytes).concat());
        out.extend(b"JSON");
        out.extend(text);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        out
    }
}

/// A frame as a position and a turn (bones have no scale).
fn pose(f: &Frame) -> Value {
    let m = &f.matrix;
    let at = |r: usize, c: usize| m[c * 4 + r];
    // the largest of the four is found first, so that the division is safe
    let four = [
        1.0 + at(0, 0) - at(1, 1) - at(2, 2),
        1.0 - at(0, 0) + at(1, 1) - at(2, 2),
        1.0 - at(0, 0) - at(1, 1) + at(2, 2),
        1.0 + at(0, 0) + at(1, 1) + at(2, 2),
    ];
    let big = (0..4).max_by(|&a, &b| four[a].total_cmp(&four[b])).unwrap_or(3);
    let (xy, xz, yz) = (at(0, 1) + at(1, 0), at(0, 2) + at(2, 0), at(1, 2) + at(2, 1));
    let (wx, wy, wz) = (at(2, 1) - at(1, 2), at(0, 2) - at(2, 0), at(1, 0) - at(0, 1));
    let q = match big {
        0 => [four[0], xy, xz, wx],
        1 => [xy, four[1], yz, wy],
        2 => [xz, yz, four[2], wz],
        _ => [wx, wy, wz, four[3]],
    };
    let len = q.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
    json!({"translation": [m[12], m[13], m[14]], "rotation": q.map(|x| x / len)})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns() {
        // a quarter turn about y: x goes to -z
        let mut f = Frame {
            name: String::new(),
            parent: None,
            matrix: [0., 0., -1., 0., 0., 1., 0., 0., 1., 0., 0., 0., 5., 6., 7., 1.],
            id: None,
            tag: None,
        };
        let q = |f: &Frame| -> Vec<f64> {
            pose(f)["rotation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
        };
        let close = |a: Vec<f64>, b: [f64; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
        let h = 0.5f64.sqrt();
        assert!(close(q(&f), [0.0, h, 0.0, h]));
        // half a turn about z, where w is 0
        f.matrix = [-1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        assert!(close(q(&f), [0.0, 0.0, 1.0, 0.0]));
    }
}
