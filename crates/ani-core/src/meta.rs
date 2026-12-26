//! Metadatos de series: temporadas y episodios con título, sinopsis y captura.
//!
//! Fuentes: TMDB (español y capturas, requiere una API key gratuita) y Trakt
//! (títulos y sinopsis traducidos, sin capturas). jkanime publica cada
//! temporada como una entrada distinta, así que aquí también se agrupan esas
//! entradas como temporadas de una misma serie.

use std::sync::LazyLock;

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::trakt::TraktLink;

pub const TMDB_API: &str = "https://api.themoviedb.org/3";
pub const TMDB_IMG: &str = "https://image.tmdb.org/t/p";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SeasonInfo {
    pub number: u32,
    pub name: Option<String>,
    pub episode_count: u32,
    pub poster: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EpMeta {
    pub season: u32,
    pub number: u32,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub still: Option<String>,
    pub runtime: Option<u32>,
    pub air_date: Option<String>,
}

// ====================================================================== TMDB

#[derive(Clone)]
pub struct Tmdb {
    client: reqwest::Client,
    key: String,
}

impl Tmdb {
    pub fn new(client: reqwest::Client, key: &str) -> Option<Self> {
        let key = key.trim();
        (!key.is_empty()).then(|| Self { client, key: key.to_string() })
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let mut req = self.client.get(format!("{TMDB_API}{path}")).query(query);
        // Acepta la API key (v3) o el token de lectura (v4, empieza por "eyJ").
        req = if self.key.starts_with("eyJ") { req.bearer_auth(&self.key) } else { req.query(&[("api_key", self.key.as_str())]) };
        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("TMDB respondió {status}");
        }
        Ok(resp.json().await?)
    }

    /// Id de IMDb de una serie (o película) de TMDB.
    pub async fn imdb_id(&self, id: u64, movie: bool) -> Result<Option<String>> {
        let path = if movie { format!("/movie/{id}/external_ids") } else { format!("/tv/{id}/external_ids") };
        let v = self.get(&path, &[]).await?;
        Ok(v.get("imdb_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string))
    }

    pub async fn search_tv(&self, query: &str) -> Result<Vec<(u64, String, Option<u32>)>> {
        let v = self.get("/search/tv", &[("query", query), ("language", "es-ES")]).await?;
        Ok(v.get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| {
                let id = r.get("id")?.as_u64()?;
                let name = r.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let year = r.get("first_air_date").and_then(Value::as_str).and_then(|d| d.get(..4)).and_then(|y| y.parse().ok());
                Some((id, name, year))
            })
            .collect())
    }

    pub async fn seasons(&self, tv_id: u64) -> Result<Vec<SeasonInfo>> {
        let v = self.get(&format!("/tv/{tv_id}"), &[("language", "es-ES")]).await?;
        Ok(v.get("seasons")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| {
                let number = s.get("season_number")?.as_u64()? as u32;
                if number == 0 {
                    return None;
                }
                Some(SeasonInfo {
                    number,
                    name: s.get("name").and_then(Value::as_str).map(str::to_string),
                    episode_count: s.get("episode_count").and_then(Value::as_u64).unwrap_or(0) as u32,
                    poster: s.get("poster_path").and_then(Value::as_str).map(|p| format!("{TMDB_IMG}/w342{p}")),
                })
            })
            .collect())
    }

    pub async fn season(&self, tv_id: u64, season: u32) -> Result<Vec<EpMeta>> {
        let parse = |v: &Value| -> Vec<EpMeta> {
            v.get("episodes")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|e| {
                    Some(EpMeta {
                        season,
                        number: e.get("episode_number")?.as_u64()? as u32,
                        title: e.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string),
                        overview: e.get("overview").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string),
                        still: e.get("still_path").and_then(Value::as_str).map(|p| format!("{TMDB_IMG}/w400{p}")),
                        runtime: e.get("runtime").and_then(Value::as_u64).map(|r| r as u32),
                        air_date: e.get("air_date").and_then(Value::as_str).map(str::to_string),
                    })
                })
                .collect()
        };
        let path = format!("/tv/{tv_id}/season/{season}");
        let mut eps = parse(&self.get(&path, &[("language", "es-ES")]).await?);
        // Sin sinopsis en español: se completa con la inglesa.
        if eps.iter().filter(|e| e.overview.is_none()).count() > eps.len() / 2 {
            if let Ok(en) = self.get(&path, &[("language", "en-US")]).await {
                for e2 in parse(&en) {
                    if let Some(e) = eps.iter_mut().find(|e| e.number == e2.number) {
                        if e.overview.is_none() {
                            e.overview = e2.overview;
                        }
                        if e.title.as_deref().map(is_generic_title).unwrap_or(true) {
                            e.title = e2.title.or(e.title.take());
                        }
                    }
                }
            }
        }
        Ok(eps)
    }
}

