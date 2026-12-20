//! Proxy HTTP local (127.0.0.1) para los streams.
//!
//! Los hosts de vídeo suelen exigir `Referer`/`Origin` concretos y no envían
//! cabeceras CORS, así que el reproductor de la WebView no puede pedirles los
//! datos directamente. El proxy añade esas cabeceras, reenvía `Range` y
//! reescribe las listas HLS para que segmentos y claves también pasen por él.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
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
    /// Sesiones cuyo vídeo (MP4) se descarga por adelantado: id → url.
    prefetch: HashMap<String, String>,
}

/// Descarga anticipada en curso (sólo una: la del vídeo que se está viendo).
#[derive(Default)]
struct Current {
    id: String,
    /// Por qué no se pudo usar la descarga anticipada (para el registro).
    error: Option<String>,
    started: Option<Arc<tokio::sync::OnceCell<Option<Arc<crate::prefetch::Download>>>>>,
}

#[derive(Clone)]
struct AppState {
    client: reqwest::Client,
    sessions: Arc<RwLock<Sessions>>,
    port: u16,
    ahead: Arc<std::sync::Mutex<ReadAhead>>,
    current: Arc<std::sync::Mutex<Current>>,
    cache_dir: PathBuf,
    progress: Arc<std::sync::Mutex<Option<(String, ProgressHook)>>>,
}

/// Recibe (posición, duración, terminado) del reproductor nativo.
pub type ProgressHook = Arc<dyn Fn(f64, f64, bool) + Send + Sync>;

#[derive(Deserialize)]
struct ProgressQ {
    t: String,
    pos: f64,
    dur: f64,
    #[serde(default)]
    done: u8,
}

async fn progress(State(st): State<AppState>, Query(q): Query<ProgressQ>) -> &'static str {
    let hook = st.progress.lock().unwrap().as_ref().filter(|(t, _)| *t == q.t).map(|(_, h)| h.clone());
    match hook {
        Some(h) if q.pos.is_finite() && q.dur.is_finite() => {
            h(q.pos, q.dur, q.done == 1);
            "ok"
        }
        _ => "no",
    }
}

type Cell = Arc<tokio::sync::OnceCell<Arc<Buffered>>>;

/// Trozos ya descargados (o descargándose) por adelantado: (url, inicio) → respuesta.
#[derive(Default)]
struct ReadAhead {
    map: HashMap<(String, u64), Cell>,
    order: VecDeque<(String, u64)>,
}

