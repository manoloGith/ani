//! Cliente de Trakt.tv.
//!
//! Autenticación por código de dispositivo (ideal para TV: se muestra un
//! código y se introduce en trakt.tv/activate desde el móvil). El usuario
//! configura su propio Client ID/Secret creando una app en
//! <https://trakt.tv/oauth/applications>.

use std::collections::BTreeSet;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const API: &str = "https://api.trakt.tv";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TraktTokens {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix (s) en que caduca el access token.
    pub expires_at: i64,
    #[serde(default)]
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PollResult {
    Pending,
    SlowDown,
    Done { tokens: TraktTokens },
    Expired,
    Denied,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    #[default]
    Show,
    Movie,
}

/// Vínculo entre un anime de jkanime y su entrada en Trakt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraktLink {
    pub kind: MediaKind,
    pub trakt_id: u64,
    #[serde(default)]
    pub trakt_slug: Option<String>,
    pub title: String,
    #[serde(default)]
    pub year: Option<u32>,
    /// Temporada de Trakt que corresponde a esta entrada de jkanime.
    #[serde(default = "one")]
    pub season: u32,
    /// Desplazamiento: episodio Trakt = episodio jkanime + offset.
    #[serde(default)]
    pub episode_offset: i32,
    /// Id de TMDB (capturas y sinopsis en español).
    #[serde(default)]
    pub tmdb: Option<u64>,
    /// Id de IMDb (saltos de intro de IntroDB).
    #[serde(default)]
    pub imdb: Option<String>,
    /// Numeración absoluta: el episodio N de jkanime recorre todas las temporadas.
    #[serde(default)]
    pub absolute: bool,
    /// Vinculado automáticamente (se puede corregir a mano).
    #[serde(default)]
    pub auto: bool,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchItem {
    pub kind: MediaKind,
    pub trakt_id: u64,
    pub slug: Option<String>,
    pub title: String,
    pub year: Option<u32>,
    pub overview: Option<String>,
    pub tmdb: Option<u64>,
    #[serde(default)]
    pub imdb: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarItem {
    pub first_aired: String,
    pub show_title: String,
    pub show_trakt_id: u64,
    pub season: u32,
    pub number: u32,
    pub episode_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendingItem {
    pub title: String,
    pub year: Option<u32>,
    pub trakt_id: u64,
    pub watchers: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrobbleAction {
    Start,
    Pause,
    Stop,
}

#[derive(Clone)]
pub struct Trakt {
    client: reqwest::Client,
    pub client_id: String,
    pub client_secret: String,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Trakt {
    pub fn new(client: reqwest::Client, client_id: &str, client_secret: &str) -> Result<Self> {
        if client_id.trim().is_empty() {
            bail!("falta el Client ID de Trakt: usa «Configurar desde el móvil» en Ajustes");
        }
        Ok(Self { client, client_id: client_id.trim().into(), client_secret: client_secret.trim().into() })
    }

    /// Añade `client_secret` sólo si existe (Trakt ya no lo exige a las apps nuevas).
    fn with_secret(&self, mut v: Value) -> Value {
        if !self.client_secret.is_empty() {
            v["client_secret"] = json!(self.client_secret);
        }
        v
    }

    fn req(&self, method: reqwest::Method, path: &str, token: Option<&str>) -> reqwest::RequestBuilder {
        let mut r = self
            .client
            .request(method, format!("{API}{path}"))
            .header("Content-Type", "application/json")
            .header("trakt-api-version", "2")
            .header("trakt-api-key", &self.client_id);
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        r
    }

    async fn send_json(&self, r: reqwest::RequestBuilder) -> Result<Value> {
        let resp = r.send().await.context("no se pudo contactar con Trakt")?;
        let status = resp.status();
        if status.as_u16() == 401 {
            bail!("Trakt: sesión no válida, vuelve a vincular la cuenta");
        }
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("Trakt respondió {status}: {}", body.chars().take(200).collect::<String>());
        }
        let text = resp.text().await?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&text)?)
    }

    // ---------------------------------------------------------------- OAuth

    pub async fn device_code(&self) -> Result<DeviceCode> {
        let v = self.send_json(self.req(reqwest::Method::POST, "/oauth/device/code", None).json(&json!({ "client_id": self.client_id }))).await?;
        Ok(serde_json::from_value(v)?)
    }

    pub async fn poll_device(&self, device_code: &str) -> Result<PollResult> {
        let resp = self
            .req(reqwest::Method::POST, "/oauth/device/token", None)
            .json(&self.with_secret(json!({ "code": device_code, "client_id": self.client_id })))
            .send()
            .await?;
        match resp.status().as_u16() {
            200 => {
                let v: Value = resp.json().await?;
                let mut tokens = tokens_from(&v)?;
                tokens.username = self.username(&tokens.access_token).await.ok();
                Ok(PollResult::Done { tokens })
            }
            400 => {
                // "authorization_pending" es lo normal; otro error (cliente inválido…) se informa.
                let body = resp.text().await.unwrap_or_default().to_lowercase();
                if body.contains("invalid_client") || body.contains("unauthorized_client") || body.contains("invalid_grant") {
                    bail!("Trakt rechaza la app ({}). Revisa el Client ID y, si tu app de Trakt tiene Client Secret, ponlo también.", body.chars().take(120).collect::<String>());
                }
                Ok(PollResult::Pending)
            }
            429 => Ok(PollResult::SlowDown),
            404 | 409 | 410 => Ok(PollResult::Expired),
            418 => Ok(PollResult::Denied),
            401 | 403 => {
                let body = resp.text().await.unwrap_or_default();
                bail!(
                    "Trakt rechaza el {} ({}). Si tu app de Trakt muestra Client Secret, ponlo en Ajustes → Trakt → Opciones avanzadas.",
                    if self.client_secret.is_empty() { "Client ID sin secreto" } else { "Client ID o el Client Secret" },
                    body.chars().take(120).collect::<String>()
                )
            }
            s => Err(anyhow!("Trakt respondió {s} al pedir el token")),
        }
    }

    pub async fn refresh(&self, tokens: &TraktTokens) -> Result<TraktTokens> {
        let v = self
            .send_json(self.req(reqwest::Method::POST, "/oauth/token", None).json(&self.with_secret(json!({
                "refresh_token": tokens.refresh_token,
                "client_id": self.client_id,
                "redirect_uri": "urn:ietf:wg:oauth:2.0:oob",
                "grant_type": "refresh_token"
            }))))
            .await?;
        let mut t = tokens_from(&v)?;
        t.username = tokens.username.clone();
        Ok(t)
    }

    /// Devuelve tokens válidos, renovándolos si caducan en menos de un día.
    pub async fn ensure_fresh(&self, tokens: &TraktTokens) -> Result<Option<TraktTokens>> {
        if tokens.expires_at - now() > 86_400 {
            return Ok(None);
        }
        Ok(Some(self.refresh(tokens).await?))
    }

    pub async fn revoke(&self, tokens: &TraktTokens) -> Result<()> {
        let _ = self
            .send_json(self.req(reqwest::Method::POST, "/oauth/revoke", None).json(&self.with_secret(json!({
                "token": tokens.access_token, "client_id": self.client_id
            }))))
            .await;
        Ok(())
    }

    async fn username(&self, token: &str) -> Result<String> {
        let v = self.send_json(self.req(reqwest::Method::GET, "/users/settings", Some(token))).await?;
        v.pointer("/user/username").and_then(Value::as_str).map(str::to_string).ok_or_else(|| anyhow!("sin usuario"))
    }

    // ---------------------------------------------------------------- datos

    pub async fn search(&self, query: &str) -> Result<Vec<SearchItem>> {
        let v = self
            .send_json(self.req(reqwest::Method::GET, "/search/show,movie", None).query(&[("query", query), ("limit", "15"), ("extended", "full")]))
            .await?;
        let mut out = Vec::new();
        for item in v.as_array().cloned().unwrap_or_default() {
            let t = item.get("type").and_then(Value::as_str).unwrap_or("show");
            let (kind, key) = if t == "movie" { (MediaKind::Movie, "movie") } else { (MediaKind::Show, "show") };
            let Some(m) = item.get(key) else { continue };
            let Some(id) = m.pointer("/ids/trakt").and_then(Value::as_u64) else { continue };
            out.push(SearchItem {
                kind,
                trakt_id: id,
                slug: m.pointer("/ids/slug").and_then(Value::as_str).map(str::to_string),
                title: m.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                year: m.get("year").and_then(Value::as_u64).map(|y| y as u32),
                overview: m.get("overview").and_then(Value::as_str).map(str::to_string),
                tmdb: m.pointer("/ids/tmdb").and_then(Value::as_u64),
                imdb: m.pointer("/ids/imdb").and_then(Value::as_str).map(str::to_string),
            });
        }
        Ok(out)
    }

    /// Cuerpo de un elemento (episodio `season`x`number` o película).
    fn item_body(link: &TraktLink, season: u32, number: u32) -> Value {
        match link.kind {
            MediaKind::Movie => json!({ "movie": { "ids": { "trakt": link.trakt_id } } }),
            MediaKind::Show => json!({ "show": { "ids": { "trakt": link.trakt_id } }, "episode": { "season": season, "number": number } }),
        }
    }

    pub async fn scrobble(&self, token: &str, action: ScrobbleAction, link: &TraktLink, ep: (u32, u32), progress: f64) -> Result<()> {
        if link.trakt_id == 0 {
            return Ok(());
        }
        let path = match action {
            ScrobbleAction::Start => "/scrobble/start",
            ScrobbleAction::Pause => "/scrobble/pause",
            ScrobbleAction::Stop => "/scrobble/stop",
        };
        let mut body = Self::item_body(link, ep.0, ep.1);
        body["progress"] = json!(progress.clamp(0.0, 100.0));
        match self.send_json(self.req(reqwest::Method::POST, path, Some(token)).json(&body)).await {
            Ok(_) => Ok(()),
            // 409: ya se registró hace poco; no es un error real.
            Err(e) if e.to_string().contains("409") => Ok(()),
            // Pausa pasado el 80 %: Trakt no la admite y no hace falta.
            Err(e) if matches!(action, ScrobbleAction::Pause) && e.to_string().contains("progress_too_high") => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn history_body(link: &TraktLink, eps: &[(u32, u32)]) -> Value {
        match link.kind {
            MediaKind::Movie => json!({ "movies": [{ "ids": { "trakt": link.trakt_id } }] }),
            MediaKind::Show => {
                let mut seasons: std::collections::BTreeMap<u32, Vec<Value>> = Default::default();
                for (s, n) in eps {
                    seasons.entry(*s).or_default().push(json!({ "number": n }));
                }
                let seasons: Vec<Value> = seasons.into_iter().map(|(s, e)| json!({ "number": s, "episodes": e })).collect();
                json!({ "shows": [{ "ids": { "trakt": link.trakt_id }, "seasons": seasons }] })
            }
        }
    }

    /// Marca como visto en el historial (sin scrobble).
    pub async fn add_history(&self, token: &str, link: &TraktLink, eps: &[(u32, u32)]) -> Result<()> {
        if link.trakt_id == 0 {
            return Ok(());
        }
        self.send_json(self.req(reqwest::Method::POST, "/sync/history", Some(token)).json(&Self::history_body(link, eps))).await?;
        Ok(())
    }

    pub async fn remove_history(&self, token: &str, link: &TraktLink, eps: &[(u32, u32)]) -> Result<()> {
        if link.trakt_id == 0 {
            return Ok(());
        }
        self.send_json(self.req(reqwest::Method::POST, "/sync/history/remove", Some(token)).json(&Self::history_body(link, eps))).await?;
        Ok(())
    }

    fn watchlist_body(link: &TraktLink) -> Value {
        match link.kind {
            MediaKind::Movie => json!({ "movies": [{ "ids": { "trakt": link.trakt_id } }] }),
            MediaKind::Show => json!({ "shows": [{ "ids": { "trakt": link.trakt_id } }] }),
        }
    }

    /// Nombre de la lista personal de Trakt donde se guarda Mi lista. No se usa
    /// la watchlist porque Trakt quita de ella las series en cuanto empiezas a verlas.
    pub const LIST_NAME: &'static str = "Ani · Mi lista";
    /// Lista personal con las series empezadas que no están en Mi lista.
    pub const STARTED_LIST: &'static str = "Ani · Has empezado";

    async fn my_list_id(&self, token: &str) -> Result<u64> {
        self.list_id(token, Self::LIST_NAME, "Series de «Mi lista» en Ani").await
    }

    /// Id de una lista personal por su nombre (la crea, privada, si no existe).
    pub async fn list_id(&self, token: &str, name: &str, description: &str) -> Result<u64> {
        let v = self.send_json(self.req(reqwest::Method::GET, "/users/me/lists", Some(token))).await?;
        if let Some(id) = v
            .as_array()
            .and_then(|a| a.iter().find(|l| l["name"].as_str() == Some(name)))
            .and_then(|l| l.pointer("/ids/trakt").and_then(Value::as_u64))
        {
            return Ok(id);
        }
        let body = json!({ "name": name, "description": description, "privacy": "private", "display_numbers": false, "allow_comments": false });
        let v = self.send_json(self.req(reqwest::Method::POST, "/users/me/lists", Some(token)).json(&body)).await?;
        v.pointer("/ids/trakt").and_then(Value::as_u64).ok_or_else(|| anyhow!("Trakt no devolvió la lista creada"))
    }

    /// Añade o quita la serie/película de la lista «Ani · Mi lista» de Trakt.
    pub async fn set_watchlist(&self, token: &str, link: &TraktLink, on: bool) -> Result<()> {
        if link.trakt_id == 0 {
            bail!("la serie no está vinculada con Trakt");
        }
        let id = self.my_list_id(token).await?;
        let path = format!("/users/me/lists/{id}/items{}", if on { "" } else { "/remove" });
        self.send_json(self.req(reqwest::Method::POST, &path, Some(token)).json(&Self::watchlist_body(link))).await?;
        Ok(())
    }

    /// Ids de Trakt (series y películas) de la lista «Ani · Mi lista».
    pub async fn watchlist_ids(&self, token: &str) -> Result<Vec<u64>> {
        let id = self.my_list_id(token).await?;
        let v = self.send_json(self.req(reqwest::Method::GET, &format!("/users/me/lists/{id}/items"), Some(token))).await?;
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(|i| i.pointer("/show/ids/trakt").or_else(|| i.pointer("/movie/ids/trakt")).and_then(Value::as_u64)).collect())
            .unwrap_or_default())
    }

    /// Ids de Trakt (series y películas) de una lista personal.
    pub async fn list_item_ids(&self, token: &str, list: u64) -> Result<Vec<u64>> {
        let v = self.send_json(self.req(reqwest::Method::GET, &format!("/users/me/lists/{list}/items"), Some(token))).await?;
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(|i| i.pointer("/show/ids/trakt").or_else(|| i.pointer("/movie/ids/trakt")).and_then(Value::as_u64)).collect())
            .unwrap_or_default())
    }

    /// Añade o quita varias series/películas de una lista personal.
    pub async fn list_set(&self, token: &str, list: u64, links: &[&TraktLink], on: bool) -> Result<()> {
        let (mut shows, mut movies) = (Vec::new(), Vec::new());
        for l in links.iter().filter(|l| l.trakt_id > 0) {
            let item = json!({ "ids": { "trakt": l.trakt_id } });
            if l.kind == MediaKind::Movie { movies.push(item) } else { shows.push(item) }
        }
        if shows.is_empty() && movies.is_empty() {
            return Ok(());
        }
        let path = format!("/users/me/lists/{list}/items{}", if on { "" } else { "/remove" });
        self.send_json(self.req(reqwest::Method::POST, &path, Some(token)).json(&json!({ "shows": shows, "movies": movies }))).await?;
        Ok(())
    }

    /// Episodios (temporada, número) marcados como vistos en Trakt.
    pub async fn watched_episodes(&self, token: &str, link: &TraktLink) -> Result<BTreeSet<(u32, u32)>> {
        let mut out = BTreeSet::new();
        if link.trakt_id == 0 {
            return Ok(out);
        }
        match link.kind {
            MediaKind::Movie => {
                let v = self.send_json(self.req(reqwest::Method::GET, &format!("/sync/history/movies/{}", link.trakt_id), Some(token))).await?;
                if v.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
                    out.insert((1, 1));
                }
            }
            MediaKind::Show => {
                let v = self
                    .send_json(self.req(reqwest::Method::GET, &format!("/shows/{}/progress/watched", link.trakt_id), Some(token)).query(&[("hidden", "false"), ("specials", "false")]))
                    .await?;
                for s in v.get("seasons").and_then(Value::as_array).cloned().unwrap_or_default() {
                    let Some(sn) = s.get("number").and_then(Value::as_u64) else { continue };
                    for e in s.get("episodes").and_then(Value::as_array).cloned().unwrap_or_default() {
                        if e.get("completed").and_then(Value::as_bool).unwrap_or(false) {
                            if let Some(n) = e.get("number").and_then(Value::as_u64) {
                                out.insert((sn as u32, n as u32));
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// Temporadas de una serie (sin especiales).
    /// Id de IMDb de una serie o película de Trakt.
    pub async fn imdb_id(&self, kind: MediaKind, id: u64) -> Result<Option<String>> {
        let path = match kind {
            MediaKind::Movie => format!("/movies/{id}"),
            MediaKind::Show => format!("/shows/{id}"),
        };
        let v = self.send_json(self.req(reqwest::Method::GET, &path, None)).await?;
        Ok(v.pointer("/ids/imdb").and_then(Value::as_str).map(str::to_string))
    }

    pub async fn seasons(&self, show_id: u64) -> Result<Vec<crate::meta::SeasonInfo>> {
        let v = self.send_json(self.req(reqwest::Method::GET, &format!("/shows/{show_id}/seasons"), None).query(&[("extended", "full")])).await?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| {
                let number = s.get("number")?.as_u64()? as u32;
                if number == 0 {
                    return None;
                }
                Some(crate::meta::SeasonInfo {
                    number,
                    name: s.get("title").and_then(Value::as_str).map(str::to_string),
                    episode_count: s.get("episode_count").and_then(Value::as_u64).unwrap_or(0) as u32,
                    poster: None,
                })
            })
            .collect())
    }

    /// Episodios de una temporada con títulos y sinopsis (en español si hay traducción).
    pub async fn season_episodes(&self, show_id: u64, season: u32, lang: &str) -> Result<Vec<crate::meta::EpMeta>> {
        let v = self
            .send_json(self.req(reqwest::Method::GET, &format!("/shows/{show_id}/seasons/{season}"), None).query(&[("extended", "full"), ("translations", lang)]))
            .await?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| {
                let number = e.get("number")?.as_u64()? as u32;
                let tr = e.get("translations").and_then(Value::as_array).and_then(|t| t.iter().find(|x| x.get("language").and_then(Value::as_str) == Some(lang)).cloned());
                let pick = |k: &str| {
                    tr.as_ref()
                        .and_then(|t| t.get(k).and_then(Value::as_str))
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| e.get(k).and_then(Value::as_str))
                        .map(str::to_string)
                };
                Some(crate::meta::EpMeta {
                    season,
                    number,
                    title: pick("title"),
                    overview: pick("overview"),
                    still: None,
                    runtime: e.get("runtime").and_then(Value::as_u64).map(|r| r as u32),
                    air_date: e.get("first_aired").and_then(Value::as_str).map(|d| d.chars().take(10).collect()),
                })
            })
            .collect())
    }

    /// Próximos episodios de las series que sigues.
    pub async fn calendar(&self, token: &str, days: u32) -> Result<Vec<CalendarItem>> {
        let start = chrono::Utc::now().date_naive().format("%Y-%m-%d").to_string();
        let v = self.send_json(self.req(reqwest::Method::GET, &format!("/calendars/my/shows/{start}/{days}"), Some(token))).await?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|i| {
                Some(CalendarItem {
                    first_aired: i.get("first_aired")?.as_str()?.to_string(),
                    show_title: i.pointer("/show/title")?.as_str()?.to_string(),
                    show_trakt_id: i.pointer("/show/ids/trakt")?.as_u64()?,
                    season: i.pointer("/episode/season")?.as_u64()? as u32,
                    number: i.pointer("/episode/number")?.as_u64()? as u32,
                    episode_title: i.pointer("/episode/title").and_then(Value::as_str).map(str::to_string),
                })
            })
            .collect())
    }

    /// Animes en tendencia en Trakt (género anime).
    pub async fn trending_anime(&self) -> Result<Vec<TrendingItem>> {
        let v = self
            .send_json(self.req(reqwest::Method::GET, "/shows/trending", None).query(&[("genres", "anime"), ("limit", "20")]))
            .await?;
        Ok(v.as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|i| {
                Some(TrendingItem {
                    title: i.pointer("/show/title")?.as_str()?.to_string(),
                    year: i.pointer("/show/year").and_then(Value::as_u64).map(|y| y as u32),
                    trakt_id: i.pointer("/show/ids/trakt")?.as_u64()?,
                    watchers: i.get("watchers").and_then(Value::as_u64),
                })
            })
            .collect())
    }
}

