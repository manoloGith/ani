//! Persistencia local en un JSON dentro de la carpeta de datos de la app.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::models::AnimeCard;
use crate::resolver::ResolveMode;
use crate::scraper_def::DEFAULT_UPDATE_URL;
use crate::trakt::{now, TraktLink, TraktTokens};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TraktSettings {
    pub client_id: String,
    pub client_secret: String,
    /// Enviar scrobble (viendo ahora / visto) mientras se reproduce.
    pub scrobble: bool,
    /// Traer de Trakt los episodios vistos al abrir una ficha.
    pub sync_watched: bool,
}

impl Default for TraktSettings {
    fn default() -> Self {
        Self { client_id: String::new(), client_secret: String::new(), scrobble: true, sync_watched: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub ytdlp_path: Option<String>,
    pub ytdlp_auto_update: bool,
    pub resolve_mode: ResolveMode,
    pub remote_resolver_url: String,
    pub remote_resolver_token: String,
    /// "JAP" o "LAT".
    pub preferred_lang: String,
    pub autoplay_next: bool,
    /// % reproducido a partir del cual un episodio cuenta como visto.
    pub watched_threshold: f64,
    pub scraper_update_url: String,
    pub scraper_auto_update: bool,
    pub trakt: TraktSettings,
    /// API key (v3) o token de lectura (v4) de TMDB: capturas y sinopsis en español.
    pub tmdb_api_key: String,
    /// Usar Real-Debrid como puente para los vídeos.
    pub realdebrid_enabled: bool,
    /// Token de API de real-debrid.com/apitoken (alternativa al QR).
    pub realdebrid_token: String,
    /// Pedir a Real-Debrid la versión HLS transcodificada en vez del archivo original.
    pub realdebrid_prefer_hls: bool,
    /// Saltar la intro y el resumen sin preguntar (datos de IntroDB).
    pub skip_intro_auto: bool,
    /// Mostrar los botones de saltar intro/resumen.
    pub skip_intro: bool,
    /// Android: reproducir con ExoPlayer en vez de con la WebView.
    pub native_player: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ytdlp_path: None,
            ytdlp_auto_update: true,
            resolve_mode: ResolveMode::Auto,
            remote_resolver_url: String::new(),
            remote_resolver_token: String::new(),
            preferred_lang: "JAP".into(),
            autoplay_next: true,
            watched_threshold: 85.0,
            scraper_update_url: DEFAULT_UPDATE_URL.into(),
            scraper_auto_update: true,
            trakt: TraktSettings::default(),
            tmdb_api_key: String::new(),
            realdebrid_enabled: false,
            realdebrid_token: String::new(),
            realdebrid_prefer_hls: false,
            skip_intro_auto: false,
            skip_intro: true,
            native_player: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EpProgress {
    pub position: f64,
    pub duration: f64,
    pub watched: bool,
    pub updated: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AnimeProgress {
    pub card: AnimeCard,
    pub last_episode: u32,
    #[serde(default)]
    pub total_episodes: Option<u32>,
    /// Último episodio publicado que se vio al abrir la ficha (aunque siga en emisión).
    #[serde(default)]
    pub known_episodes: Option<u32>,
    pub episodes: BTreeMap<u32, EpProgress>,
    pub updated: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Data {
    pub settings: Settings,
    pub progress: HashMap<String, AnimeProgress>,
    pub my_list: Vec<AnimeCard>,
    pub trakt_links: HashMap<String, TraktLink>,
    pub trakt_tokens: Option<TraktTokens>,
    pub realdebrid_auth: Option<crate::realdebrid::RdAuth>,
    /// Marcas de tiempo de tareas periódicas (actualizaciones).
    pub last_ytdlp_update: i64,
    pub last_scraper_check: i64,
    /// Carátula conocida de cada anime (slug → URL), para "Últimos episodios".
    pub covers: HashMap<String, String>,
    /// Ids de Trakt de cada lista tras la última sincronización (para saber
    /// si algo se añadió o se quitó en la app o en Trakt).
    pub trakt_synced: HashMap<String, Vec<u64>>,
    /// Id de MyAnimeList de cada anime (slug → id), para AniSkip.
    pub mal_ids: HashMap<String, u64>,
}

/// Elemento de "Seguir viendo".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinueItem {
    pub card: AnimeCard,
    /// Episodio a reproducir.
    pub episode: u32,
    /// Posición en segundos (0 si es el siguiente episodio).
    pub position: f64,
    pub percent: f64,
}

pub struct Store {
    path: PathBuf,
    data: Mutex<Data>,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("ani-data.json");
        let data = match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                tracing::error!("datos con errores ({e}); se recupera lo que se pueda");
                let _ = std::fs::copy(&path, dir.join("ani-data.corrupt.json"));
                Self::recover(&s)
            }),
            Err(_) => Data::default(),
        };
        Ok(Self { path, data: Mutex::new(data) })
    }