fn is_generic_title(t: &str) -> bool {
    let l = t.to_lowercase();
    l.starts_with("episodio ") || l.starts_with("episode ")
}

// ====================================================================== temporadas y numeración

static RE_SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\b(?:season|temporada|s)\s*(\d+)\b|\b(\d+)(?:st|nd|rd|th)\s+season\b|\bpart(?:e)?\s*(\d+)\b|\b(\d+)(?:ª|a)\s+temporada\b|\s(ii|iii|iv|v|vi|vii|viii)(?:\s*[:\-–].*)?$)").unwrap()
});
static RE_CLEAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\s*[:\-–]?\s*(?:\b(?:season|temporada)\s*\d+|\b\d+(?:st|nd|rd|th)\s+season|\bpart(?:e)?\s*\d+|\bcour\s*\d+|\d+(?:ª|a)\s+temporada|\((?:\d{4}|tv|TV)\)|\s(?:ii|iii|iv|v|vi|vii|viii)(?:\s*[:\-–].*)?))+\s*$").unwrap()
});

/// Número de temporada deducido del título ("2nd Season", "Temporada 3", "II"…).
pub fn guess_season(title: &str) -> u32 {
    let Some(c) = RE_SEASON.captures(title.trim()) else { return 1 };
    for i in 1..=4 {
        if let Some(m) = c.get(i) {
            if let Ok(n) = m.as_str().parse::<u32>() {
                if (1..=40).contains(&n) {
                    return n;
                }
            }
        }
    }
    match c.get(5).map(|m| m.as_str().to_lowercase()).as_deref() {
        Some("ii") => 2,
        Some("iii") => 3,
        Some("iv") => 4,
        Some("v") => 5,
        Some("vi") => 6,
        Some("vii") => 7,
        Some("viii") => 8,
        _ => 1,
    }
}

/// Título base sin la parte de temporada, para buscar la serie.
pub fn base_title(title: &str) -> String {
    let t = RE_CLEAN.replace(title.trim(), "").trim().to_string();
    if t.is_empty() { title.trim().to_string() } else { t }
}

/// ¿Es una OVA, película, especial o spin-off (no una temporada)?
pub fn is_side_story(title: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(ova|oad|ona|movie|pel[ií]cula|gaiden|special|specials|especial|recap)\b").unwrap());
    RE.is_match(title)
}

