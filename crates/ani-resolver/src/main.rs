//! `ani-resolver`: servidor HTTP mínimo que resuelve enlaces con yt-dlp.
//!
//! Pensado para Android TV, donde yt-dlp no puede ejecutarse: lo lanzas en tu
//! PC (o en un servidor de casa) y en Ajustes → Reproducción pones su URL.
//!
//! Uso: `ani-resolver [--port 7878] [--token SECRETO] [--ytdlp RUTA]`
//!
//! API: `GET /resolve?url=<enlace>&referer=<opcional>` → JSON `Stream`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ani_core::{resolver, scraper_def::ScraperDef, ytdlp};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

struct AppState {
    client: reqwest_client::Client,
    cfg: tokio::sync::RwLock<resolver::ResolverConfig>,
    token: Option<String>,
}

mod reqwest_client {
    pub type Client = ani_core::http::Client;
}

#[derive(Deserialize)]
struct ResolveQ {
    url: String,
    referer: Option<String>,
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();

    let port: u16 = arg("--port").and_then(|p| p.parse().ok()).unwrap_or(7878);
    let token = arg("--token").or_else(|| std::env::var("ANI_RESOLVER_TOKEN").ok()).filter(|t| !t.is_empty());
    let data_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("."));
    let client = ani_core::http::build_client();

    let mut bin = ytdlp::find(arg("--ytdlp").as_deref(), &data_dir);
    if bin.is_none() {
        tracing::info!("yt-dlp no encontrado, descargando en {}", data_dir.display());
        bin = Some(ytdlp::download(&client, &data_dir).await?);
    }
    let bin = bin.unwrap();
    tracing::info!("yt-dlp {} en {}", ytdlp::version(&bin).await.unwrap_or_default(), bin.display());

    let mut cfg = resolver::ResolverConfig::from_def(&ScraperDef::embedded());
    cfg.mode = resolver::ResolveMode::Auto;
    cfg.ytdlp = Some(bin.clone());

    // Autoactualización diaria de yt-dlp.
    tokio::spawn(async move {
        loop {
            match ytdlp::update(&bin).await {
                Ok(out) => tracing::info!("yt-dlp -U: {}", out.lines().last().unwrap_or("")),
                Err(e) => tracing::warn!("no se pudo actualizar yt-dlp: {e:#}"),
            }
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });

    let state = Arc::new(AppState { client, cfg: tokio::sync::RwLock::new(cfg), token });
    let app = Router::new()
        .route("/", get(|| async { "ani-resolver OK" }))
        .route("/resolve", get(resolve))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!("ani-resolver escuchando en http://0.0.0.0:{port}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn resolve(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<ResolveQ>) -> Response {
    if let Some(t) = &st.token {
        let ok = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim_start_matches("Bearer ").trim() == t)
            .unwrap_or(false);
        if !ok {
            return (StatusCode::UNAUTHORIZED, "token incorrecto").into_response();
        }
    }
    let cfg = st.cfg.read().await.clone();
    // El remoto sólo usa yt-dlp + nativo; nunca se llama a sí mismo.
    let cfg = resolver::ResolverConfig { remote_url: None, ..cfg };
    match resolver::resolve(&st.client, &cfg, &q.url, q.referer.as_deref()).await {
        Ok(s) if s.kind != ani_core::StreamKind::Embed => Json(s).into_response(),
        Ok(s) => (StatusCode::UNPROCESSABLE_ENTITY, s.via).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
    }
}
