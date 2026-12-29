//! What a fighter can do: the commands, the motion each starts, and when and how that motion hits.
//!
//! - `plNN_1p_dat.pak` block 0, the commands as a tree. A node: u16 count, u16, then 16 bytes an entry: u8 direction (0x10
//!   up, 0x20 forward, 0x40 down, 0x80 back), u8 button (0x80 LP, 0x10 HP, 0x40 LK, 0x20 HK), u16 flags (bit 0: held), u32,
//!   u32 the next node from this entry or -1 at the end of a command, whose last 4 bytes are its number, its class (1
//!   normal, 8 and up special, 20 super), u8, and the command it must follow (255: none; from 128 on: a state).
//! - Block 1, how motion 225 + n hits, 18 bytes each: u8 how to guard (0 any way, 1 standing, 2 crouching), u8 where (0
//!   head, 1 body, 2 legs), u8 reaction (0, 3, 6, 9: staggers of growing strength; from 18 on: falls), u8, u8, u8 damage,
//!   4 bytes, u8 knock, 2 bytes, u8 how much power it brings, ...
//! - `plNN_cmd00.pak` block n, what happens in motion n: u16 frame, u16 count, u32 size, then `count` events: u16 length,
//!   u8 kind, u8 phase (1 on, 255 during, 0 off), u16, u16, and the rest. Kinds: 2 a hit (u32 which limbs), 4 the hips' place
//!   (f32 forward, side, up in cm), 10 a sound (the first u16: up to 0xff the fighter's own, from 0x100 the common ones),
//!   15 an effect, 0x23 from here on the next move may start.
//! - The program has a table of functions for each fighter, by command number, 8 bytes each; the first three are the same
//!   for all. The motion is a constant in the function's code.
use crate::archive::{Disc, f32_at, u16_at, u32_at};
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The motion of the first hit record.
const FIRST: usize = 225;
const PROGRAM: &str = "SLES_542.55";
/// Where the program is in memory, less where it is in its file.
pub const BASE: u32 = 0x100000 - 0x80;
/// Dash, backstep and high jump, which start every table (at every other word).
const COMMON: [u32; 3] = [0x394760, 0x394290, 0x395c30];
/// `jr ra`, the end of a function.
pub const RETURN: u32 = 0x03e00008;

/// The fighter of table `n`: the program was linked in the order of its files' names, letters before digits.
fn owner(n: usize) -> usize {
    match n {
        1..=6 => n + 9,
        7..=15 => n - 6,
        20..=25 => n + 6,
        26..=31 => n - 6,
        _ => n,
    }
}

/// The program's words and where each fighter's table is.
pub struct Program {
    words: Vec<u32>,
    tables: Vec<usize>,
}

impl Program {
    pub fn open(disc: &Disc) -> Result<Program> {
        let p = Program::read(&disc.file(PROGRAM)?);
        ensure!(p.tables.len() == 38, "{PROGRAM} has {} tables of moves, not 38", p.tables.len());
        Ok(p)
    }

    fn read(d: &[u8]) -> Program {
        let words: Vec<u32> = d.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        let tables =
            (0..words.len().saturating_sub(4)).filter(|&i| (0..3).all(|k| words[i + 2 * k] == COMMON[k])).collect();
        Program { words, tables }
    }

    #[cfg(test)]
    pub fn of(words: &[u32]) -> Program {
        Program { words: words.to_vec(), tables: vec![] }
    }

    /// The word at an address.
    pub fn word(&self, at: u32) -> Result<u32> {
        let i = at.checked_sub(BASE).filter(|i| i % 4 == 0).and_then(|i| self.words.get(i as usize / 4));
        i.copied().with_context(|| format!("no word at {at:#x} of the program"))
    }

    /// How many stocks of power command `id` of fighter `who` costs.
    fn cost(&self, who: usize, id: usize) -> u32 {
        let table = (0..self.tables.len()).find(|&t| owner(t) == who).map(|t| self.tables[t]);
        let condition = table.and_then(|t| self.words.get(t + 2 * id + 1));
        condition.map_or(0, |&c| crate::profile::cost(self, c))
    }