fn tokens_from(v: &Value) -> Result<TraktTokens> {
    let access = v.get("access_token").and_then(Value::as_str).ok_or_else(|| anyhow!("respuesta de token sin access_token"))?;
    let refresh = v.get("refresh_token").and_then(Value::as_str).unwrap_or_default();
    let created = v.get("created_at").and_then(Value::as_i64).unwrap_or_else(now);
    let expires_in = v.get("expires_in").and_then(Value::as_i64).unwrap_or(7_776_000);
    Ok(TraktTokens { access_token: access.into(), refresh_token: refresh.into(), expires_at: created + expires_in, username: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_grouped_by_season() {
        let link = TraktLink { kind: MediaKind::Show, trakt_id: 5, trakt_slug: None, title: "x".into(), year: None, season: 2, episode_offset: -12, tmdb: None, imdb: None, absolute: false, auto: false };
        let b = Trakt::history_body(&link, &[(2, 1), (2, 2), (3, 1)]);
        assert_eq!(b["shows"][0]["seasons"][0]["number"], 2);
        assert_eq!(b["shows"][0]["seasons"][0]["episodes"][1]["number"], 2);
        assert_eq!(b["shows"][0]["seasons"][1]["number"], 3);
    }
}

/// URL de activación con el código ya incluido (para el QR).
pub fn activation_link(dc: &DeviceCode) -> String {
    format!("{}/{}", dc.verification_url.trim_end_matches('/'), dc.user_code)
}

/// Genera un QR en SVG para mostrar en la TV y escanear con el móvil.
pub fn qr_svg(text: &str) -> Result<String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| anyhow!("QR: {e:?}"))?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .quiet_zone(true)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build())
}
