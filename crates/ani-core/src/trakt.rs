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
        if client_id.trim().is_empty() || client_secret.trim().is_empty() {
            bail!("configura el Client ID y el Client Secret de Trakt en Ajustes");
        }
        Ok(Self { client, client_id: client_id.trim().into(), client_secret: client_secret.trim().into() })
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
            .json(&json!({ "code": device_code, "client_id": self.client_id, "client_secret": self.client_secret }))
            .send()
            .await?;
        match resp.status().as_u16() {
            200 => {
                let v: Value = resp.json().await?;
                let mut tokens = tokens_from(&v)?;
                tokens.username = self.username(&tokens.access_token).await.ok();
                Ok(PollResult::Done { tokens })
            }
            400 => Ok(PollResult::Pending),
            429 => Ok(PollResult::SlowDown),
            404 | 409 | 410 => Ok(PollResult::Expired),
            418 => Ok(PollResult::Denied),
            s => Err(anyhow!("Trakt respondió {s} al pedir el token")),
        }
    }

    pub async fn refresh(&self, tokens: &TraktTokens) -> Result<TraktTokens> {
        let v = self
            .send_json(self.req(reqwest::Method::POST, "/oauth/token", None).json(&json!({
                "refresh_token": tokens.refresh_token,
                "client_id": self.client_id,
                "client_secret": self.client_secret,
                "redirect_uri": "urn:ietf:wg:oauth:2.0:oob",
                "grant_type": "refresh_token"
            })))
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
            .send_json(self.req(reqwest::Method::POST, "/oauth/revoke", None).json(&json!({
                "token": tokens.access_token, "client_id": self.client_id, "client_secret": self.client_secret
            })))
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
            });
        }
        Ok(out)
    }

    fn item_body(link: &TraktLink, episode: u32) -> Value {
        match link.kind {
            MediaKind::Movie => json!({ "movie": { "ids": { "trakt": link.trakt_id } } }),
            MediaKind::Show => {
                let n = (episode as i64 + link.episode_offset as i64).max(1);
                json!({ "show": { "ids": { "trakt": link.trakt_id } }, "episode": { "season": link.season, "number": n } })
            }
        }
    }

    pub async fn scrobble(&self, token: &str, action: ScrobbleAction, link: &TraktLink, episode: u32, progress: f64) -> Result<()> {
        let path = match action {
            ScrobbleAction::Start => "/scrobble/start",
            ScrobbleAction::Pause => "/scrobble/pause",
            ScrobbleAction::Stop => "/scrobble/stop",
        };
        let mut body = Self::item_body(link, episode);
        body["progress"] = json!(progress.clamp(0.0, 100.0));
        match self.send_json(self.req(reqwest::Method::POST, path, Some(token)).json(&body)).await {
            Ok(_) => Ok(()),
            // 409: ya se registró hace poco; no es un error real.
            Err(e) if e.to_string().contains("409") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Marca como visto en el historial (sin scrobble).
    pub async fn add_history(&self, token: &str, link: &TraktLink, episodes: &[u32]) -> Result<()> {
        let body = match link.kind {
            MediaKind::Movie => json!({ "movies": [{ "ids": { "trakt": link.trakt_id } }] }),
            MediaKind::Show => {
                let eps: Vec<Value> = episodes.iter().map(|e| json!({ "number": (*e as i64 + link.episode_offset as i64).max(1) })).collect();
                json!({ "shows": [{ "ids": { "trakt": link.trakt_id }, "seasons": [{ "number": link.season, "episodes": eps }] }] })
            }
        };
        self.send_json(self.req(reqwest::Method::POST, "/sync/history", Some(token)).json(&body)).await?;
        Ok(())
    }

    pub async fn remove_history(&self, token: &str, link: &TraktLink, episodes: &[u32]) -> Result<()> {
        let body = match link.kind {
            MediaKind::Movie => json!({ "movies": [{ "ids": { "trakt": link.trakt_id } }] }),
            MediaKind::Show => {
                let eps: Vec<Value> = episodes.iter().map(|e| json!({ "number": (*e as i64 + link.episode_offset as i64).max(1) })).collect();
                json!({ "shows": [{ "ids": { "trakt": link.trakt_id }, "seasons": [{ "number": link.season, "episodes": eps }] }] })
            }
        };
        self.send_json(self.req(reqwest::Method::POST, "/sync/history/remove", Some(token)).json(&body)).await?;
        Ok(())
    }

    /// Episodios (numeración jkanime) marcados como vistos en Trakt.
    pub async fn watched_episodes(&self, token: &str, link: &TraktLink) -> Result<BTreeSet<u32>> {
        let mut out = BTreeSet::new();
        match link.kind {
            MediaKind::Movie => {
                let v = self.send_json(self.req(reqwest::Method::GET, &format!("/sync/history/movies/{}", link.trakt_id), Some(token))).await?;
                if v.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
                    out.insert(1);
                }
            }
            MediaKind::Show => {
                let v = self
                    .send_json(self.req(reqwest::Method::GET, &format!("/shows/{}/progress/watched", link.trakt_id), Some(token)).query(&[("hidden", "false"), ("specials", "false")]))
                    .await?;
                for s in v.get("seasons").and_then(Value::as_array).cloned().unwrap_or_default() {
                    if s.get("number").and_then(Value::as_u64) != Some(link.season as u64) {
                        continue;
                    }
                    for e in s.get("episodes").and_then(Value::as_array).cloned().unwrap_or_default() {
                        if e.get("completed").and_then(Value::as_bool).unwrap_or(false) {
                            if let Some(n) = e.get("number").and_then(Value::as_i64) {
                                let jk = n - link.episode_offset as i64;
                                if jk >= 1 {
                                    out.insert(jk as u32);
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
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
    fn episode_body_with_offset() {
        let link = TraktLink { kind: MediaKind::Show, trakt_id: 5, trakt_slug: None, title: "x".into(), year: None, season: 2, episode_offset: -12 };
        let b = Trakt::item_body(&link, 13);
        assert_eq!(b["episode"]["season"], 2);
        assert_eq!(b["episode"]["number"], 1);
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
