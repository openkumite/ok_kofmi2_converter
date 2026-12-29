//! What the program knows of a fighter by number: life, speeds, jumps, and how hair and clothes move.
//!
//! - `PROFILES`: a pointer for each fighter and costume. A profile: +0x04 four jumps (standing, short, running short,
//!   running) of f32 gravity, forward, up, drag; +0x48 f32 speed; +0x4c u32 life. In cm and frames.
//! - `ITEMS`: for each costume a pointer for each fighter to 8-byte entries: i16 kind (-1: the end), u8 the body's bone * 2
//!   (bit 0: turned), u8 piece + how many of the first bones stay * 16, u32 limits: i16 greatest and least x, y, z of the
//!   first bone that moves, then of the others. The model of piece 1 of bone 6 is named "xx_0601".
//! - `BALLS`: for each costume, for each fighter a count and a pointer to 16-byte entries that hair and clothes stay out
//!   of: u8 shape (0 a ball, 1 it also reaches to the next bone, 6 none), u8 the body's bone, i8 radius, u8, f32 x, y, z.
use crate::moves::Program;
use anyhow::{Result, ensure};
use serde_json::{Value, json};

const PROFILES: u32 = 0x6e8b70;
const ITEMS: u32 = 0x6f63a0;
const BALLS: u32 = 0x6f5ee0;
const FIGHTERS: u32 = 38;

fn shorts<const N: usize>(p: &Program, at: u32) -> Result<[i16; N]> {
    let mut out = [0; N];
    for (i, x) in out.iter_mut().enumerate() {
        let at = at + 2 * i as u32;
        *x = (p.word(at & !3)? >> (8 * (at & 2))) as i16;
    }
    Ok(out)
}

/// `{"life", "speed", "jumps": [[forward, up, gravity] of the four]}`, in cm and frames.
pub fn body(p: &Program, n: usize) -> Result<Value> {
    let at = p.word(PROFILES + 8 * n as u32)?;
    let real = |i: u32| p.word(at + i).map(f32::from_bits);
    let jump = |i: u32| Ok([real(8 + 16 * i)?, real(12 + 16 * i)?, real(4 + 16 * i)?]);
    let jumps = (0..4).map(jump).collect::<Result<Vec<[f32; 3]>>>()?;
    let (speed, life) = (real(0x48)?, p.word(at + 0x4c)?);
    let sound = (1.0..=20.).contains(&speed) && (50..=500).contains(&life);
    ensure!(sound && jumps.iter().all(|j| (5.0..=50.).contains(&j[1])), "no profile of fighter {n}");
    Ok(json!({"life": life, "speed": speed, "jumps": jumps}))
}

/// `{"cloth": [{"bone", "piece", "kind", "still", "limits": [x, y, z most, then least; of the first, of the others]}],
/// "balls": [{"bone", "long", "radius", "at"}]}` of costume `side` (0 or 1).
pub fn cloth(p: &Program, n: usize, side: u32) -> Result<(Value, Value)> {
    let mut at = p.word(ITEMS + 4 * (FIGHTERS * side + n as u32))?;
    let mut cloth = Vec::new();
    while at != 0 {
        let w = p.word(at)?;
        let kind = w as u16;
        if kind == u16::MAX {
            break;
        }
        ensure!(cloth.len() < 16, "the clothes of fighter {n} do not end");
        let limits = p.word(at + 4)?;
        if limits != 0 {
            let l: [i16; 12] = shorts(p, limits)?;
            cloth.push(json!({"bone": w >> 17 & 0x7f, "piece": w >> 24 & 15, "kind": kind, "still": w >> 28,
                "limits": [&l[..6], &l[6..]]}));
        }
        at += 8;
    }
    let entry = BALLS + 8 * (FIGHTERS * side + n as u32);
    let (count, list) = (p.word(entry)?, p.word(entry + 4)?);
    // who has none has a count of 1 and a pointer to memory that the file does not fill
    let mut balls = Vec::new();
    for i in (0..count.min(16)).filter(|_| p.word(list).is_ok()) {
        let at = list + 16 * i;
        let w = p.word(at)?;
        let radius = (w >> 16) as i8;
        if w as u8 <= 1 && radius > 0 {
            let place = [4, 8, 12].map(|k| p.word(at + k).map_or(0., f32::from_bits));
            ensure!(place.iter().all(|x| x.abs() < 200.), "a ball of fighter {n} outside the body");
            balls.push(json!({"bone": w >> 8 & 0xff, "long": w as u8 == 1, "radius": radius, "at": place}));
        }
    }
    Ok((json!(cloth), json!(balls)))
}

/// How many stocks of power the command with this condition asks for.
pub fn cost(p: &Program, condition: u32) -> u32 {
    const HAS: u32 = 0x3a7700; // (fighter, stocks)
    let code = (0..64).map_while(|i| p.word(condition.wrapping_add(4 * i)).ok()).collect::<Vec<_>>();
    let end = code.iter().position(|&w| w == crate::moves::RETURN).map_or(code.len(), |e| (e + 2).min(code.len()));
    let call = code[..end].iter().position(|&w| w == (3 << 26) | (HAS / 4));
    let near = call.map(|c| &code[c.saturating_sub(4)..(c + 2).min(end)]).unwrap_or_default();
    // addiu a1, zero, stocks
    near.iter().rev().find(|w| *w >> 16 == 0x2405).map_or(0, |w| w & 0xffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_condition_names_its_stocks() {
        let call = (3 << 26) | (0x3a7700 / 4);
        let code = [0x24050001, 0, call, 0x24050002, crate::moves::RETURN, 0, call, 0x24050003];
        let p = Program::of(&code);
        assert_eq!(cost(&p, crate::moves::BASE), 2);
        assert_eq!(cost(&p, crate::moves::BASE + 16), 0);
        assert_eq!(shorts::<3>(&p, crate::moves::BASE + 2).unwrap(), [0x2405, 0, 0]);
        assert!(p.word(0).is_err() && p.word(crate::moves::BASE + 400).is_err());
    }
}
