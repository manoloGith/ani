//! Real-Debrid como puente opcional: convierte enlaces de hosts compatibles
//! (Mega, Streamtape, Mixdrop, Filemoon…) en enlaces directos rápidos.
//!
//! Se puede vincular con un token de API (real-debrid.com/apitoken) o por
//! código de dispositivo con QR, igual que Trakt.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::{Stream, StreamKind};

pub const API: &str = "https://api.real-debrid.com/rest/1.0";
pub const OAUTH: &str = "https://api.real-debrid.com/oauth/v2";
/// Client ID público para apps de código abierto (flujo de dispositivo).
pub const OPEN_SOURCE_CLIENT_ID: &str = "X245A4XAIBGVM";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RdAuth {
    pub client_id: String,
    pub client_secret: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    #[serde(default)]
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RdDevice {
    pub device_code: String,
    pub user_code: String,
    pub interval: u64,
    pub expires_in: u64,
    pub verification_url: String,
    #[serde(default)]
    pub direct_verification_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RdUser {
    pub username: String,
    pub premium: bool,
    pub expiration: Option<String>,
}

#[derive(Clone)]
pub struct RealDebrid {
    client: reqwest::Client,
    token: String,
    /// Usar siempre la versión HLS transcodificada (H.264), más ligera de decodificar.
    pub prefer_hls: bool,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn json_or_err(resp: reqwest::Response) -> Result<Value> {
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or(text);
        bail!("Real-Debrid {status}: {msg}");
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&text)?)
}

impl RealDebrid {
    pub fn new(client: reqwest::Client, token: &str) -> Option<Self> {
        let token = token.trim();
        (!token.is_empty()).then(|| Self { client, token: token.to_string(), prefer_hls: false })
    }

    pub async fn user(&self) -> Result<RdUser> {
        let v = json_or_err(self.client.get(format!("{API}/user")).bearer_auth(&self.token).send().await?).await?;
        Ok(RdUser {
            username: v.get("username").and_then(Value::as_str).unwrap_or("").to_string(),
            premium: v.get("type").and_then(Value::as_str) == Some("premium"),
            expiration: v.get("expiration").and_then(Value::as_str).map(str::to_string),
        })
    }

    /// Dominios que Real-Debrid sabe desrestringir.
    pub async fn domains(&self) -> Result<Vec<String>> {
        let v = json_or_err(self.client.get(format!("{API}/hosts/domains")).bearer_auth(&self.token).send().await?).await?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_lowercase)).collect()).unwrap_or_default())
    }

    /// Convierte el enlace en un stream directo.
    pub async fn unrestrict(&self, link: &str) -> Result<Stream> {
        let resp = self
            .client
            .post(format!("{API}/unrestrict/link"))
            .bearer_auth(&self.token)
            .form(&[("link", link)])
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .context("no se pudo contactar con Real-Debrid")?;
        let v = json_or_err(resp).await?;
        // Archivos que la WebView no reproduce (mkv, avi…): se pide la versión HLS transcodificada.
        let mime = v.get("mimeType").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let fname = v.get("filename").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let playable = mime.contains("mp4") || mime.contains("webm") || fname.ends_with(".mp4") || fname.ends_with(".webm") || fname.ends_with(".m3u8");
        if !playable || self.prefer_hls {
            if let Some(id) = v.get("id").and_then(Value::as_str) {
                match self.transcode(id).await {
                    Ok(hls) => return Ok(Stream { url: hls, kind: StreamKind::Hls, headers: Default::default(), via: "Real-Debrid (HLS)".into(), title: v.get("filename").and_then(Value::as_str).map(str::to_string) }),
                    Err(e) => tracing::info!("Real-Debrid sin transcodificación para {fname}: {e:#}"),
                }
            }
        }
        let url = v.get("download").and_then(Value::as_str).ok_or_else(|| anyhow!("Real-Debrid no devolvió enlace"))?.to_string();
        let filename = v.get("filename").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let kind = if filename.ends_with(".m3u8") { StreamKind::Hls } else { Stream::guess_kind(&url) };
        Ok(Stream { url, kind, headers: Default::default(), via: "Real-Debrid".into(), title: v.get("filename").and_then(Value::as_str).map(str::to_string) })
    }
}

