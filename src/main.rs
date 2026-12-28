//! `kofmi2_convert convert DISC OUT [--only KINDS]`, `kofmi2_convert pack DISC OUT [--skip music]`, `kofmi2_convert view OUT` and `kofmi2_convert dump DISC OUT FILTER` (README.md).
use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use ok_converter_common::io::{Ctx, StdFs, Vfs, print_line};
use ok_kofmi2_converter::{archive, media, models, pack, server};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Convert the disc image (.iso, .chd, .cue.. or an archive that holds one) to OUT, with a viewer
    Convert {
        disc: PathBuf,
        out: PathBuf,
        /// Only these: characters, arenas, vfx, music, voices, sounds, pictures, movies (comma-separated)
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
    },
    /// Write the pack that OpenKumite's pak is made of to OUT
    Pack {
        disc: PathBuf,
        out: PathBuf,
        /// Leave these out: music (comma-separated)
        #[arg(long, value_delimiter = ',')]
        skip: Vec<String>,
    },
    /// Serve OUT to this computer's browser
    View {
        out: PathBuf,
        #[arg(long, default_value_t = 8056)]
        port: u16,
    },
    /// Unpack the pak files whose names contain FILTER to OUT/<archive>/<file>/<block>.bin (for research)
    Dump { disc: PathBuf, out: PathBuf, filter: String },
}

const KINDS: [&str; 8] = ["characters", "arenas", "vfx", "music", "voices", "sounds", "pictures", "movies"];

const VIEWER: [(&str, &str); 9] = [
    ("index.html", include_str!("../viewer/index.html")),
    ("viewer/app.js", include_str!("../viewer/app.js")),
    ("viewer/style.css", include_str!("../viewer/style.css")),
    ("viewer/vendor/three.module.js", include_str!("../viewer/vendor/three.module.js")),
    ("viewer/vendor/three.core.js", include_str!("../viewer/vendor/three.core.js")),
    ("viewer/vendor/addons/loaders/GLTFLoader.js", include_str!("../viewer/vendor/addons/loaders/GLTFLoader.js")),
    (
        "viewer/vendor/addons/controls/OrbitControls.js",
        include_str!("../viewer/vendor/addons/controls/OrbitControls.js"),
    ),
    (
        "viewer/vendor/addons/utils/BufferGeometryUtils.js",
        include_str!("../viewer/vendor/addons/utils/BufferGeometryUtils.js"),
    ),
    ("viewer/vendor/addons/utils/SkeletonUtils.js", include_str!("../viewer/vendor/addons/utils/SkeletonUtils.js")),
];

/// The game of a disc image; an archive is unpacked into a temporary file in OUT first.
fn open(disc: &Path, out: &Path) -> Result<archive::Disc> {
    std::fs::create_dir_all(out)?;
    archive::Disc::open(ok_converter_common::disc::Disc::open_path_in(disc, out, &print_line)?.data()?)
}

/// Runs `f` for each item on all cores and prints what failed. Returns the manifest records, in order, and the failures.
fn each<T: Sync>(
    kind: &str,
    items: &[T],
    name: impl Fn(&T) -> String + Sync,
    f: impl Fn(&T) -> Result<Option<Value>> + Sync,
) -> (Vec<Value>, usize) {
    let r: Vec<_> = items.par_iter().map(&f).collect();
    let (mut out, mut bad) = (Vec::new(), 0);
    for (i, r) in items.iter().zip(r) {
        match r {
            Ok(v) => out.extend(v),
            Err(e) => {
                eprintln!("{kind} {}: FAILED {e:#}", name(i));
                bad += 1;
            }
        }
    }
    println!("{kind}: {}{}", out.len(), if bad > 0 { format!(", {bad} FAILED") } else { String::new() });
    (out, bad)
}

