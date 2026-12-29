//! What a fighter can do: the commands, the motion each starts, and when and how that motion hits.
//!
//! - `plNN_1p_dat.pak` block 0, the commands as a tree. A node: u16 count, u16, then 16 bytes an entry: u8 direction (0x10
//!   up, 0x20 forward, 0x40 down, 0x80 back), u8 button (0x80 LP, 0x10 HP, 0x40 LK, 0x20 HK), u16 flags (bit 0: held), u32,
//!   u32 the next node from this entry or -1 at the end of a command, whose last 4 bytes are its number, its class (1
//!   normal, 8 and up special, 20 super), u8, and the command it must follow (255: none; from 128 on: a state).
//! - Block 1, the hits, 18 bytes each, by the numbers that the scripts give them: u8 how to guard (0 any way, 1 standing, 2
//!   crouching), u8 where (0 head, 1 body, 2 legs), u8 reaction (0, 3, 6, 9: staggers of growing strength; from 18 on:
//!   falls), u8 of what (0 a blow, 1 and 3 burning, 4 Kyo's fire, 7 Iori's, ...), u8, u8 damage, u8 what a guard lets
//!   through, 3 bytes, i16 knock, u8, u8 how much power it brings, ...
//! - `plNN_cmd00.pak` block n, what happens in motion n: u16 frame, u16 count, u32 size, then `count` events: u16 length,
//!   u8 kind, u8 phase (1 on, 255 during, 0 off), and the rest. Kinds: 2 a hit (u16 which, u16 of which
//!   fighter's, u32 with what limbs), 4 the hips'
//!   place (f32 forward, side, up in cm), 10 a sound (u8 which of a set, u8 the set: 0 and 1 the fighter's own, from 0x80 on
//!   the common ones; u8; u8 volume), 15 an effect (u8 whose: 0 a common one, else fighter less 1; u8 which, u16, u32, then
//!   floats: forward, up, side in cm, and what is its own), 17 the opponent is held (their motion starts with it), 24 a
//!   limb leaves a trail (u8 which), 0x23 from here on the next move may start.
//! - Of a throw the motions after it are the opponent's: a man's, a woman's, and one of the larger skeleton.
//! - The program has a table of functions for each fighter, by command number, 8 bytes each; the first three are the same
//!   for all. The motion is a constant in the function's code.
use crate::archive::{Disc, f32_at, u16_at, u32_at};
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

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
    /// First frame, the one after the last, limbs, which record.
    hits: Vec<(u16, u16, u32, u32)>,
    /// How far forward the hips are at each frame (cm).
    path: Vec<i32>,
    /// The same to the side and up, for who is thrown.
    side: Vec<i32>,
    up: Vec<i32>,
    /// Frame, number, loudness (100: as it is).
    sounds: Vec<(u16, u16, u8)>,
    /// Frame, whose, which, place (cm) and what the effect knows of itself.
    effects: Vec<(u16, u8, u8, Vec<f32>)>,
    /// First frame, the one after the last, limb.
    trails: Vec<(u16, u16, u8)>,
    hold: Option<(u16, u16)>,
    open: Option<u16>,
}