/// Cuántos trozos se piden por adelantado y cuántos se guardan como máximo.
const AHEAD: u64 = 3;
const AHEAD_KEEP: usize = 10;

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
        Self::start_with(client, std::env::temp_dir().join("ani-video")).await
    }

    /// Como `start`, con la carpeta donde se guarda la descarga anticipada
    /// (en Android la carpeta temporal del sistema no es escribible).
    pub async fn start_with(client: reqwest::Client, cache_dir: PathBuf) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let state = AppState { client, sessions: Default::default(), port, ahead: Default::default(), current: Default::default(), cache_dir, progress: Default::default() };
        let app = Router::new()
            .route("/s/{id}", get(handle).options(preflight))
            .route("/progress", get(progress))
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

    /// Activa el aviso de progreso (`GET /progress?t=clave&pos=&dur=&done=`) y
    /// devuelve la clave; `None` lo desactiva.
    pub fn set_progress_hook(&self, hook: Option<ProgressHook>) -> String {
        let token = format!("{:x}", rand_token());
        *self.state.progress.lock().unwrap() = hook.map(|h| (token.clone(), h));
        token
    }

    /// Quita el aviso de progreso sólo si sigue siendo el de esa clave.
    pub fn clear_progress_hook(&self, token: &str) {
        let mut g = self.state.progress.lock().unwrap();
        if g.as_ref().is_some_and(|(t, _)| t == token) {
            *g = None;
        }
    }

    /// Registra un stream y devuelve la URL (servidor local) que debe usar el reproductor.
    pub async fn register(&self, stream: &Stream) -> String {
        if stream.kind == StreamKind::Embed {
            return stream.url.clone();
        }
        let path = self.register_path(stream).await;
        format!("http://127.0.0.1:{}{path}", self.state.port)
    }

    /// Registra un stream y devuelve sólo la ruta relativa `/s/{id}?u=…`.
    pub async fn register_path(&self, stream: &Stream) -> String {
        let id = Alphanumeric.sample_string(&mut rand::rng(), 16);
        {
            let mut s = self.state.sessions.write().await;
            s.map.insert(id.clone(), stream.headers.clone());
            if stream.kind == StreamKind::Mp4 {
                s.prefetch.insert(id.clone(), stream.url.clone());
            }
            s.order.push_back(id.clone());
            while s.order.len() > MAX_SESSIONS {
                if let Some(old) = s.order.pop_front() {
                    s.map.remove(&old);
                    s.prefetch.remove(&old);
                }
            }
        }
        path_for(&id, &stream.url)
    }

    /// Estado de la descarga anticipada actual: (porcentaje, MB totales, falló).
    pub fn prefetch_error(&self) -> Option<String> {
        self.state.current.lock().unwrap().error.clone()
    }

    pub fn prefetch_status(&self) -> Option<(f64, u64, bool)> {
        let cur = self.state.current.lock().unwrap();
        let d = cur.started.as_ref()?.get()?.as_ref()?;
        Some((d.percent(), d.total / 1_048_576, d.failed.load(std::sync::atomic::Ordering::SeqCst)))
    }

    async fn session(&self, id: &str) -> Option<HashMap<String, String>> {
        self.state.sessions.read().await.map.get(id).cloned()
    }

    /// Versión con cuerpo completo en memoria para el protocolo interno de la
    /// app (que no admite respuestas en streaming): los rangos se recortan a
    /// trozos de `CHUNK` bytes, como hace el protocolo `asset` de Tauri.
    /// Como `fetch_raw`, pero con lectura anticipada: al servir un trozo se
    /// empiezan a descargar los siguientes, así el vídeo no se corta esperando
    /// a la red en cada petición del reproductor.
    pub async fn fetch_buffered(&self, id: &str, url: &str, range: Option<&str>) -> Buffered {
        let wanted = range.and_then(parse_range);
        let Some((start, end)) = wanted else { return self.fetch_raw(id, url, range).await };
        if end.map(|e| e + 1 - start < CHUNK).unwrap_or(false) {
            // Rango pequeño y concreto (cabeceras del mp4, byte-ranges HLS): directo.
            return self.fetch_raw(id, url, range).await;
        }
        let b = self.chunk(id, url, start).await;
        if b.status == 206 {
            let total = b.headers.iter().find(|(k, _)| k == "content-range").and_then(|(_, v)| v.rsplit('/').next()).and_then(|t| t.parse::<u64>().ok());
            let n = b.body.len() as u64;
            if n > 0 {
                for i in 1..=AHEAD {
                    let next = start + n * i;
                    if total.map(|t| next >= t).unwrap_or(false) {
                        break;
                    }
                    let (me, id, url) = (self.clone(), id.to_string(), url.to_string());
                    tokio::spawn(async move {
                        me.chunk(&id, &url, next).await;
                    });
                }
            }
        }
        (*b).clone()
    }

    async fn chunk(&self, id: &str, url: &str, start: u64) -> Arc<Buffered> {
        let key = (url.to_string(), start);
        let cell: Cell = {
            let mut ra = self.state.ahead.lock().unwrap();
            if let Some(c) = ra.map.get(&key) {
                c.clone()
            } else {
                let c: Cell = Default::default();
                ra.map.insert(key.clone(), c.clone());
                ra.order.push_back(key.clone());
                while ra.order.len() > AHEAD_KEEP {
                    if let Some(old) = ra.order.pop_front() {
                        ra.map.remove(&old);
                    }
                }
                c
            }
        };
        let b = cell.get_or_init(|| async { Arc::new(self.fetch_raw(id, url, Some(&format!("bytes={start}-"))).await) }).await.clone();
        if b.status >= 400 {
            // Los errores no se guardan: se reintentará en la siguiente petición.
            self.state.ahead.lock().unwrap().map.remove(&key);
        }
        b
    }

    /// Una petición al origen, con el cuerpo completo en memoria.
    pub async fn fetch_raw(&self, id: &str, url: &str, range: Option<&str>) -> Buffered {
        let Some(headers) = self.session(id).await else {
            return Buffered::error(404, "sesión de stream desconocida");
        };
        let mut req = self.state.client.get(url);
        for (k, v) in &headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let wanted = range.and_then(parse_range);
        if let Some((start, end)) = wanted {
            let end = end.map(|e| e.min(start + CHUNK - 1)).unwrap_or(start + CHUNK - 1);
            req = req.header(header::RANGE.as_str(), format!("bytes={start}-{end}"));
        }
        let upstream = match req.send().await {
            Ok(r) => r,
            Err(e) => return Buffered::error(502, format!("error al pedir el stream: {e}")),
        };
        let status = upstream.status();
        let final_url = upstream.url().clone();
        let up = upstream.headers().clone();
        let ct = up.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        let total_len = upstream.content_length();
        let mut out_headers: Vec<(String, String)> = Vec::new();
        for name in ["content-type", "content-range", "accept-ranges"] {
            if let Some(v) = up.get(name).and_then(|v| v.to_str().ok()) {
                out_headers.push((name.into(), v.into()));
            }
        }

        // Cuerpo, con límite para no cargar un vídeo entero en memoria.
        let limit = if status.as_u16() == 206 { CHUNK as usize * 2 } else { MAX_BUFFER };
        let skip = match (wanted, status.as_u16()) {
            (Some((start, _)), 200) => start as usize,
            _ => 0,
        };
        let mut body: Vec<u8> = Vec::new();
        let mut skipped = 0usize;
        let mut truncated = false;
        let mut stream = upstream.bytes_stream();
        use futures_util::StreamExt;
        while let Some(chunk) = stream.next().await {
            let Ok(mut chunk) = chunk else { break };
            if skipped < skip {
                let n = (skip - skipped).min(chunk.len());
                skipped += n;
                chunk = chunk.slice(n..);
            }
            body.extend_from_slice(&chunk);
            if body.len() >= limit || (wanted.is_some() && status.as_u16() == 200 && body.len() >= CHUNK as usize) {
                truncated = true;
                break;
            }
        }

        if wanted.is_some() && status.as_u16() == 200 && body.len() > CHUNK as usize {
            body.truncate(CHUNK as usize);
        }
        let looks_playlist = body.iter().skip_while(|b| b.is_ascii_whitespace() || **b == 0xEF || **b == 0xBB || **b == 0xBF).take(7).eq(b"#EXTM3U".iter());
        if status.is_success() && looks_playlist {
            let text = String::from_utf8_lossy(&body);
            let rewritten = rewrite_playlist(&text, &final_url, id);
            return Buffered {
                status: 200,
                headers: vec![("content-type".into(), "application/vnd.apple.mpegurl".into()), ("cache-control".into(), "no-cache".into())],
                body: rewritten.into_bytes(),
            };
        }

        let mut status_out = status.as_u16();
        if status.as_u16() == 200 && (truncated || wanted.is_some()) {
            // El servidor ignoró el rango o el archivo es demasiado grande:
            // se responde con un trozo parcial y su Content-Range.
            let total = total_len.map(|t| t + skip as u64);
            let start = skip as u64;
            let end = start + body.len().saturating_sub(1) as u64;
            out_headers.retain(|(k, _)| k != "content-range");
            out_headers.push(("content-range".into(), format!("bytes {start}-{end}/{}", total.map(|t| t.to_string()).unwrap_or_else(|| "*".into()))));
            status_out = 206;
        }
        if !out_headers.iter().any(|(k, _)| k == "accept-ranges") {
            out_headers.push(("accept-ranges".into(), "bytes".into()));
        }
        // Segmentos disfrazados de imagen (.jpg/.png) o html: tipo neutro.
        for (k, v) in out_headers.iter_mut() {
            if k == "content-type" && (v.starts_with("image/") || v.starts_with("text/html")) {
                *v = "video/mp2t".into();
            }
        }
        if !ct.is_empty() && !out_headers.iter().any(|(k, _)| k == "content-type") {
            out_headers.push(("content-type".into(), ct));
        }
        Buffered { status: status_out, headers: out_headers, body }
    }
}

