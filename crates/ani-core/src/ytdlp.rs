//! Integración con yt-dlp: localizar el binario, descargarlo y resolver enlaces.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;

use crate::models::{Stream, StreamKind};

#[cfg(windows)]
const BIN_NAME: &str = "yt-dlp.exe";
#[cfg(not(windows))]
const BIN_NAME: &str = "yt-dlp";

/// URL de descarga oficial del binario autónomo para esta plataforma.
pub fn download_url() -> Option<String> {
    const BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
    let file = if cfg!(any(target_os = "android", target_os = "ios")) {
        return None;
    } else if cfg!(windows) {
        if cfg!(target_arch = "x86") { "yt-dlp_x86.exe" } else { "yt-dlp.exe" }
    } else if cfg!(target_os = "macos") {
        "yt-dlp_macos"
    } else if cfg!(target_arch = "aarch64") {
        "yt-dlp_linux_aarch64"
    } else {
        "yt-dlp_linux"
    };
    Some(format!("{BASE}{file}"))
}

pub fn supported_on_this_platform() -> bool {
    !cfg!(target_os = "android") && !cfg!(target_os = "ios")
}

/// Busca yt-dlp: ruta configurada, carpeta de datos de la app o PATH.
pub fn find(custom: Option<&str>, data_dir: &Path) -> Option<PathBuf> {
    if let Some(c) = custom.map(str::trim).filter(|c| !c.is_empty()) {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    let local = data_dir.join(BIN_NAME);
    if local.is_file() {
        return Some(local);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(BIN_NAME)).find(|p| p.is_file())
}

fn command(bin: &Path) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut cmd = tokio::process::Command::new(bin);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: evita que aparezca una consola.
        cmd.creation_flags(0x0800_0000);
    }
    cmd.kill_on_drop(true);
    cmd
}

pub async fn version(bin: &Path) -> Result<String> {
    let out = tokio::time::timeout(Duration::from_secs(20), command(bin).arg("--version").output())
        .await
        .context("yt-dlp no respondió")??;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Ejecuta `yt-dlp -j` y construye el [`Stream`].
pub async fn resolve(bin: &Path, url: &str, referer: Option<&str>) -> Result<Stream> {
    let mut cmd = command(bin);
    cmd.args(["-j", "--no-warnings", "--no-playlist", "--socket-timeout", "20", "-f", "b/best"]);
    if let Some(r) = referer {
        cmd.args(["--referer", r]);
    }
    cmd.arg(url);
    let out = tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .map_err(|_| anyhow!("yt-dlp tardó demasiado"))?
        .context("no se pudo ejecutar yt-dlp")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or(err.trim());
        bail!("yt-dlp: {}", line.trim());
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let json_line = stdout.lines().find(|l| l.trim_start().starts_with('{')).ok_or_else(|| anyhow!("yt-dlp no devolvió JSON"))?;
    let v: Value = serde_json::from_str(json_line)?;
    stream_from_info(&v)
}

pub fn stream_from_info(v: &Value) -> Result<Stream> {
    let pick = |f: &Value| -> Option<(String, String, HashMap<String, String>)> {
        let url = f.get("url")?.as_str()?.to_string();
        let proto = f.get("protocol").and_then(Value::as_str).unwrap_or("").to_string();
        let headers = f
            .get("http_headers")
            .and_then(Value::as_object)
            .map(|h| h.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
            .unwrap_or_default();
        Some((url, proto, headers))
    };
    let (url, proto, headers) = pick(v)
        .or_else(|| {
            // Algunos extractores sólo devuelven la lista de formatos.
            v.get("formats")?.as_array()?.iter().rev().find_map(|f| {
                let has_v = f.get("vcodec").and_then(Value::as_str) != Some("none");
                let has_a = f.get("acodec").and_then(Value::as_str) != Some("none");
                if has_v && has_a { pick(f) } else { None }
            })
        })
        .ok_or_else(|| anyhow!("yt-dlp no encontró un formato reproducible"))?;
    let kind = if proto.contains("m3u8") {
        StreamKind::Hls
    } else if proto.contains("dash") {
        StreamKind::Dash
    } else {
        Stream::guess_kind(&url)
    };
    Ok(Stream {
        url,
        kind,
        headers,
        via: "yt-dlp".into(),
        title: v.get("title").and_then(Value::as_str).map(str::to_string),
    })
}

/// Descarga el binario oficial a la carpeta de datos de la app.
pub async fn download(client: &reqwest::Client, data_dir: &Path) -> Result<PathBuf> {
    let url = download_url().ok_or_else(|| anyhow!("yt-dlp no se puede instalar en esta plataforma"))?;
    tokio::fs::create_dir_all(data_dir).await?;
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(600))
        .send()
        .await?
        .error_for_status()
        .context("no se pudo descargar yt-dlp")?;
    let bytes = resp.bytes().await?;
    let dest = data_dir.join(BIN_NAME);
    let tmp = data_dir.join(format!("{BIN_NAME}.part"));
    tokio::fs::write(&tmp, &bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).await?;
    }
    tokio::fs::rename(&tmp, &dest).await?;
    Ok(dest)
}

/// `yt-dlp -U` (sólo funciona con el binario oficial).
pub async fn update(bin: &Path) -> Result<String> {
    let out = tokio::time::timeout(Duration::from_secs(300), command(bin).arg("-U").output()).await??;
    let mut s = String::from_utf8_lossy(&out.stdout).to_string();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_info() {
        let v: Value = serde_json::json!({
            "title": "x", "url": "https://cdn/x/master.m3u8", "protocol": "m3u8_native",
            "http_headers": {"Referer": "https://host/", "User-Agent": "UA"}
        });
        let s = stream_from_info(&v).unwrap();
        assert_eq!(s.kind, StreamKind::Hls);
        assert_eq!(s.headers.get("Referer").unwrap(), "https://host/");
    }
}