/// The event is over: of those of its kind that go on, the first.
fn close<'a>(ends: impl Iterator<Item = &'a mut u16>, frame: u16) {
    if let Some(e) = ends.into_iter().find(|e| **e == u16::MAX) {
        *e = frame;
    }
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
                (2, 1) => s.hits.push((frame, u16::MAX, u32_at(e, 8).unwrap_or(0), u32_at(e, 4)?)),
                (2, 0) => close(s.hits.iter_mut().map(|h| &mut h.1), frame),
                (4, _) => {
                    for (k, path) in [&mut s.path, &mut s.side, &mut s.up].into_iter().enumerate() {
                        let to = f32_at(e, 4 + 4 * k)?.round() as i32;
                        path.resize(frame as usize + 1, path.last().copied().unwrap_or(to));
                        path[frame as usize] = to;
                    }
                }
                (10, 1) => s.sounds.push((frame, u16_at(e, 4)?, e[7])),
                (15, 1) => {
                    let mut about: Vec<f32> =
                        e[12.min(e.len())..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                    about.truncate(about.iter().rposition(|x| *x != 0.).map_or(0, |n| n + 1).max(3));
                    s.effects.push((frame, e[4], e[5], about));
                }
                (17, 1) => s.hold = Some((frame, u16::MAX)),
                (17, 0) => close(s.hold.iter_mut().map(|h| &mut h.1), frame),
                (24, 1) => s.trails.push((frame, u16::MAX, e[4])),
                (24, 0) => close(s.trails.iter_mut().filter(|t| t.2 == e[4]).map(|t| &mut t.1), frame),
                (0x23, 1) => s.open = s.open.or(Some(frame)),
                _ => {}
            }
        }
    }
    let ends = s.hits.iter_mut().map(|h| &mut h.1).chain(s.trails.iter_mut().map(|t| &mut t.1));
    ends.chain(s.hold.iter_mut().map(|h| &mut h.1)).filter(|e| **e == u16::MAX).for_each(|e| *e = last);
    Ok(s)
}

/// The throws among a fighter's motions and what each does to a man, a woman and a large one. `other`: whether a motion is
/// for a skeleton of the other size, which tells the opponents' motions from the fighter's own; `large`: whose own is that one.
fn throws(other: &BTreeMap<usize, bool>, large: bool) -> BTreeMap<usize, [usize; 3]> {
    let is = |m: usize, way: bool| other.get(&m) == Some(&way);
    let mut all: BTreeMap<usize, [usize; 3]> =
        [(76, [77, 85, 86]), (78, [79, 87, 88]), (80, [81, 89, 90])].into_iter().filter(|t| is(t.0, false)).collect();
    all.retain(|_, v| v.iter().all(|m| other.contains_key(m)));
    let grab = |m: &usize| {
        let after = [is(m + 1, large), is(m + 2, large), is(m + 3, !large)];
        *m > 240 && is(*m, false) && after == [true; 3]
    };
    all.extend(other.keys().copied().filter(grab).map(|m| (m, [m + 1, m + 2, m + 3])));
    all
}

/// Whether the opponent of a throw is where it hits. In a few rushes that end in one the thrower runs far past the place: they
/// strike on their way, and the opponent's motion is only for the end.
fn meets(own: &Script, victim: &Script) -> bool {
    let at = |s: &Script, f: u16| s.path.get(f as usize).or(s.path.last()).copied().unwrap_or(0);
    let from = own.hold.map_or(0, |h| h.0);
    own.hits.iter().all(|h| (at(own, h.0) - at(victim, h.0.saturating_sub(from))).abs() < 250)
}

/// The throw that goes on from a command's motion: the next one, if no other command starts between them.
fn leads(starts: &BTreeSet<usize>, throws: &BTreeMap<usize, [usize; 3]>, motion: usize) -> Option<usize> {
    let next = starts.range(motion + 1..).next().copied().unwrap_or(usize::MAX);
    let (throw, _) = throws.range(motion..next.min(motion + 8)).next()?;
    (*throw != motion).then_some(*throw)
}