const CHUNK: u64 = 4 * 1024 * 1024;
const MAX_BUFFER: usize = 24 * 1024 * 1024;

/// Respuesta completa para el protocolo interno de la app.
#[derive(Clone)]
pub struct Buffered {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Buffered {
    pub fn error(status: u16, msg: impl Into<String>) -> Self {
        Self { status, headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())], body: msg.into().into_bytes() }
    }
}

/// `bytes=START-[END]` → (start, end).
fn parse_range(r: &str) -> Option<(u64, Option<u64>)> {
    let r = r.trim().strip_prefix("bytes=")?;
    let first = r.split(',').next()?;
    let (a, b) = first.split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    let end = b.trim().parse::<u64>().ok();
    Some((start, end))
}

/// Ruta relativa (`/s/{id}?u=…`) que sirven tanto el servidor local como el
/// protocolo interno de la app; las listas HLS usan rutas relativas para que
/// los segmentos se pidan al mismo origen que sirvió la lista.
pub fn path_for(id: &str, url: &str) -> String {
    let enc = percent_encoding::utf8_percent_encode(url, percent_encoding::NON_ALPHANUMERIC);
    format!("/s/{id}?u={enc}")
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

/// Descarga anticipada de la sesión (la arranca la primera vez). `None` si no aplica o falló.
async fn download_for(st: &AppState, id: &str, url: &str, headers: &HashMap<String, String>) -> Option<Arc<crate::prefetch::Download>> {
    if st.sessions.read().await.prefetch.get(id).map(|u| u == url) != Some(true) {
        return None;
    }
    let cell = {
        let mut cur = st.current.lock().unwrap();
        if cur.id != id || cur.started.is_none() {
            // Otro vídeo: se cancela la descarga anterior.
            if let Some(old) = cur.started.take().and_then(|c| c.get().cloned().flatten()) {
                old.cancel();
            }
            cur.id = id.to_string();
            cur.error = None;
            cur.started = Some(Default::default());
        }
        cur.started.clone().unwrap()
    };
    let (client, dir, url2, h2, cur) = (st.client.clone(), st.cache_dir.clone(), url.to_string(), headers.clone(), st.current.clone());
    cell.get_or_init(|| async move {
        match crate::prefetch::Download::start(client, &url2, h2, &dir).await {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::info!("sin descarga anticipada: {e:#}");
                cur.lock().unwrap().error = Some(format!("{e:#}"));
                None
            }
        }
    })
    .await
    .clone()
    // Aunque la descarga se haya rendido, lo ya bajado se sirve del disco y lo
    // demás se pide al leerlo.
    .filter(|d| !d.is_stopped())
}