/// Clave para comparar títulos de la misma serie: título base, en
/// minúsculas y sólo letras y números («Black Clover (TV)» = «Black Clover»).
pub fn title_key(title: &str) -> String {
    base_title(title).to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Convierte el episodio `n` de jkanime en (temporada, episodio) de la serie.
pub fn map_episode(link: &TraktLink, seasons: &[SeasonInfo], n: u32) -> (u32, u32) {
    if link.absolute && !seasons.is_empty() {
        let mut rest = n as i64 + link.episode_offset as i64;
        let mut ss: Vec<&SeasonInfo> = seasons.iter().filter(|s| s.number >= link.season && s.episode_count > 0).collect();
        ss.sort_by_key(|s| s.number);
        for s in &ss {
            if rest <= s.episode_count as i64 {
                return (s.number, rest.max(1) as u32);
            }
            rest -= s.episode_count as i64;
        }
        // Más allá de lo conocido: sigue en la última temporada.
        if let Some(last) = ss.last() {
            return (last.number, (last.episode_count as i64 + rest).max(1) as u32);
        }
    }
    (link.season, (n as i64 + link.episode_offset as i64).max(1) as u32)
}

/// Inverso de [`map_episode`]: (temporada, episodio) → episodio de jkanime.
pub fn unmap_episode(link: &TraktLink, seasons: &[SeasonInfo], season: u32, number: u32) -> Option<u32> {
    let n = if link.absolute {
        let mut ss: Vec<&SeasonInfo> = seasons.iter().filter(|s| s.number >= link.season && s.number < season).collect();
        ss.sort_by_key(|s| s.number);
        if season < link.season {
            return None;
        }
        ss.iter().map(|s| s.episode_count as i64).sum::<i64>() + number as i64 - link.episode_offset as i64
    } else {
        if season != link.season {
            return None;
        }
        number as i64 - link.episode_offset as i64
    };
    (n >= 1).then_some(n as u32)
}

/// ¿La entrada de jkanime tiene más episodios que la temporada? Entonces es absoluta.
pub fn looks_absolute(link: &TraktLink, seasons: &[SeasonInfo], jk_episodes: u32) -> bool {
    seasons.iter().find(|s| s.number == link.season).map(|s| s.episode_count > 0 && jk_episodes > s.episode_count + 2).unwrap_or(false)
}

pub fn require<T>(o: Option<T>, what: &str) -> Result<T> {
    o.ok_or_else(|| anyhow!("{what}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trakt::MediaKind;

    fn link(season: u32, offset: i32, absolute: bool) -> TraktLink {
        TraktLink { kind: MediaKind::Show, trakt_id: 1, trakt_slug: None, title: "x".into(), year: None, season, episode_offset: offset, tmdb: None, imdb: None, absolute, auto: true }
    }

    fn seasons() -> Vec<SeasonInfo> {
        [(1, 61), (2, 16), (3, 14)].iter().map(|(n, c)| SeasonInfo { number: *n, name: None, episode_count: *c, poster: None }).collect()
    }

    #[test]
    fn seasons_from_titles() {
        assert_eq!(guess_season("Shingeki no Kyojin Season 3"), 3);
        assert_eq!(guess_season("Kimetsu no Yaiba 2nd Season"), 2);
        assert_eq!(guess_season("Overlord IV"), 4);
        assert_eq!(guess_season("Frieren"), 1);
        assert_eq!(guess_season("Dr. Stone Temporada 2"), 2);
        assert_eq!(base_title("Kimetsu no Yaiba 2nd Season"), "Kimetsu no Yaiba");
        assert_eq!(base_title("Overlord IV"), "Overlord");
        assert_eq!(base_title("Mob Psycho 100"), "Mob Psycho 100");
        assert_eq!(guess_season("Kaiju No. 8"), 1);
        assert_eq!(base_title("Kaiju No. 8"), "Kaiju No. 8");
        assert_eq!(base_title("Black Clover (TV)"), "Black Clover");
        assert_eq!(title_key("Black Clover (TV)"), title_key("Black Clover 2nd Season"));
        assert_eq!(guess_season("Black Clover (TV)"), 1);
        let dm = "Dungeon ni Deai wo Motomeru no wa Machigatteiru Darou ka";
        assert_eq!(guess_season(&format!("{dm} IV: Shin Shou Meikyuu-hen")), 4);
        assert_eq!(guess_season(&format!("{dm} V: Houjou no Megami-hen")), 5);
        assert_eq!(guess_season(&format!("{dm} III")), 3);
        assert_eq!(base_title(&format!("{dm} IV: Shin Shou Meikyuu-hen")), dm);
        assert_eq!(title_key(&format!("{dm} II")), title_key(dm));
        assert_eq!(guess_season("Re:Zero kara Hajimeru Isekai Seikatsu"), 1);
        assert!(is_side_story(&format!("{dm} Gaiden: Sword Oratoria")));
        assert!(is_side_story(&format!("{dm} III OVA")));
        assert!(!is_side_story(&format!("{dm} IV: Shin Shou Meikyuu-hen")));
    }

    #[test]
    fn absolute_mapping() {
        let l = link(1, 0, true);
        assert_eq!(map_episode(&l, &seasons(), 61), (1, 61));
        assert_eq!(map_episode(&l, &seasons(), 62), (2, 1));
        assert_eq!(map_episode(&l, &seasons(), 80), (3, 3));
        assert_eq!(unmap_episode(&l, &seasons(), 3, 3), Some(80));
        let r = link(2, 0, false);
        assert_eq!(map_episode(&r, &seasons(), 5), (2, 5));
        assert_eq!(unmap_episode(&r, &seasons(), 1, 5), None);
        assert!(looks_absolute(&link(1, 0, false), &seasons(), 91));
    }
}