/// `{"commands": [{"id", "class", "after", "steps": [[direction, buttons, flags]..], "motion", "cost", "then" (the throw that
/// it goes on with)}], "blows": [{"guard", "part", "reaction", "of", "damage", "through", "knock", "power"}..], "motions":
/// {"225": {"hits": [[on, off, limbs, blow]..], "path", "side", "up", "sounds", "effects", "trails", "hold", "open", "victims"}}}`.
/// `other`: the fighter's motions, and whether each is for a skeleton of the other size. Commands whose function names no
/// motion that fighter `n` has are left out.
pub fn fighter(disc: &Disc, program: &Program, n: usize, other: &BTreeMap<usize, bool>, large: bool) -> Result<Value> {
    let code = format!("pl{n:02x}");
    let dat = disc.pak("PLAYER", &format!("{code}_1p_dat.pak"))?.blocks;
    let scripts = disc.pak("PLAYER", &format!("{code}_cmd00.pak"))?.blocks;
    let (tree, hits) = (dat.get(&0).context("no commands")?, dat.get(&1).context("no hits")?);
    let mut list = Vec::new();
    commands(tree, 0, &[], &mut list)?;
    let throws = throws(other, large);
    let read = |m: usize| scripts.get(&m).map(|b| script(b)).transpose().map(Option::unwrap_or_default);
    let mut held = BTreeMap::new();
    for (&m, v) in &throws {
        if m < 240 || meets(&read(m)?, &read(v[if large { 2 } else { 0 }])?) {
            held.insert(m, *v);
        }
    }
    let mut motions: BTreeMap<u8, Option<usize>> = BTreeMap::new();
    for c in &list {
        // a few name a motion of another skeleton
        let first = || program.motions(n, c.id as usize).into_iter().find(|m| *m > 240 && other.get(m) == Some(&false));
        motions.entry(c.id).or_insert_with(first);
    }
    let starts: BTreeSet<usize> = motions.values().flatten().copied().collect();
    let known: Vec<Value> = list
        .iter()
        .filter_map(|c| {
            let motion = motions[&c.id]?;
            let cost = program.cost(n, c.id as usize);
            let mut v = json!({"id": c.id, "class": c.class, "after": c.after, "steps": c.steps, "motion": motion, "cost": cost});
            if let Some(m) = leads(&starts, &throws, motion) {
                v["then"] = json!(m);
            }
            Some(v)
        })
        .collect();
    let blow = |r: &[u8; 18]| {
        let knock = i16::from_le_bytes([r[10], r[11]]);
        json!({"guard": r[0], "part": r[1], "reaction": r[2], "of": r[3], "damage": r[5], "through": r[6], "knock": knock,
            "power": r[13]})
    };
    let mut blows: Vec<Value> = hits.as_chunks::<18>().0.iter().map(blow).collect();
    // those of others that scripts name, after the fighter's own
    let mut borrowed: BTreeMap<u32, usize> = BTreeMap::new();
    let mut which = |id: u32| -> Result<Option<usize>> {
        let (who, k) = ((id >> 16) as usize, (id & 0xffff) as usize);
        if who == n {
            return Ok((k < hits.len() / 18).then_some(k));
        }
        if let Some(&at) = borrowed.get(&id) {
            return Ok(Some(at));
        }
        // two scripts name nobody's
        if who >= 38 {
            return Ok(None);
        }
        let theirs = disc.pak("PLAYER", &format!("pl{who:02x}_1p_dat.pak"))?.blocks;
        let Some(r) = theirs.get(&1).and_then(|d| d.as_chunks::<18>().0.get(k)) else { return Ok(None) };
        blows.push(blow(r));
        borrowed.insert(id, blows.len() - 1);
        Ok(Some(blows.len() - 1))
    };
    let mut about = Map::new();
    let thrown: BTreeSet<usize> = held.values().flatten().copied().collect();
    for (&i, block) in &scripts {
        let s = script(block).with_context(|| format!("{code} script {i}"))?;
        let mut hits = Vec::new();
        for h in &s.hits {
            hits.extend(which(h.3)?.map(|k| (h.0, h.1, h.2, k)));
        }
        let mut m = json!({});
        let lists = [
            ("hits", json!(hits)),
            ("sounds", json!(s.sounds)),
            ("effects", json!(s.effects)),
            ("trails", json!(s.trails)),
        ];
        for (name, list) in lists {
            if list != json!([]) {
                m[name] = list;
            }
        }
        for (name, path) in [("path", &s.path), ("side", &s.side), ("up", &s.up)] {
            if path.iter().any(|x| x.abs() > 2) && (name == "path" || thrown.contains(&i)) {
                m[name] = json!(path);
            }
        }
        if let Some(open) = s.open {
            m["open"] = json!(open);
        }
        if let Some(v) = held.get(&i) {
            m["victims"] = json!(v);
            // the few plain ones that do not say hold when most do, the others from the start
            let from = [(76, 17), (78, 11)].iter().find(|d| d.0 == i).map_or(0, |d| d.1);
            m["hold"] = json!(s.hold.unwrap_or((from, u16::MAX)));
        }
        about.insert(i.to_string(), m);
    }
    let lost: BTreeSet<u8> = motions.iter().filter(|m| m.1.is_none()).map(|m| *m.0).collect();
    Ok(json!({"commands": known, "blows": blows, "motions": about, "unknown": lost}))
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
        let floats = [15f32, 110., 0., 8., 0.].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
        let fire = event(15, 1, &[&[12, 3, 0, 0, 0, 0, 0, 0][..], &floats].concat());
        let mut d = Vec::new();
        for (frame, list) in [
            (0u8, vec![place(0.0)]),
            (3, vec![event(2, 1, &[7, 0, 0, 0, 0x70, 0, 0, 0]), event(10, 1, &[2, 1, 0, 0x64]), place(9.6)]),
            (4, vec![event(24, 1, &[8, 0, 0, 0]), event(17, 1, &[0; 8]), fire]),
            (5, vec![event(2, 0, &[0; 8]), event(0x23, 1, &[0; 4]), event(24, 0, &[8, 0, 0, 0])]),
        ] {
            d.extend([frame, 0, list.len() as u8, 0, 0, 0, 0, 0]);
            d.extend(list.concat());
        }
        let s = script(&d).unwrap();
        assert_eq!(s.hits, [(3, 5, 0x70, 7)]);
        assert_eq!(s.path, [0, 0, 0, 10]);
        assert_eq!((s.sounds, s.open, s.hold), (vec![(3, 0x102, 100)], Some(5), Some((4, 5))));
        assert_eq!((s.effects, s.trails), (vec![(4, 12, 3, vec![15., 110., 0., 8.])], vec![(4, 5, 8)]));
        assert!(script(&d[..d.len() - 2]).is_err());
    }

    #[test]
    fn throws_are_told_by_the_skeletons_after_them() {
        let list = |own: &[usize], other: &[usize]| {
            own.iter().map(|m| (*m, false)).chain(other.iter().map(|m| (*m, true))).collect::<BTreeMap<_, _>>()
        };
        // one of the smaller size: only the large opponent's motion is of the other
        let small = throws(&list(&[76, 77, 78, 85, 371, 372, 373, 375], &[86, 374]), false);
        assert_eq!(small, [(76, [77, 85, 86]), (371, [372, 373, 374])].into());
        let large = throws(&list(&[76, 86, 285, 288, 290], &[77, 85, 286, 287]), true);
        let starts = [309, 367, 375].into();
        assert_eq!([309, 367, 371, 375].map(|m| leads(&starts, &small, m)), [None, Some(371), None, None]);
        assert_eq!(large, [(76, [77, 85, 86]), (285, [286, 287, 288])].into());
    }

    #[test]
    fn a_rush_that_runs_past_its_opponent_is_no_throw() {
        let run = |path: &[i32], hits: &[u16]| Script {
            path: path.to_vec(),
            hits: hits.iter().map(|h| (*h, h + 1, 0, 0)).collect(),
            ..Script::default()
        };
        let there = run(&[90, 95, 100], &[]);
        assert!(meets(&run(&[0, 10, 20], &[1, 5]), &there));
        assert!(!meets(&run(&[0, 10, 700], &[1, 5]), &there));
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