impl RealDebrid {
    /// Enlace HLS de la transcodificación de Real-Debrid.
    async fn transcode(&self, id: &str) -> Result<String> {
        let v = json_or_err(self.client.get(format!("{API}/streaming/transcode/{id}")).bearer_auth(&self.token).send().await?).await?;
        v.pointer("/apple/full")
            .and_then(Value::as_str)
            .or_else(|| v.get("apple").and_then(Value::as_object).and_then(|o| o.values().find_map(Value::as_str)))
            .map(str::to_string)
            .ok_or_else(|| anyhow!("sin HLS"))
    }
}

/// Real-Debrid entiende mejor los enlaces de descarga que los de "embed".
pub fn normalize_link(link: &str) -> String {
    let l = link.to_lowercase();
    if l.contains("streamtape") {
        return link.replace("/e/", "/v/");
    }
    if l.contains("mixdrop") || l.contains("mxdrop") {
        return link.replace("/e/", "/f/");
    }
    if l.contains("dood") {
        return link.replace("/e/", "/d/");
    }
    if l.contains("mega.nz/embed") {
        return link.replace("/embed/", "/file/");
    }
    link.to_string()
}

/// ¿El host del enlace está en la lista de Real-Debrid?
pub fn host_supported(link: &str, domains: &[String]) -> bool {
    let Some(host) = url::Url::parse(link).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_lowercase())) else { return false };
    domains.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

// ---------------------------------------------------------------- vinculación por dispositivo

pub async fn device_start(client: &reqwest::Client) -> Result<RdDevice> {
    let v = json_or_err(
        client
            .get(format!("{OAUTH}/device/code"))
            .query(&[("client_id", OPEN_SOURCE_CLIENT_ID), ("new_credentials", "yes")])
            .send()
            .await?,
    )
    .await?;
    Ok(serde_json::from_value(v)?)
}

/// `Ok(None)` mientras el usuario no haya aprobado.
pub async fn device_poll(client: &reqwest::Client, device_code: &str) -> Result<Option<RdAuth>> {
    let resp = client
        .get(format!("{OAUTH}/device/credentials"))
        .query(&[("client_id", OPEN_SOURCE_CLIENT_ID), ("code", device_code)])
        .send()
        .await?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let creds: Value = resp.json().await?;
    let cid = creds.get("client_id").and_then(Value::as_str).ok_or_else(|| anyhow!("sin client_id"))?.to_string();
    let secret = creds.get("client_secret").and_then(Value::as_str).ok_or_else(|| anyhow!("sin client_secret"))?.to_string();
    let tok = token_request(client, &cid, &secret, device_code).await?;
    Ok(Some(tok))
}

async fn token_request(client: &reqwest::Client, cid: &str, secret: &str, code: &str) -> Result<RdAuth> {
    let v = json_or_err(
        client
            .post(format!("{OAUTH}/token"))
            .form(&[("client_id", cid), ("client_secret", secret), ("code", code), ("grant_type", "http://oauth.net/grant_type/device/1.0")])
            .send()
            .await?,
    )
    .await?;
    Ok(RdAuth {
        client_id: cid.into(),
        client_secret: secret.into(),
        access_token: v.get("access_token").and_then(Value::as_str).ok_or_else(|| anyhow!("sin access_token"))?.into(),
        refresh_token: v.get("refresh_token").and_then(Value::as_str).unwrap_or("").into(),
        expires_at: now() + v.get("expires_in").and_then(Value::as_i64).unwrap_or(3600),
        username: None,
    })
}

/// Renueva el token si caduca en menos de 10 minutos.
pub async fn ensure_fresh(client: &reqwest::Client, auth: &RdAuth) -> Result<Option<RdAuth>> {
    if auth.expires_at - now() > 600 {
        return Ok(None);
    }
    let mut a = token_request(client, &auth.client_id, &auth.client_secret, &auth.refresh_token).await?;
    a.username = auth.username.clone();
    Ok(Some(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        let d = vec!["mega.nz".to_string(), "streamtape.com".to_string()];
        assert!(host_supported("https://mega.nz/file/abc", &d));
        assert!(host_supported("https://www.streamtape.com/e/x", &d));
        assert!(!host_supported("https://jkanime.net/um.php?e=1", &d));
    }
}
