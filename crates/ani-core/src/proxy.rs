//! Proxy HTTP local (127.0.0.1) para los streams.
//!
//! Los hosts de vídeo suelen exigir `Referer`/`Origin` concretos y no envían
//! cabeceras CORS, así que el reproductor de la WebView no puede pedirles los
//! datos directamente. El proxy añade esas cabeceras, reenvía `Range` y
//! reescribe las listas HLS para que segmentos y claves también pasen por él.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use anyhow::Result;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Response, StatusCode};
use axum::routing::get;
use axum::Router;
use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::models::{Stream, StreamKind};

const MAX_SESSIONS: usize = 64;
const MAX_PLAYLIST: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Sessions {
    map: HashMap<String, HashMap<String, String>>,
    order: VecDeque<String>,
}

#[derive(Clone)]
struct AppState {
    client: reqwest::Client,
    sessions: Arc<RwLock<Sessions>>,
    port: u16,
}

#[derive(Clone)]
pub struct Proxy {
    state: AppState,
}

#[derive(Deserialize)]
struct Q {
    u: String,
}

impl Proxy {
    /// Arranca el proxy en un puerto libre. Debe llamarse dentro de un runtime Tokio.
    pub async fn start(client: reqwest::Client) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let state = AppState { client, sessions: Default::default(), port };
        let app = Router::new()
            .route("/s/{id}", get(handle).options(preflight))
            .with_state(state.clone());
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!("el proxy se detuvo: {e}");
            }
        });
        tracing::info!("proxy de streaming en 127.0.0.1:{port}");
        Ok(Self { state })
    }

    pub fn port(&self) -> u16 {
        self.state.port
    }

    /// Registra un stream y devuelve la URL local que debe usar el reproductor.
    pub async fn register(&self, stream: &Stream) -> String {
        if stream.kind == StreamKind::Embed {
            return stream.url.clone();
        }
        let id = Alphanumeric.sample_string(&mut rand::rng(), 16);
        {
            let mut s = self.state.sessions.write().await;
            s.map.insert(id.clone(), stream.headers.clone());
            s.order.push_back(id.clone());
            while s.order.len() > MAX_SESSIONS {
                if let Some(old) = s.order.pop_front() {
                    s.map.remove(&old);
                }
            }
        }
        proxied(self.state.port, &id, &stream.url)
    }
}

fn proxied(port: u16, id: &str, url: &str) -> String {
    let enc = percent_encoding::utf8_percent_encode(url, percent_encoding::NON_ALPHANUMERIC);
    format!("http://127.0.0.1:{port}/s/{id}?u={enc}")
}

fn cors(h: &mut HeaderMap) {
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"));
}

async fn preflight() -> Response<Body> {
    let mut r = Response::new(Body::empty());
    cors(r.headers_mut());
    r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, OPTIONS"));
    r
}

fn error(status: StatusCode, msg: impl Into<String>) -> Response<Body> {
    let mut r = Response::new(Body::from(msg.into()));
    *r.status_mut() = status;
    cors(r.headers_mut());
    r
}

async fn handle(State(st): State<AppState>, Path(id): Path<String>, Query(q): Query<Q>, req_headers: HeaderMap) -> Response<Body> {
    let headers = match st.sessions.read().await.map.get(&id).cloned() {
        Some(h) => h,
        None => return error(StatusCode::NOT_FOUND, "sesión de stream desconocida"),
    };
    let mut req = st.client.get(&q.u);
    for (k, v) in &headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if let Some(range) = req_headers.get(header::RANGE) {
        req = req.header(header::RANGE, range.clone());
    }
    let upstream = match req.send().await {
        Ok(r) => r,
        Err(e) => return error(StatusCode::BAD_GATEWAY, format!("error al pedir el stream: {e}")),
    };
    let status = upstream.status();
    let final_url = upstream.url().clone();
    let up_headers = upstream.headers().clone();
    let ct = up_headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let path = final_url.path().to_ascii_lowercase();
    let maybe_playlist = ct.contains("mpegurl") || path.ends_with(".m3u8") || ct.starts_with("text/") || ct.contains("json");
    let small = upstream.content_length().map(|l| (l as usize) < MAX_PLAYLIST).unwrap_or(true);

    if maybe_playlist && small && status.is_success() {
        let bytes = match upstream.bytes().await {
            Ok(b) => b,
            Err(e) => return error(StatusCode::BAD_GATEWAY, e.to_string()),
        };
        let trimmed = bytes.iter().skip_while(|b| b.is_ascii_whitespace() || **b == 0xEF || **b == 0xBB || **b == 0xBF).take(7).copied().collect::<Vec<u8>>();
        if trimmed == b"#EXTM3U" {
            let text = String::from_utf8_lossy(&bytes);
            let body = rewrite_playlist(&text, &final_url, st.port, &id);
            let mut r = Response::new(Body::from(body));
            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/vnd.apple.mpegurl"));
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            cors(r.headers_mut());
            return r;
        }
        let mut r = Response::new(Body::from(bytes));
        *r.status_mut() = status;
        copy_headers(&up_headers, r.headers_mut(), false);
        cors(r.headers_mut());
        return r;
    }

    let mut r = Response::new(Body::from_stream(upstream.bytes_stream()));
    *r.status_mut() = status;
    copy_headers(&up_headers, r.headers_mut(), true);
    cors(r.headers_mut());
    r
}

