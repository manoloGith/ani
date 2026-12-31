//! Actualizaciones de la app desde las versiones publicadas en GitHub
//! (incluidas las beta, marcadas como prelanzamiento).

use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::cmp::Ordering;

pub const RELEASES_URL: &str = "https://api.github.com/repos/manoloGith/ani/releases?per_page=20";

/// Compara versiones semánticas («0.2.0», «v0.2.1-beta.2»). Una beta es menor
/// que la versión final con el mismo número.
pub fn cmp_versions(a: &str, b: &str) -> Ordering {
    fn split(v: &str) -> (Vec<u64>, Option<Vec<String>>) {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let v = v.split('+').next().unwrap_or(v);
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').map(str::to_string).collect())),
            None => (v, None),
        };
        let mut nums: Vec<u64> = core.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        nums.resize(3, 0);
        (nums, pre)
    }
    let (ca, pa) = split(a);
    let (cb, pb) = split(b);
    match ca.cmp(&cb) {
        Ordering::Equal => {}
        o => return o,
    }
    match (pa, pb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
            x.len().cmp(&y.len())
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct UpdateInfo {
    pub current: String,
    pub available: bool,
    pub version: String,
    pub name: String,
    pub notes: String,
    pub prerelease: bool,
    pub page_url: String,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
    pub size: u64,
}

/// Elige la versión más nueva (con o sin betas) y el archivo de esta plataforma.
/// `asset_suffix`: «.apk» en Android, «.exe» en Windows.
pub fn pick(releases: &Value, current: &str, betas: bool, asset_suffix: &str) -> UpdateInfo {
    let mut best: Option<&Value> = None;
    for r in releases.as_array().into_iter().flatten() {
        if r.get("draft").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        if !betas && r.get("prerelease").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let tag = r.get("tag_name").and_then(Value::as_str).unwrap_or("");
        // Sólo cuenta si trae el archivo de esta plataforma.
        let has = r.get("assets").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.get("name").and_then(Value::as_str).is_some_and(|n| n.to_lowercase().ends_with(asset_suffix))));
        if tag.is_empty() || !has {
            continue;
        }
        if best.is_none_or(|b| cmp_versions(tag, b.get("tag_name").and_then(Value::as_str).unwrap_or("")) == Ordering::Greater) {
            best = Some(r);
        }
    }
    let mut info = UpdateInfo { current: current.to_string(), ..Default::default() };
    let Some(r) = best else { return info };
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    info.version = s("tag_name").trim_start_matches('v').to_string();
    info.name = s("name");
    info.notes = s("body");
    info.page_url = s("html_url");
    info.prerelease = r.get("prerelease").and_then(Value::as_bool).unwrap_or(false);
    if let Some(a) = r.get("assets").and_then(Value::as_array).and_then(|a| a.iter().find(|x| x.get("name").and_then(Value::as_str).is_some_and(|n| n.to_lowercase().ends_with(asset_suffix)))) {
        info.asset_url = a.get("browser_download_url").and_then(Value::as_str).map(str::to_string);
        info.asset_name = a.get("name").and_then(Value::as_str).map(str::to_string);
        info.size = a.get("size").and_then(Value::as_u64).unwrap_or(0);
    }
    info.available = cmp_versions(&info.version, current) == Ordering::Greater && info.asset_url.is_some();
    info
}

pub async fn check(client: &reqwest::Client, current: &str, betas: bool, asset_suffix: &str) -> Result<UpdateInfo> {
    let v: Value = client
        .get(RELEASES_URL)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "Ani")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .context("GitHub no responde")?
        .error_for_status()?
        .json()
        .await?;
    Ok(pick(&v, current, betas, asset_suffix))
}

/// Descarga el archivo de la actualización.
pub async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let resp = client.get(url).header("User-Agent", "Ani").timeout(std::time::Duration::from_secs(600)).send().await.context("no se pudo descargar la actualización")?;
    let resp = resp.error_for_status()?;
    let bytes = resp.bytes().await.context("descarga cortada")?;
    if bytes.len() < 100_000 {
        return Err(anyhow!("la descarga no parece la app ({} bytes)", bytes.len()));
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(cmp_versions("0.2.0", "0.1.0"), Ordering::Greater);
        assert_eq!(cmp_versions("v0.2.0-beta.1", "0.2.0"), Ordering::Less);
        assert_eq!(cmp_versions("0.2.1-beta.1", "0.2.0"), Ordering::Greater);
        assert_eq!(cmp_versions("0.2.1-beta.2", "0.2.1-beta.10"), Ordering::Less);
        assert_eq!(cmp_versions("0.2.1", "0.2.1-beta.3"), Ordering::Greater);
        assert_eq!(cmp_versions("v1.0.0", "1.0.0"), Ordering::Equal);
    }

    #[test]
    fn picks_newest_with_asset() {
        let v = serde_json::json!([
            {"tag_name":"v0.3.0-beta.1","prerelease":true,"draft":false,"name":"Beta","body":"b","html_url":"u","assets":[{"name":"ani-androidtv.apk","browser_download_url":"https://x/a.apk","size":5}]},
            {"tag_name":"v0.2.1","prerelease":false,"draft":false,"assets":[{"name":"Ani.exe","browser_download_url":"https://x/Ani.exe","size":9},{"name":"ani-androidtv.apk","browser_download_url":"https://x/b.apk","size":5}]},
            {"tag_name":"v0.9.0","prerelease":false,"draft":true,"assets":[{"name":"ani-androidtv.apk","browser_download_url":"https://x/c.apk"}]}
        ]);
        let a = pick(&v, "0.2.0", true, ".apk");
        assert!(a.available && a.prerelease && a.version == "0.3.0-beta.1");
        let a = pick(&v, "0.2.0", false, ".apk");
        assert_eq!(a.version, "0.2.1");
        let w = pick(&v, "0.2.0", true, ".exe");
        assert_eq!(w.asset_url.as_deref(), Some("https://x/Ani.exe"));
        assert!(!pick(&v, "0.3.0", true, ".apk").available);
    }
}
