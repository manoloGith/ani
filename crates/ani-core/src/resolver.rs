//! Resolución de enlaces de servidores a streams reproducibles.
//!
//! 1. Real-Debrid va aparte (`resolve_rd`): el reproductor lo prueba primero
//!    con todos los servidores.
//! 2. Nozomi (jkanime) con su extractor propio; el resto con el scraper de su
//!    servidor (`hosts`, archivos JSON actualizables) y, si falla, el
//!    extractor genérico.
//! 3. Si todo falla se devuelve un stream `Embed` para mostrar el reproductor
//!    del servidor en un iframe.

use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::USER_AGENT;
use crate::models::{Stream, StreamKind};
use crate::unpacker;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ResolveMode {
    /// (Los antiguos «ytdlp» y «remote» pasan a automático.)
    #[default]
    #[serde(alias = "ytdlp", alias = "remote")]
    Auto,
    Native,
    Embed,
}

#[derive(Clone, Default)]
pub struct ResolverConfig {
    pub mode: ResolveMode,
    pub jk_base: String,
    /// Marcadores de URL de los reproductores propios de la web (del scraper JSON).
    pub own_markers: Vec<String>,
    pub nozomi_redirect: String,
    pub nozomi_api: String,
    /// Real-Debrid (opcional): se intenta primero con los hosts compatibles.
    pub realdebrid: Option<crate::realdebrid::RealDebrid>,
    pub rd_domains: Vec<String>,
    /// Scrapers de servidores (VOE, Streamwish…), actualizables.
    pub hosts: std::sync::Arc<Vec<crate::hosts::HostDef>>,
}

impl ResolverConfig {
    pub fn from_def(def: &crate::scraper_def::ScraperDef) -> Self {
        Self {
            jk_base: def.base_url.trim_end_matches('/').to_string(),
            own_markers: def.own_player_markers.clone(),
            nozomi_redirect: def.fill(&def.paths.nozomi_redirect, &[]),
            nozomi_api: def.fill(&def.paths.nozomi_api, &[]),
            ..Default::default()
        }
    }

    fn is_own_player(&self, url: &str) -> bool {
        let l = url.to_lowercase();
        let host = url::Url::parse(&self.jk_base).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        (host.is_empty() || l.contains(&host)) && self.own_markers.iter().any(|m| l.contains(&m.to_lowercase()))
    }
}

pub async fn resolve(client: &reqwest::Client, cfg: &ResolverConfig, url: &str, referer: Option<&str>, server: Option<&str>) -> Result<Stream> {
    let referer = referer.map(str::to_string).unwrap_or_else(|| format!("{}/", cfg.jk_base));
    let error = if cfg.mode == ResolveMode::Embed {
        None
    } else {
        match native(client, url, &referer, cfg, server).await {
            Ok(s) if !s.url.is_empty() => return Ok(s),
            Ok(_) => Some("vacío".to_string()),
            Err(e) => {
                tracing::info!("no se pudo resolver {url}: {e:#}");
                Some(format!("{e:#}"))
            }
        }
    };
    Ok(Stream {
        url: url.to_string(),
        kind: StreamKind::Embed,
        headers: HashMap::new(),
        via: match error {
            Some(e) => format!("embed ({e})"),
            None => "embed".into(),
        },
        title: None,
    })
}

/// Intenta el enlace sólo a través de Real-Debrid (fase 1 del reproductor).
pub async fn resolve_rd(cfg: &ResolverConfig, url: &str) -> Result<Stream> {
    let rd = cfg.realdebrid.as_ref().ok_or_else(|| anyhow!("Real-Debrid no está vinculado"))?;
    if cfg.is_own_player(url) {
        bail!("reproductor propio de la web, Real-Debrid no lo admite");
    }
    let link = crate::realdebrid::normalize_link(url);
    if !cfg.rd_domains.is_empty() && !crate::realdebrid::host_supported(&link, &cfg.rd_domains) {
        let host = url::Url::parse(&link).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        bail!("{host} no es compatible con Real-Debrid");
    }
    rd.unrestrict(&link).await
}

// ====================================================================== nativos