fn copy_headers(from: &reqwest::header::HeaderMap, to: &mut HeaderMap, with_length: bool) {
    let mut names = vec![header::CONTENT_TYPE, header::ACCEPT_RANGES, header::CONTENT_RANGE];
    if with_length {
        names.push(header::CONTENT_LENGTH);
    }
    for name in names {
        if let Some(v) = from.get(name.as_str()) {
            if let Ok(v) = HeaderValue::from_bytes(v.as_bytes()) {
                to.insert(name, v);
            }
        }
    }
    // Segmentos disfrazados de imagen (.jpg/.png): el reproductor necesita un tipo neutro.
    if let Some(ct) = to.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        if ct.starts_with("image/") || ct.starts_with("text/html") {
            to.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp2t"));
        }
    }
}

/// Reescribe URIs (líneas y atributos `URI="…"`) para que pasen por el proxy.
pub fn rewrite_playlist(text: &str, base: &url::Url, port: u16, id: &str) -> String {
    let abs = |u: &str| -> String {
        let u = u.trim();
        let full = base.join(u).map(|x| x.to_string()).unwrap_or_else(|_| u.to_string());
        proxied(port, id, &full)
    };
    let mut out = String::with_capacity(text.len() * 2);
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() {
            out.push('\n');
            continue;
        }
        if l.starts_with('#') {
            if let Some(start) = l.find("URI=\"") {
                let rest = &l[start + 5..];
                if let Some(end) = rest.find('"') {
                    let uri = &rest[..end];
                    out.push_str(&l[..start + 5]);
                    out.push_str(&abs(uri));
                    out.push_str(&rest[end..]);
                    out.push('\n');
                    continue;
                }
            }
            out.push_str(l);
        } else {
            out.push_str(&abs(l));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites() {
        let base = url::Url::parse("https://cdn.x/hls/abc/master.m3u8").unwrap();
        let pl = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:4,\nseg1.ts\nhttps://other/seg2.ts\n";
        let out = rewrite_playlist(pl, &base, 1234, "id");
        assert!(out.contains("URI=\"http://127.0.0.1:1234/s/id?u=https%3A%2F%2Fcdn%2Ex%2Fhls%2Fabc%2Fkey%2Ebin\""));
        assert!(out.contains("u=https%3A%2F%2Fcdn%2Ex%2Fhls%2Fabc%2Fseg1%2Ets"));
        assert!(out.contains("u=https%3A%2F%2Fother%2Fseg2%2Ets"));
    }

    #[tokio::test]
    async fn serves() {
        let p = Proxy::start(reqwest::Client::new()).await.unwrap();
        let s = Stream { url: "http://127.0.0.1:1/x".into(), kind: StreamKind::Mp4, headers: Default::default(), via: "".into(), title: None };
        let u = p.register(&s).await;
        assert!(u.starts_with(&format!("http://127.0.0.1:{}/s/", p.port())));
        let r = reqwest::get(format!("http://127.0.0.1:{}/s/nope?u=x", p.port())).await.unwrap();
        assert_eq!(r.status(), 404);
    }
}
