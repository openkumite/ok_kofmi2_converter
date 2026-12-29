# ok_kofmi2_converter

Converts your own *King of Fighters: Maximum Impact 2* disc (PlayStation 2, Europe and Australia, SLES-54255) into standard files:
fighters with their motions, arenas, effects, music, voices, sounds, pictures and movies, with an HTML5 viewer to look
through them. It is one of the converters of [OpenKumite](https://github.com/openkumite/openkumite), an open-source 3D
fighting game engine, and reads discs through [ok_converter_common](https://github.com/openkumite/ok_converter_common).

> **Unofficial.** ok_kofmi2_converter is not affiliated with, endorsed or sponsored by SNK. The King of Fighters is a
> trademark of SNK Corporation. This repository contains no game data: you need your own legally obtained disc, which
> the converter reads on your computer. Do not ask for, or share, disc images or converted files.

To play it in OpenKumite, use [ok_kofmi2_pak_builder](https://github.com/openkumite/ok_kofmi2_pak_builder), which takes
this converter's pack (`src/pack.rs`).

## Usage

    cargo build --release
    target/release/kofmi2_convert convert "game.iso" out      # or a .chd, .bin/.cue, or a .zip or .7z with one
    target/release/kofmi2_convert view out                    # then open http://127.0.0.1:8056/
    target/release/kofmi2_convert pack "game.iso" pack        # what OpenKumite's pak is made of; --skip music
    python3 check.py out                                      # is every file there and sound?

`--only characters,arenas,vfx,music,voices,sounds,pictures,movies` converts some kinds and keeps the rest. Movies need `ffmpeg`.

| Folder | What |
|---|---|
| `characters/plNN_S.glb` | Fighter NN (hex) in costume S: skeleton, skin, hand and face shapes, motions (`motion_NNN`, `select`, cutscenes `plNN_demoAA_BB_C`) |
| `characters/plNN_S/a..h/` | The pictures of the 8 colours. The GLB holds colour `a`; the others go in by name |
| `characters/plNN_S_alt.glb` | Accessories of colours `g` and `h`, on the same skeleton |
| `arenas/`, `vfx/` | GLB with the disc's own baked light (unlit) and animations |
| `music/`, `voices/j`, `voices/u`, `sounds/` | Ogg Vorbis; music has `LOOPSTART` and `LOOPLENGTH` tags |
| `pictures/` | PNG; equal pictures of several languages are stored once |
| `movies/` | MP4 |
| `manifest.json` | All of it, with names, lengths, loops and sprite cells |

Models are in metres, Y up. A fighter's GLB has every state of a weapon at once (Billy's whole and split staff, Fio's six weapons, drawn and sheathed swords): hide what you do not need. The page shows one by default, chosen by the parts' names; "Parts" switches them.

## Not converted

- The computer's tactics (`cpu`). Commands, hits, throws and move timing (`src/moves.rs`), each fighter's life, speed, jumps
  and hanging hair and clothes (`src/profile.rs`), and the sounds as the moves play them (`cues` in `src/media.rs`) are
  decoded but only go in the pack; not known of them: stun totals, how a projectile flies, and what a few commands start
  (`unknown` in the pack's manifest).
- What each part of an effect does: when and where a move starts one is in the pack, and so are the models, pictures and
  flipbook cells; how the game puts them together is in its program.
- Moving textures (water, screens): the models name them, the data was not found.
- Which hand or face shape a motion uses; the shapes are there as morph targets.
- In `characters/`: motions made for the other skeleton size (how an opponent is thrown); `otherSkeleton` in the manifest counts
  them. The pack has them.
- The names of motions: the disc has only numbers. Which arena animation moves which model is worked out from the number of bones and where they are.
- Where the program puts the loose things of arenas (pillars and walls that break, windmills): they are at the middle, as in their files.

## Checks

`sh check.sh` runs formatting, clippy, the tests and `cargo deny`; the git hooks (cargo-husky) and CI run it.

## License

MIT ([LICENSE](LICENSE)). `viewer/vendor` is three.js, MIT ([its licence](viewer/vendor/LICENSE)).
