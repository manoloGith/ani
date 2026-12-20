//! Núcleo de Ani.
//!
//! - [`jkanime`]: scraper del catálogo, episodios y servidores de jkanime.
//! - [`resolver`]: convierte el enlace de un servidor en un stream reproducible
//!   (yt-dlp, extractores nativos o un resolutor remoto).
//! - [`proxy`]: servidor HTTP local que reenvía los streams con las cabeceras
//!   necesarias (Referer, User-Agent…) y reescribe listas HLS.
//! - [`trakt`]: cliente de Trakt.tv (OAuth por código de dispositivo, scrobble,
//!   historial, calendario).
//! - [`store`]: persistencia local de ajustes, progreso y "Mi lista".

pub mod hosts;
pub mod http;
pub mod aniskip;
pub mod introdb;
pub mod jkanime;
pub mod meta;
pub mod models;
pub mod prefetch;
pub mod proxy;
pub mod realdebrid;
pub mod resolver;
pub mod scraper_def;
pub mod setup_server;
pub mod store;
pub mod trakt;
pub mod unpacker;
pub mod ytdlp;

pub use models::*;