fn convert(disc: &Path, dir: &Path, only: &[String]) -> Result<()> {
    if let Some(k) = only.iter().find(|k| !KINDS.contains(&k.as_str())) {
        bail!("unknown kind {k}; there are {}", KINDS.join(", "));
    }
    let disc = &open(disc, dir)?;
    let out = &StdFs(dir.into());
    let mut failed = 0;
    // a run with --only keeps the other kinds' records
    let list = "manifest.json";
    let mut m: Value = out.read(list).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
    let named = |s: &&str| s.to_string();
    let files =
        |afs: &str, f: &dyn Fn(&str) -> bool| -> Vec<&str> { disc.names(afs).into_iter().filter(|n| f(n)).collect() };
    for kind in KINDS.into_iter().filter(|k| only.is_empty() || only.iter().any(|o| o == k)) {
        let (records, bad) = match kind {
            "characters" => {
                let bones = (0..models::FIGHTERS.len()).map(|n| models::bones(disc, n)).collect::<Result<Vec<_>>>()?;
                let (scenes, lost) = models::cutscenes(disc, &bones);
                println!("cutscene motions: {}, {lost} of nobody known", scenes.iter().map(Vec::len).sum::<usize>());
                let all: Vec<(usize, u32)> = (0..models::FIGHTERS.len()).flat_map(|n| [(n, 1), (n, 2)]).collect();
                each(
                    kind,
                    &all,
                    |(n, s)| format!("pl{n:02x}_{s}"),
                    |&(n, s)| models::fighter(disc, n, s, &scenes[n], out).map(Some),
                )
            }
            "arenas" => {
                let f = files("STAGE", &|n| !n.starts_with("stpro"));
                each(kind, &f, named, |n| models::arena(disc, n, out).map(Some))
            }
            "vfx" => {
                let f = files("ALL", &|n| n.ends_with(".pak"));
                let shared = models::shared(disc)?;
                each(kind, &f, named, |n| models::things(disc, n, &shared, out))
            }
            "music" => each(kind, &files("BGM_J", &|_| true), named, |n| media::music(disc, n, out).map(Some)),
            "voices" => {
                let f: Vec<(&str, &str)> = ["J", "U"]
                    .into_iter()
                    .flat_map(|l| disc.names(&format!("VOICE_{l}")).into_iter().map(move |n| (l, n)))
                    .collect();
                each(kind, &f, |f| format!("{f:?}"), |(l, n)| media::voice(disc, l, n, out).map(Some))
            }
            "sounds" => {
                let f = files("ALL", &|n| n.starts_with("se_"));
                each(kind, &f, named, |n| media::bank(disc, n, out).map(Some))
            }
            "pictures" => {
                let written = media::Written::default();
                each(kind, &files("ALL", &|n| !n.ends_with(".uvd")), named, |n| media::sheet(disc, n, out, &written))
            }
            _ => {
                // ffmpeg uses several cores itself
                let few = rayon::ThreadPoolBuilder::new().num_threads(2).build()?;
                let all: Vec<usize> = (0..media::MOVIES.len()).collect();
                few.install(|| {
                    each(kind, &all, |n| media::MOVIES[*n].0.into(), |&n| media::movie(disc, n, dir).map(Some))
                })
            }
        };
        m[kind] = json!(records);
        failed += bad;
    }
    out.write(list, &serde_json::to_vec(&m)?)?;
    for (name, text) in VIEWER {
        out.write(name, text.as_bytes())?;
    }
    if failed > 0 {
        bail!("{failed} items failed; the rest is converted");
    }
    println!("done; see it with: kofmi2_convert view {}", dir.display());
    Ok(())
}

fn dump(disc: &Path, dir: &Path, filter: &str) -> Result<()> {
    let disc = open(disc, dir)?;
    let out = StdFs(dir.into());
    for a in archive::ARCHIVES {
        for n in disc.names(a).into_iter().filter(|n| n.contains(filter) && n.ends_with(".pak") && !n.contains("_cpu"))
        {
            for (i, b) in disc.pak(a, n)?.blocks {
                out.write(&format!("{a}/{n}/{i:03}.bin"), &b)?;
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Convert { disc, out, only } => convert(&disc, &out, &only),
        Cmd::Pack { disc, out, skip } => {
            std::fs::create_dir_all(&out)?;
            let disc = ok_converter_common::disc::Disc::open_path_in(&disc, &out, &print_line)?;
            let jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
            let ctx = Ctx { out: &StdFs(out), jobs, log: &print_line };
            pack::convert(&ctx, disc.data()?, &skip.iter().map(String::as_str).collect::<Vec<_>>())
        }
        Cmd::View { out, port } => server::run(&out, port),
        Cmd::Dump { disc, out, filter } => dump(&disc, &out, &filter),
    }
}
