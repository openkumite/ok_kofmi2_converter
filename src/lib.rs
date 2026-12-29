//! King of Fighters: Maximum Impact 2 (PlayStation 2, Europe, SLES-54255), converted: the disc's archives (`archive`, `lz`),
//! RenderWare models, motions and pictures (`rw`, `texture`), put together as fighters, arenas and effects (`models`) and
//! written as glb (`glb`); sound (`media`); the fighters' commands and hits (`moves`); and, for OpenKumite, a pack (`pack`).
//! With the feature `cli`, Ogg Vorbis, movies and the viewer's server (`server`); `main` is the command line.
//! The formats are described at the top of each module.
pub mod archive;
pub mod glb;
pub mod lz;
pub mod media;
pub mod models;
pub mod moves;
pub mod pack;
pub mod profile;
pub mod rw;
#[cfg(feature = "cli")]
pub mod server;
pub mod texture;