    /// The motions that command `id` of fighter `who` starts, in the order of the code.
    fn motions(&self, who: usize, id: usize) -> Vec<usize> {
        let table = (0..self.tables.len()).find(|&t| owner(t) == who).map(|t| self.tables[t]);
        let function = table.and_then(|t| self.words.get(t + 2 * id)).map(|&a| a.wrapping_sub(BASE) as usize / 4);
        let code = function.and_then(|f| self.words.get(f..)).unwrap_or_default();
        // addiu register, zero, constant
        let constant = |w: &u32| (w >> 21 == 0x120).then_some((w & 0xffff) as usize);
        code.iter().take(3072).take_while(|w| **w != RETURN).filter_map(constant).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Command {
    /// Direction as on a number pad for a fighter who looks right, buttons (1 LP, 2 HP, 4 LK, 8 HK), flags.
    steps: Vec<(u8, u8, u16)>,
    id: u8,
    class: u8,
    after: u8,
}

fn commands(d: &[u8], node: usize, path: &[(u8, u8, u16)], out: &mut Vec<Command>) -> Result<()> {
    ensure!(path.len() < 16, "the commands go round in a circle");
    for i in 0..u16_at(d, node)? as usize {
        let at = node + 4 + 16 * i;
        let e = d.get(at..at + 16).context("a command outside its block")?;
        let way = |plus, minus| i8::from(e[0] & plus != 0) - i8::from(e[0] & minus != 0);
        let direction = (5 + way(0x20, 0x80) + 3 * way(0x10, 0x40)) as u8;
        let buttons =
            [(0x80, 1), (0x10, 2), (0x40, 4), (0x20, 8)].iter().filter(|b| e[1] & b.0 != 0).map(|b| b.1).sum();
        let mut path = path.to_vec();
        path.push((direction, buttons, u16_at(e, 2)?));
        match u32_at(e, 8)? {
            u32::MAX => out.push(Command { steps: path, id: e[12], class: e[13], after: e[15] }),
            next => commands(d, at + next as usize, &path, out)?,
        }
    }
    Ok(())
}

#[derive(Default, Debug, PartialEq)]
struct Script {
    /// First frame, the one after the last, limbs.
    hits: Vec<(u16, u16, u32)>,
    /// How far forward the hips are at each frame (cm).
    path: Vec<i32>,
    sounds: Vec<(u16, u16)>,
    effect: Option<u16>,
    open: Option<u16>,
}

fn script(d: &[u8]) -> Result<Script> {
    let (mut s, mut at, mut last) = (Script::default(), 0, 0);
    if d.starts_with(b"PK\0") {
        return Ok(s); // a packed block with nothing in it
    }
    while at + 8 <= d.len() {
        let (frame, count) = (u16_at(d, at)?, u16_at(d, at + 2)?);
        at += 8;
        last = frame;
        for _ in 0..count {
            let size = u16_at(d, at)? as usize;
            let e = d.get(at..at + size).filter(|e| e.len() >= 8).context("an event outside its block")?;
            at += size;
            match (e[2], e[3]) {
                // a few name no limb
                (2, 1) => s.hits.push((frame, u16::MAX, u32_at(e, 8).unwrap_or(0))),
                (2, 0) => {
                    if let Some(h) = s.hits.iter_mut().find(|h| h.1 == u16::MAX) {
                        h.1 = frame;
                    }
                }
                (4, _) => {
                    let to = f32_at(e, 4)?.round() as i32;
                    s.path.resize(frame as usize + 1, s.path.last().copied().unwrap_or(to));
                    s.path[frame as usize] = to;
                }
                (10, 1) => s.sounds.push((frame, u16_at(e, 4)?)),
                (15, 1) => s.effect = s.effect.or(Some(frame)),
                (0x23, 1) => s.open = s.open.or(Some(frame)),
                _ => {}
            }
        }
    }
    s.hits.iter_mut().filter(|h| h.1 == u16::MAX).for_each(|h| h.1 = last);
    Ok(s)
}

/// `{"commands": [{"id", "class", "after", "steps": [[direction, buttons, flags]..], "motion", "cost"}], "motions": {"225":
/// {"guard", "part", "reaction", "damage", "knock", "power", "hits": [[on, off, limbs]..], "path", "sounds", "effect", "open"}}}`.
/// Commands whose function names no motion that fighter `n` has are left out.
pub fn fighter(disc: &Disc, program: &Program, n: usize) -> Result<Value> {
    let code = format!("pl{n:02x}");
    let dat = disc.pak("PLAYER", &format!("{code}_1p_dat.pak"))?.blocks;
    let scripts = disc.pak("PLAYER", &format!("{code}_cmd00.pak"))?.blocks;
    let (tree, hits) = (dat.get(&0).context("no commands")?, dat.get(&1).context("no hits")?);
    let mut list = Vec::new();
    commands(tree, 0, &[], &mut list)?;
    let mut motions: BTreeMap<u8, Option<usize>> = BTreeMap::new();
    for c in &list {
        let first = || program.motions(n, c.id as usize).into_iter().find(|m| *m > 240 && scripts.contains_key(m));
        motions.entry(c.id).or_insert_with(first);
    }
    let known: Vec<Value> = list
        .iter()
        .filter_map(|c| {
            let motion = motions[&c.id]?;
            let cost = program.cost(n, c.id as usize);
            Some(json!({"id": c.id, "class": c.class, "after": c.after, "steps": c.steps, "motion": motion, "cost": cost}))
        })
        .collect();
    let mut about = Map::new();
    for (&i, block) in &scripts {
        let s = script(block).with_context(|| format!("{code} script {i}"))?;
        let mut m = json!({});
        if let Some(r) = i.checked_sub(FIRST).and_then(|k| hits.get(18 * k..18 * k + 18)) {
            m = json!({"guard": r[0], "part": r[1], "reaction": r[2], "damage": r[5], "knock": r[10], "power": r[13]});
        }
        if !s.hits.is_empty() {
            m["hits"] = json!(s.hits);
        }
        if s.path.iter().any(|x| x.abs() > 2) {
            m["path"] = json!(s.path);
        }
        if !s.sounds.is_empty() {
            m["sounds"] = json!(s.sounds);
        }
        for (name, frame) in [("effect", s.effect), ("open", s.open)] {
            if frame.is_some() {
                m[name] = json!(frame);
            }
        }
        about.insert(i.to_string(), m);
    }
    let lost: BTreeSet<u8> = motions.iter().filter(|m| m.1.is_none()).map(|m| *m.0).collect();
    Ok(json!({"commands": known, "motions": about, "unknown": lost}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(direction: u8, button: u8, next: u32, tail: [u8; 4]) -> Vec<u8> {
        let mut e = vec![direction, button, 0, 0, 0, 0, 0, 0];
        e.extend(next.to_le_bytes());
        e.extend(tail);
        e
    }

    #[test]
    fn tree() {
        // 2, 3, 6+LP is command 5, and 2+HK command 30 after command 5
        let mut d = vec![1, 0, 0, 0];
        d.extend(entry(0x40, 0, 16, [0; 4]));
        d.extend([2, 0, 0, 0]);
        d.extend(entry(0x60, 0, 32, [0; 4]));
        d.extend(entry(0x40, 0x20, u32::MAX, [30, 1, 0, 5]));
        d.extend([1, 0, 0, 0]);
        d.extend(entry(0x20, 0x80, u32::MAX, [5, 8, 0, 255]));
        let mut out = Vec::new();
        commands(&d, 0, &[], &mut out).unwrap();
        let special = Command { steps: vec![(2, 0, 0), (3, 0, 0), (6, 1, 0)], id: 5, class: 8, after: 255 };
        let sweep = Command { steps: vec![(2, 0, 0), (2, 8, 0)], id: 30, class: 1, after: 5 };
        assert_eq!(out, [special, sweep]);
        d.truncate(d.len() - 1);
        assert!(commands(&d, 0, &[], &mut out).is_err());
    }

    #[test]
    fn events() {
        let event = |kind, phase, rest: &[u8]| {
            let mut e = vec![4 + rest.len() as u8, 0, kind, phase];
            e.extend(rest);
            e
        };
        let place = |x: f32| event(4, 255, &[&x.to_le_bytes()[..], &[0; 8]].concat());
        let mut d = Vec::new();
        for (frame, list) in [
            (0u8, vec![place(0.0)]),
            (3, vec![event(2, 1, &[0, 0, 0, 0, 0x70, 0, 0, 0]), event(10, 1, &[2, 1, 0, 0x64]), place(9.6)]),
            (5, vec![event(2, 0, &[0; 8]), event(0x23, 1, &[0; 4])]),
        ] {
            d.extend([frame, 0, list.len() as u8, 0, 0, 0, 0, 0]);
            d.extend(list.concat());
        }
        let s = script(&d).unwrap();
        assert_eq!(s.hits, [(3, 5, 0x70)]);
        assert_eq!(s.path, [0, 0, 0, 10]);
        assert_eq!((s.sounds, s.effect, s.open), (vec![(3, 0x102)], None, Some(5)));
        assert!(script(&d[..d.len() - 2]).is_err());
    }

    #[test]
    fn program() {
        let mut w = vec![0u32; 32];
        w.extend([0x24050135, 0, RETURN, 0x24050136]); // addiu a1, zero, 309
        let table = [COMMON[0], 0, COMMON[1], 0, COMMON[2], 0, BASE + 32 * 4, 0];
        w.extend(table);
        let p = Program::read(&w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>());
        assert_eq!(p.tables, [36]);
        assert_eq!(p.motions(0, 3), [309]);
        assert!(p.motions(0, 4000).is_empty() && p.motions(5, 3).is_empty());
        assert_eq!((0..38).map(owner).collect::<BTreeSet<_>>().len(), 38);
    }
}