static RE_URL_QUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"url\s*:\s*['"]([^'"]+)['"]"#).unwrap());
static RE_M3U8: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?:\\?/\\?/[^"'\s<>]+?\.m3u8[^"'\s<>]*"#).unwrap());
static RE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:file|src)\s*:\s*["'](https?://[^"']+?\.(?:mp4|m3u8)[^"']*)["']"#).unwrap());
static RE_SOURCE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<source[^>]+src=["'](https?://[^"']+)["']"#).unwrap());
static RE_MP4: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?:\\?/\\?/[^"'\s<>]+?\.mp4(?:\?[^"'\s<>]*)?"#).unwrap());
static RE_LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"window\.location\.href\s*=\s*['"](https?://[^'"]+)['"]"#).unwrap());
static RE_VOE_HLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"['"]hls['"]\s*:\s*['"]([^'"]+)['"]"#).unwrap());
static RE_INPUT_VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<input[^>]+value=["']([^"']+)["']"#).unwrap());
static RE_OKRU_OPTIONS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"data-options=["']([^"']+)["']"#).unwrap());

fn origin_of(url: &str) -> String {
    url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default()
}

fn headers_for(page_url: &str) -> HashMap<String, String> {
    let origin = origin_of(page_url);
    let mut h = HashMap::new();
    h.insert("User-Agent".into(), USER_AGENT.into());
    if !origin.is_empty() {
        h.insert("Referer".into(), format!("{origin}/"));
        h.insert("Origin".into(), origin);
    }
    h
}

fn stream(url: String, page_url: &str) -> Stream {
    let url = url.replace("\\/", "/");
    Stream { kind: Stream::guess_kind(&url), url, headers: headers_for(page_url), via: "nativo".into(), title: None }
}

async fn fetch(client: &reqwest::Client, url: &str, referer: &str) -> Result<(String, reqwest::header::HeaderMap, String)> {
    let resp = client.get(url).header("Referer", referer).send().await?;
    let final_url = resp.url().to_string();
    let headers = resp.headers().clone();
    let ct = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
    if ct.starts_with("video/") || ct.contains("octet-stream") {
        return Ok((final_url, headers, String::new()));
    }
    let body = resp.text().await?;
    Ok((final_url, headers, body))
}

pub async fn native(client: &reqwest::Client, url: &str, referer: &str, cfg: &ResolverConfig, server: Option<&str>) -> Result<Stream> {
    let l = url.to_lowercase();
    if l.contains("um2.php") || l.contains("/um2") || l.contains("nozomi") {
        return nozomi(client, url, cfg).await;
    }
    if let Some(def) = crate::hosts::find_for(&cfg.hosts, url, server) {
        match crate::hosts::extract(client, def, url, referer).await {
            Ok(s) => return Ok(s),
            Err(e) => {
                tracing::info!("scraper {} falló: {e:#}", def.name);
                let fallback = if l.contains("ok.ru") { okru(client, url).await } else { generic(client, url, referer).await };
                // El genérico también se comprueba, y el registro muestra por qué falló el scraper.
                return match fallback {
                    Ok(s) => match crate::hosts::probe(client, &s).await {
                        Ok(()) => Ok(Stream { via: format!("genérico (el scraper {} falló: {e:#})", def.name), ..s }),
                        Err(e2) => Err(anyhow!("{e:#} · genérico: el enlace no sirve: {e2:#}")),
                    },
                    Err(e2) => Err(anyhow!("{e:#} · genérico: {e2:#}")),
                };
            }
        }
    }
    if l.contains("ok.ru") {
        return okru(client, url).await;
    }
    generic(client, url, referer).await
}

/// Extractor genérico: busca m3u8/mp4 en el HTML y en scripts empaquetados.
async fn generic(client: &reqwest::Client, url: &str, referer: &str) -> Result<Stream> {
    let (mut final_url, headers, mut html) = fetch(client, url, referer).await?;
    let ct = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
    if ct.starts_with("video/") || ct.contains("octet-stream") {
        return Ok(stream(final_url.clone(), &final_url));
    }
    if ct.contains("mpegurl") {
        return Ok(Stream { kind: StreamKind::Hls, ..stream(final_url.clone(), &final_url) });
    }
    // Redirección por JavaScript (Voe y otros).
    if let Some(cap) = RE_LOCATION.captures(&html) {
        let next = cap[1].to_string();
        if html.len() < 20_000 {
            let (u, _, h) = fetch(client, &next, url).await?;
            final_url = u;
            html = h;
        }
    }
    let mut texts = vec![html.clone()];
    texts.extend(unpacker::unpack_all(&html));

    for t in &texts {
        if let Some(cap) = RE_VOE_HLS.captures(t) {
            let v = cap[1].to_string();
            let decoded = if v.starts_with("http") {
                Some(v)
            } else {
                base64::engine::general_purpose::STANDARD.decode(&v).ok().and_then(|b| String::from_utf8(b).ok())
            };
            if let Some(d) = decoded.filter(|d| d.starts_with("http")) {
                return Ok(Stream { kind: StreamKind::Hls, ..stream(d, &final_url) });
            }
        }
    }
    for t in &texts {
        if let Some(m) = RE_M3U8.find(t) {
            return Ok(stream(m.as_str().to_string(), &final_url));
        }
    }
    for t in &texts {
        for re in [&*RE_FILE, &*RE_SOURCE_TAG, &*RE_URL_QUOTE] {
            if let Some(cap) = re.captures(t) {
                let u = cap[1].to_string();
                if u.starts_with("http") && !u.ends_with(".js") && !u.ends_with(".css") && !u.contains(".html") {
                    return Ok(stream(u, &final_url));
                }
            }
        }
    }
    for t in &texts {
        if let Some(m) = RE_MP4.find(t) {
            return Ok(stream(m.as_str().to_string(), &final_url));
        }
    }
    bail!("no se encontró el vídeo en {}", origin_of(&final_url))
}

/// Reproductor "Nozomi" de jkanime (um2.php → gsplay).
async fn nozomi(client: &reqwest::Client, url: &str, cfg: &ResolverConfig) -> Result<Stream> {
    let (_, _, html) = fetch(client, url, url).await?;
    let key = RE_INPUT_VALUE.captures(&html).map(|c| c[1].to_string()).ok_or_else(|| anyhow!("Nozomi: sin clave"))?;
    let resp = client
        .post(&cfg.nozomi_redirect)
        .header("Referer", url)
        .form(&[("data", key.as_str())])
        .send()
        .await?;
    let loc = resp.url().to_string();
    let post_key = loc.split("player.html#").nth(1).ok_or_else(|| anyhow!("Nozomi: redirección inesperada"))?.to_string();
    let v: Value = client
        .post(&cfg.nozomi_api)
        .header("Referer", &loc)
        .form(&[("v", post_key.as_str())])
        .send()
        .await?
        .json()
        .await?;
    let file = v.get("file").and_then(Value::as_str).ok_or_else(|| anyhow!("Nozomi: sin archivo"))?;
    Ok(stream(file.to_string(), &cfg.jk_base))
}

/// ok.ru: el manifiesto está en `data-options` (JSON escapado).
async fn okru(client: &reqwest::Client, url: &str) -> Result<Stream> {
    let url = url.replace("/video/", "/videoembed/");
    let (final_url, _, html) = fetch(client, &url, "https://ok.ru/").await?;
    let raw = RE_OKRU_OPTIONS.captures(&html).map(|c| c[1].to_string()).ok_or_else(|| anyhow!("ok.ru: sin data-options"))?;
    let json = raw.replace("&quot;", "\"").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">");
    let v: Value = serde_json::from_str(&json)?;
    let meta_str = v.pointer("/flashvars/metadata").and_then(Value::as_str).ok_or_else(|| anyhow!("ok.ru: sin metadata"))?;
    let meta: Value = serde_json::from_str(meta_str)?;
    if let Some(hls) = meta.get("hlsManifestUrl").and_then(Value::as_str) {
        return Ok(Stream { kind: StreamKind::Hls, ..stream(hls.to_string(), &final_url) });
    }
    let best = meta
        .get("videos")
        .and_then(Value::as_array)
        .and_then(|v| v.iter().rev().find_map(|x| x.get("url").and_then(Value::as_str)))
        .ok_or_else(|| anyhow!("ok.ru: sin vídeos"))?;
    Ok(Stream { kind: StreamKind::Mp4, ..stream(best.to_string(), &final_url) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regexes() {
        let t = r#"jwplayer().setup({sources:[{file:"https://x.cdn/hls/abc/master.m3u8?t=1"}]})"#;
        assert_eq!(RE_M3U8.find(t).unwrap().as_str(), "https://x.cdn/hls/abc/master.m3u8?t=1");
        let d = r#"new DPlayer({video: {url: 'https://jk/stream/video.mp4', type:'auto'}})"#;
        assert_eq!(&RE_URL_QUOTE.captures(d).unwrap()[1], "https://jk/stream/video.mp4");
    }

    #[test]
    fn jk_detection() {
        let cfg = ResolverConfig::from_def(&crate::scraper_def::ScraperDef::embedded());
        assert!(cfg.is_own_player("https://jkanime.net/um.php?e=abc"));
        assert!(!cfg.is_own_player("https://streamwish.to/e/abc"));
        assert_eq!(cfg.nozomi_api, "https://jkanime.net/gsplay/api.php");
    }
}
