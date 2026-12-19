use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Tarjeta de anime para filas y rejillas.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AnimeCard {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub synopsis: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// Para "últimos episodios": número del episodio publicado.
    #[serde(default)]
    pub episode: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub has_next: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Episode {
    pub number: u32,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AnimeDetails {
    pub slug: String,
    pub title: String,
    pub image: Option<String>,
    pub banner: Option<String>,
    pub synopsis: Option<String>,
    pub genres: Vec<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub aired: Option<String>,
    pub studios: Option<String>,
    /// Pares etiqueta/valor extra de la ficha (Idiomas, Duración…).
    pub info: Vec<(String, String)>,
    pub episodes: Vec<Episode>,
    pub related: Vec<AnimeCard>,
}

/// Servidor de vídeo de un episodio.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Server {
    pub name: String,
    /// "JAP", "LAT", "CHIN" o "".
    pub lang: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EpisodeServers {
    pub slug: String,
    pub episode: u32,
    pub title: Option<String>,
    pub servers: Vec<Server>,
    pub has_next: bool,
    pub has_prev: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StreamKind {
    Hls,
    Mp4,
    Dash,
    /// No se pudo extraer el vídeo: se muestra el reproductor del host en un iframe.
    Embed,
}

/// Resultado de la resolución de un servidor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stream {
    pub url: String,
    pub kind: StreamKind,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Quién lo resolvió: "yt-dlp", "nativo", "remoto" o "embed".
    #[serde(default)]
    pub via: String,
    #[serde(default)]
    pub title: Option<String>,
}

impl Stream {
    pub fn guess_kind(url: &str) -> StreamKind {
        let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
        if path.ends_with(".m3u8") || path.contains(".m3u8") || path.contains("/hls") {
            StreamKind::Hls
        } else if path.ends_with(".mpd") {
            StreamKind::Dash
        } else {
            StreamKind::Mp4
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DirectoryFilters {
    #[serde(default)]
    pub genero: Option<String>,
    #[serde(default)]
    pub letra: Option<String>,
    #[serde(default)]
    pub demografia: Option<String>,
    #[serde(default)]
    pub categoria: Option<String>,
    #[serde(default)]
    pub tipo: Option<String>,
    /// emision | finalizados | estrenos
    #[serde(default)]
    pub estado: Option<String>,
    #[serde(default)]
    pub fecha: Option<String>,
    /// primavera | verano | otoño | invierno
    #[serde(default)]
    pub temporada: Option<String>,
    /// "" (fecha) | nombre | popularidad
    #[serde(default)]
    pub filtro: Option<String>,
    /// "" (desc) | asc
    #[serde(default)]
    pub orden: Option<String>,
}

impl DirectoryFilters {
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let mut push = |k: &'static str, v: &Option<String>| {
            if let Some(v) = v.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                out.push((k, v.to_string()));
            }
        };
        push("filtro", &self.filtro);
        push("genero", &self.genero);
        push("letra", &self.letra);
        push("demografia", &self.demografia);
        push("categoria", &self.categoria);
        push("tipo", &self.tipo);
        push("estado", &self.estado);
        push("fecha", &self.fecha);
        push("temporada", &self.temporada);
        push("orden", &self.orden);
        out
    }
}
