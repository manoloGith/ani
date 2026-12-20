//! Definición del scraper cargada desde `scraper/jkanime.json`.
//!
//! La app trae una copia embebida, pero al arrancar usa la que haya en su
//! carpeta de datos y puede descargar la última versión del repositorio. Así,
//! si jkanime cambia URLs o selectores, basta con editar ese JSON.

use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::{anyhow, Context, Result};
use regex::Regex;
use scraper::Selector;
use serde::{Deserialize, Serialize};

pub const EMBEDDED_JSON: &str = include_str!("../../../scraper/jkanime.json");

/// URL por defecto de la definición publicada en el repositorio.
pub const DEFAULT_UPDATE_URL: &str = "https://raw.githubusercontent.com/manoloGith/ani/HEAD/scraper/jkanime.json";

static EMBEDDED_VALUE: LazyLock<serde_json::Value> =
    LazyLock::new(|| serde_json::from_str(EMBEDDED_JSON).expect("scraper/jkanime.json embebido inválido"));
static EMBEDDED: LazyLock<ScraperDef> =
    LazyLock::new(|| serde_json::from_value(EMBEDDED_VALUE.clone()).expect("scraper/jkanime.json embebido incompleto"));

/// Mezcla `over` sobre `base` (objetos de forma recursiva; el resto se sustituye).
fn merge(base: &mut serde_json::Value, over: serde_json::Value) {
    match (base, over) {
        (serde_json::Value::Object(b), serde_json::Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (b, o) => *b = o,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScraperDef {
    pub version: u32,
    pub name: String,
    pub base_url: String,
    pub image_referer: String,
    pub paths: Paths,
    pub regex: Regexes,
    pub selectors: Selectors,
    pub json_fields: JsonFields,
    pub info_labels: InfoLabels,
    pub languages: HashMap<String, String>,
    pub own_player_markers: Vec<String>,
    pub reserved_paths: Vec<String>,
    pub server_names: Vec<(String, String)>,
    pub server_priority: Vec<String>,
    /// Opciones de filtro para la pantalla "Explorar": clave → [(valor, etiqueta)].
    pub filters: HashMap<String, Vec<(String, String)>>,
}

impl Default for ScraperDef {
    fn default() -> Self {
        EMBEDDED.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paths {
    pub home: String,
    pub directory: String,
    pub page_param: String,
    pub search: String,
    pub search_page: String,
    pub anime: String,
    pub episode: String,
    pub episodes_ajax: String,
    pub nozomi_redirect: String,
    pub nozomi_api: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Regexes {
    pub animes_json: String,
    pub servers_json: String,
    pub video_iframe: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Selectors {
    pub anime_item: String,
    pub anime_item_link: String,
    pub anime_item_title: String,
    pub anime_item_kind: String,
    pub next_page: String,
    pub details_title: String,
    pub details_image: String,
    pub details_banner: String,
    pub details_synopsis: String,
    pub details_info_item: String,
    pub details_info_label: String,
    pub details_related: String,
    pub status_finished: String,
    pub status_airing: String,
    pub anime_id: String,
    pub anime_id_attr: String,
    pub csrf_token: String,
    pub episode_title: String,
    pub player_iframe: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonFields {
    pub slug: Vec<String>,
    pub url: Vec<String>,
    pub title: Vec<String>,
    pub image: Vec<String>,
    pub synopsis: Vec<String>,
    pub kind: Vec<String>,
    pub status: Vec<String>,
    pub episode_number: Vec<String>,
    pub episode_title: Vec<String>,
    pub episode_image: Vec<String>,
    pub episode_date: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InfoLabels {
    pub genres: Vec<String>,
    pub kind: Vec<String>,
    pub studios: Vec<String>,
    pub aired: Vec<String>,
    pub status: Vec<String>,
    pub episodes: Vec<String>,
}

impl ScraperDef {
    pub fn parse(json: &str) -> Result<Self> {
        let over: serde_json::Value = serde_json::from_str(json).context("JSON del scraper inválido")?;
        let mut v = EMBEDDED_VALUE.clone();
        merge(&mut v, over);
        let def: ScraperDef = serde_json::from_value(v).context("definición del scraper incompleta")?;
        Compiled::new(&def)?; // valida selectores y regex
        Ok(def)
    }

    pub fn embedded() -> Self {
        EMBEDDED.clone()
    }

    pub fn fill(&self, template: &str, vars: &[(&str, &str)]) -> String {
        let mut s = template.to_string();
        for (k, v) in vars {
            s = s.replace(&format!("{{{k}}}"), v);
        }
        format!("{}{}", self.base_url.trim_end_matches('/'), s)
    }
}

/// Selectores y regex ya compilados.
pub struct Compiled {
    pub animes_json: Regex,
    pub servers_json: Regex,
    pub video_iframe: Regex,
    pub anime_item: Selector,
    pub anime_item_link: Selector,
    pub anime_item_title: Selector,
    pub anime_item_kind: Selector,
    pub next_page: Selector,
    pub details_title: Selector,
    pub details_image: Selector,
    pub details_banner: Selector,
    pub details_synopsis: Selector,
    pub details_info_item: Selector,
    pub details_info_label: Selector,
    pub details_related: Selector,
    pub status_finished: Selector,
    pub status_airing: Selector,
    pub anime_id: Selector,
    pub csrf_token: Selector,
    pub episode_title: Selector,
    pub player_iframe: Selector,
}

fn s(css: &str, name: &str) -> Result<Selector> {
    Selector::parse(css).map_err(|e| anyhow!("selector «{name}» inválido ({css}): {e:?}"))
}

fn r(re: &str, name: &str) -> Result<Regex> {
    Regex::new(re).with_context(|| format!("regex «{name}» inválida"))
}

impl Compiled {
    pub fn new(d: &ScraperDef) -> Result<Self> {
        let x = &d.selectors;
        Ok(Self {
            animes_json: r(&d.regex.animes_json, "animes_json")?,
            servers_json: r(&d.regex.servers_json, "servers_json")?,
            video_iframe: r(&d.regex.video_iframe, "video_iframe")?,
            anime_item: s(&x.anime_item, "anime_item")?,
            anime_item_link: s(&x.anime_item_link, "anime_item_link")?,
            anime_item_title: s(&x.anime_item_title, "anime_item_title")?,
            anime_item_kind: s(&x.anime_item_kind, "anime_item_kind")?,
            next_page: s(&x.next_page, "next_page")?,
            details_title: s(&x.details_title, "details_title")?,
            details_image: s(&x.details_image, "details_image")?,
            details_banner: s(&x.details_banner, "details_banner")?,
            details_synopsis: s(&x.details_synopsis, "details_synopsis")?,
            details_info_item: s(&x.details_info_item, "details_info_item")?,
            details_info_label: s(&x.details_info_label, "details_info_label")?,
            details_related: s(&x.details_related, "details_related")?,
            status_finished: s(&x.status_finished, "status_finished")?,
            status_airing: s(&x.status_airing, "status_airing")?,
            anime_id: s(&x.anime_id, "anime_id")?,
            csrf_token: s(&x.csrf_token, "csrf_token")?,
            episode_title: s(&x.episode_title, "episode_title")?,
            player_iframe: s(&x.player_iframe, "player_iframe")?,
        })
    }
}

/// Descarga una definición nueva; sólo la acepta si es válida.
pub async fn fetch_update(client: &reqwest::Client, url: &str) -> Result<(ScraperDef, String)> {
    let text = client.get(url).send().await?.error_for_status()?.text().await?;
    let def = ScraperDef::parse(&text)?;
    Ok((def, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_is_valid() {
        let d = ScraperDef::parse(EMBEDDED_JSON).unwrap();
        assert_eq!(d.base_url, "https://jkanime.net");
        assert_eq!(d.fill(&d.paths.episode, &[("slug", "x"), ("ep", "3")]), "https://jkanime.net/x/3/");
    }

    #[test]
    fn partial_override_uses_defaults() {
        let d = ScraperDef::parse(r#"{"version": 9, "selectors": {"anime_item": ".card"}}"#).unwrap();
        assert_eq!(d.version, 9);
        assert_eq!(d.selectors.anime_item, ".card");
        assert_eq!(d.selectors.anime_item_title, "h5");
        assert_eq!(d.paths.anime, "/{slug}/");
    }
}