    /// Recupera campo a campo (y anime a anime) un fichero con partes inválidas,
    /// para que un dato roto no borre la lista, los ajustes o el resto del progreso.
    fn recover(text: &str) -> Data {
        let mut d = Data::default();
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(text) else { return d };
        macro_rules! field {
            ($name:ident) => {
                if let Some(v) = map.get(stringify!($name)) {
                    if let Ok(x) = serde_json::from_value(v.clone()) {
                        d.$name = x;
                    }
                }
            };
        }
        field!(settings);
        field!(my_list);
        field!(trakt_links);
        field!(trakt_tokens);
        field!(realdebrid_auth);
        field!(last_ytdlp_update);
        field!(last_scraper_check);
        field!(covers);
        field!(trakt_synced);
        field!(mal_ids);
        if let Some(serde_json::Value::Object(prog)) = map.get("progress") {
            for (k, v) in prog {
                if let Ok(p) = serde_json::from_value::<AnimeProgress>(v.clone()) {
                    d.progress.insert(k.clone(), p);
                }
            }
        }
        d
    }

    pub fn read<R>(&self, f: impl FnOnce(&Data) -> R) -> R {
        f(&self.data.lock().unwrap())
    }

    /// Modifica y guarda en disco.
    pub fn write<R>(&self, f: impl FnOnce(&mut Data) -> R) -> Result<R> {
        let mut d = self.data.lock().unwrap();
        let r = f(&mut d);
        let json = serde_json::to_vec_pretty(&*d)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(r)
    }

    pub fn settings(&self) -> Settings {
        self.read(|d| d.settings.clone())
    }

    /// Guarda el progreso de un episodio. Devuelve `true` si acaba de pasar a visto.
    pub fn save_progress(&self, card: &AnimeCard, episode: u32, position: f64, duration: f64) -> Result<bool> {
        // JSON no admite NaN ni infinito (se guardarían como null y romperían la carga).
        let position = if position.is_finite() { position.max(0.0) } else { 0.0 };
        let duration = if duration.is_finite() { duration.max(0.0) } else { 0.0 };
        self.write(|d| {
            let threshold = d.settings.watched_threshold;
            let p = d.progress.entry(card.slug.clone()).or_default();
            if !card.title.is_empty() {
                let keep_img = p.card.image.clone();
                p.card = card.clone();
                if p.card.image.is_none() {
                    p.card.image = keep_img;
                }
            }
            p.card.episode = None;
            p.last_episode = episode;
            p.updated = now();
            let e = p.episodes.entry(episode).or_default();
            let was = e.watched;
            e.position = position;
            e.duration = duration;
            e.updated = now();
            if duration > 0.0 && position / duration * 100.0 >= threshold {
                e.watched = true;
            }
            e.watched && !was
        })
    }