fn serve_download(d: &Arc<crate::prefetch::Download>, range: Option<&HeaderValue>) -> Response<Body> {
    let wanted = range.and_then(|r| r.to_str().ok()).and_then(parse_range);
    let (start, end) = match wanted {
        Some((s, e)) => (s, e.unwrap_or(d.total - 1).min(d.total - 1)),
        None => (0, d.total - 1),
    };
    if start >= d.total {
        let mut r = error(StatusCode::RANGE_NOT_SATISFIABLE, "");
        r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{}", d.total)).unwrap());
        return r;
    }
    let mut r = Response::new(Body::from_stream(d.body(start, end)));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&d.content_type).unwrap_or(HeaderValue::from_static("video/mp4")));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(end - start + 1));
    if wanted.is_some() {
        h.insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {start}-{end}/{}", d.total)).unwrap());
        *r.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    cors(r.headers_mut());
    r
}

async fn handle(State(st): State<AppState>, Path(id): Path<String>, Query(q): Query<Q>, req_headers: HeaderMap) -> Response<Body> {
    let headers = match st.sessions.read().await.map.get(&id).cloned() {
        Some(h) => h,
        None => return error(StatusCode::NOT_FOUND, "sesión de stream desconocida"),
    };
    if let Some(d) = download_for(&st, &id, &q.u, &headers).await {
        return serve_download(&d, req_headers.get(header::RANGE));
    }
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
            let body = rewrite_playlist(&text, &final_url, &id);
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
pub fn rewrite_playlist(text: &str, base: &url::Url, id: &str) -> String {
    let abs = |u: &str| -> String {
        let u = u.trim();
        let full = base.join(u).map(|x| x.to_string()).unwrap_or_else(|_| u.to_string());
        path_for(id, &full)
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
        let out = rewrite_playlist(pl, &base, "id");
        assert!(out.contains("URI=\"/s/id?u=https%3A%2F%2Fcdn%2Ex%2Fhls%2Fabc%2Fkey%2Ebin\""));
        assert_eq!(parse_range("bytes=100-"), Some((100, None)));
        assert_eq!(parse_range("bytes=0-499"), Some((0, Some(499))));
        assert!(out.contains("u=https%3A%2F%2Fcdn%2Ex%2Fhls%2Fabc%2Fseg1%2Ets"));
        assert!(out.contains("u=https%3A%2F%2Fother%2Fseg2%2Ets"));
    }

    /// Servidor de origen que ignora `Range` y siempre devuelve 200 con todo.
    async fn origin(body: Vec<u8>) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let app = Router::new().route("/v.mp4", get(move || { let b = body.clone(); async move { ([(header::CONTENT_TYPE, "video/mp4")], b) } }))
            .route("/p.m3u8", get(|| async { "#EXTM3U\n#EXTINF:4,\nseg1.ts\n" }));
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        port
    }

    #[tokio::test]
    async fn buffered_ranges() {
        let data: Vec<u8> = (0..(CHUNK as usize + 1000)).map(|i| (i % 251) as u8).collect();
        let port = origin(data.clone()).await;
        let p = Proxy::start(reqwest::Client::new()).await.unwrap();
        let url = format!("http://127.0.0.1:{port}/v.mp4");
        let s = Stream { url: url.clone(), kind: StreamKind::Mp4, headers: Default::default(), via: "".into(), title: None };
        let path = p.register_path(&s).await;
        let id = path.trim_start_matches("/s/").split('?').next().unwrap().to_string();
        // Rango desde el principio: trozo de CHUNK con Content-Range.
        let r = p.fetch_buffered(&id, &url, Some("bytes=0-")).await;
        assert_eq!(r.status, 206);
        assert_eq!(r.body.len(), CHUNK as usize);
        let cr = r.headers.iter().find(|(k, _)| k == "content-range").unwrap().1.clone();
        assert_eq!(cr, format!("bytes 0-{}/{}", CHUNK - 1, data.len()));
        // Rango intermedio aunque el origen lo ignore.
        let r = p.fetch_buffered(&id, &url, Some(&format!("bytes={}-", CHUNK))).await;
        assert_eq!(r.status, 206);
        assert_eq!(r.body, data[CHUNK as usize..].to_vec());
        // Listas HLS: rutas relativas.
        let pl = format!("http://127.0.0.1:{port}/p.m3u8");
        let r = p.fetch_buffered(&id, &pl, None).await;
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.contains("/s/") && text.contains("seg1%2Ets"), "{text}");
        assert_eq!(p.fetch_buffered("nope", &url, None).await.status, 404);
    }

    /// Origen que respeta `Range` (como Real-Debrid).
    async fn ranged_origin(data: Arc<Vec<u8>>) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let app = Router::new().route(
            "/f.mp4",
            get(move |h: HeaderMap| {
                let data = data.clone();
                async move {
                    let total = data.len() as u64;
                    let (s, e) = h.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(parse_range).map(|(s, e)| (s, e.unwrap_or(total - 1).min(total - 1))).unwrap_or((0, total - 1));
                    let mut r = Response::new(Body::from(data[s as usize..=e as usize].to_vec()));
                    *r.status_mut() = StatusCode::PARTIAL_CONTENT;
                    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
                    r.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {s}-{e}/{total}")).unwrap());
                    r
                }
            }),
        );
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        port
    }

    #[tokio::test]
    async fn prefetch_serves_ranges() {
        let data: Arc<Vec<u8>> = Arc::new((0..(crate::prefetch::PIECE as usize * 5 + 12345)).map(|i| (i * 7 % 253) as u8).collect());
        let port = ranged_origin(data.clone()).await;
        let p = Proxy::start(reqwest::Client::new()).await.unwrap();
        let s = Stream { url: format!("http://127.0.0.1:{port}/f.mp4"), kind: StreamKind::Mp4, headers: Default::default(), via: "".into(), title: None };
        let local = p.register(&s).await;
        let c = reqwest::Client::new();
        let r = c.get(&local).header("Range", "bytes=0-").send().await.unwrap();
        assert_eq!(r.status(), 206);
        let body = r.bytes().await.unwrap();
        assert_eq!(body.len(), data.len());
        assert!(body[..] == data[..]);
        let off = crate::prefetch::PIECE as usize * 3 + 100;
        let r = c.get(&local).header("Range", format!("bytes={off}-{}", off + 5000)).send().await.unwrap();
        assert_eq!(r.headers().get("content-range").unwrap().to_str().unwrap(), format!("bytes {off}-{}/{}", off + 5000, data.len()));
        assert!(r.bytes().await.unwrap()[..] == data[off..=off + 5000]);
        let (pct, _, failed) = p.prefetch_status().unwrap();
        assert!(!failed && pct > 0.0);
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

    #[tokio::test]
    async fn progress_hook() {
        let p = Proxy::start(reqwest::Client::new()).await.unwrap();
        let got = Arc::new(std::sync::Mutex::new(Vec::new()));
        let g = got.clone();
        let token = p.set_progress_hook(Some(Arc::new(move |pos, dur, done| g.lock().unwrap().push((pos, dur, done)))));
        let base = format!("http://127.0.0.1:{}/progress", p.port());
        let bad = reqwest::get(format!("{base}?t=otra&pos=1&dur=2")).await.unwrap().text().await.unwrap();
        assert_eq!(bad, "no");
        let ok = reqwest::get(format!("{base}?t={token}&pos=12.5&dur=1400&done=1")).await.unwrap().text().await.unwrap();
        assert_eq!(ok, "ok");
        p.clear_progress_hook("otra");
        p.clear_progress_hook(&token);
        assert_eq!(reqwest::get(format!("{base}?t={token}&pos=1&dur=2")).await.unwrap().text().await.unwrap(), "no");
        assert_eq!(*got.lock().unwrap(), vec![(12.5, 1400.0, true)]);
    }
}

fn rand_token() -> u128 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let a = h.finish() as u128;
    let mut h2 = std::collections::hash_map::RandomState::new().build_hasher();
    h2.write_u64(a as u64);
    (a << 64) | h2.finish() as u128
}