    pub fn set_watched(&self, card: &AnimeCard, episodes: &[u32], watched: bool) -> Result<()> {
        self.write(|d| {
            let p = d.progress.entry(card.slug.clone()).or_default();
            if !card.title.is_empty() {
                p.card = AnimeCard { episode: None, ..card.clone() };
            }
            for ep in episodes {
                let e = p.episodes.entry(*ep).or_default();
                e.watched = watched;
                if !watched {
                    e.position = 0.0;
                }
                e.updated = now();
            }
            if watched {
                if let Some(m) = episodes.iter().max() {
                    if *m >= p.last_episode {
                        p.last_episode = *m;
                    }
                }
            }
            p.updated = now();
        })
    }

    pub fn continue_watching(&self) -> Vec<ContinueItem> {
        self.read(|d| {
            let mut v: Vec<&AnimeProgress> = d.progress.values().filter(|p| p.last_episode > 0).collect();
            v.sort_by_key(|p| -p.updated);
            v.into_iter()
                .filter_map(|p| {
                    let e = p.episodes.get(&p.last_episode)?;
                    if e.watched {
                        let next = p.last_episode + 1;
                        if p.total_episodes.map(|t| next > t).unwrap_or(false) {
                            return None;
                        }
                        Some(ContinueItem { card: p.card.clone(), episode: next, position: 0.0, percent: 0.0 })
                    } else {
                        let pct = if e.duration > 0.0 { e.position / e.duration * 100.0 } else { 0.0 };
                        Some(ContinueItem { card: p.card.clone(), episode: p.last_episode, position: e.position, percent: pct })
                    }
                })
                .take(30)
                .collect()
        })
    }

    pub fn toggle_my_list(&self, card: &AnimeCard) -> Result<bool> {
        self.write(|d| {
            if let Some(i) = d.my_list.iter().position(|c| c.slug == card.slug) {
                d.my_list.remove(i);
                false
            } else {
                d.my_list.insert(0, AnimeCard { episode: None, ..card.clone() });
                true
            }
        })
    }

    pub fn remove_progress(&self, slug: &str) -> Result<()> {
        self.write(|d| {
            d.progress.remove(slug);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_flow() {
        let dir = std::env::temp_dir().join(format!("ani-test-{}", rand::random::<u32>()));
        let s = Store::open(&dir).unwrap();
        let card = AnimeCard { slug: "x".into(), title: "X".into(), ..Default::default() };
        assert!(!s.save_progress(&card, 1, 100.0, 1000.0).unwrap());
        let c = s.continue_watching();
        assert_eq!(c[0].episode, 1);
        assert!(s.save_progress(&card, 1, 950.0, 1000.0).unwrap());
        let c = s.continue_watching();
        assert_eq!(c[0].episode, 2);
        assert!(s.toggle_my_list(&card).unwrap());
        drop(s);
        let s = Store::open(&dir).unwrap();
        assert_eq!(s.read(|d| d.my_list.len()), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod persist_tests {
    use super::*;

    #[test]
    fn persists_and_recovers() {
        let dir = std::env::temp_dir().join(format!("ani-store-{}", rand::random::<u32>()));
        let card = AnimeCard { slug: "frieren".into(), title: "Frieren".into(), ..Default::default() };
        {
            let st = Store::open(&dir).unwrap();
            assert!(st.toggle_my_list(&card).unwrap());
            st.write(|d| d.settings.trakt.client_id = "abc".into()).unwrap();
            st.save_progress(&card, 3, f64::NAN, f64::INFINITY).unwrap();
        }
        let st = Store::open(&dir).unwrap();
        assert_eq!(st.read(|d| d.my_list.len()), 1);
        assert_eq!(st.settings().trakt.client_id, "abc");
        // Un progreso roto no borra lo demás.
        let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("ani-data.json")).unwrap()).unwrap();
        v["progress"]["roto"] = serde_json::json!({ "card": 5 });
        std::fs::write(dir.join("ani-data.json"), v.to_string()).unwrap();
        let st = Store::open(&dir).unwrap();
        assert_eq!(st.read(|d| d.my_list.len()), 1);
        assert_eq!(st.settings().trakt.client_id, "abc");
        assert!(st.read(|d| d.progress.contains_key("frieren")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
