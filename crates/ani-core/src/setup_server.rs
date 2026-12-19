//! "Configurar desde el móvil": la app abre durante 10 minutos una página en
//! la red local (protegida con un token aleatorio en la URL) para escribir las
//! claves cómodamente desde el teléfono en vez de con el mando.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::extract::{Path, State};
use axum::response::Html;
use axum::routing::get;
use axum::{Form, Router};
use rand::distr::{Alphanumeric, SampleString};
use tokio::sync::Notify;

/// Un campo del formulario.
#[derive(Clone, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    /// Enlace donde se consigue el valor.
    pub link: Option<&'static str>,
    /// Ya tiene un valor guardado (no se muestra, por seguridad).
    pub is_set: bool,
}

pub type OnSave = Arc<dyn Fn(HashMap<String, String>) + Send + Sync>;

#[derive(Clone)]
struct St {
    token: String,
    fields: Arc<Vec<Field>>,
    on_save: OnSave,
}

pub struct SetupServer {
    pub url: String,
    stop: Arc<Notify>,
}

impl SetupServer {
    pub fn stop(&self) {
        self.stop.notify_waiters();
    }
}

impl Drop for SetupServer {
    fn drop(&mut self) {
        self.stop.notify_waiters();
    }
}

/// IP de esta máquina en la red local (sin enviar nada: sólo se elige la ruta).
pub fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

pub async fn start(fields: Vec<Field>, on_save: OnSave, minutes: u64) -> Result<SetupServer> {
    let ip = lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).await?;
    let port = listener.local_addr()?.port();
    let token = Alphanumeric.sample_string(&mut rand::rng(), 20);
    let st = St { token: token.clone(), fields: Arc::new(fields), on_save };
    let app = Router::new().route("/{token}", get(page).post(save)).with_state(st);
    let stop = Arc::new(Notify::new());
    let s2 = stop.clone();
    tokio::spawn(async move {
        let shutdown = async move {
            tokio::select! {
                _ = s2.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(minutes * 60)) => {}
            }
        };
        let _ = axum::serve(listener, app).with_graceful_shutdown(shutdown).await;
    });
    Ok(SetupServer { url: format!("http://{ip}:{port}/{token}"), stop })
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn layout(body: &str) -> Html<String> {
    Html(format!(
        r#"<!doctype html><html lang="es"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Ani · Configuración</title><style>
body{{font-family:system-ui,sans-serif;background:#141414;color:#eee;margin:0;padding:20px;max-width:640px;margin:auto}}
h1{{color:#e50914;font-size:1.6em}} label{{display:block;font-weight:600;margin-top:18px}}
input{{width:100%;box-sizing:border-box;padding:12px;font-size:16px;border-radius:8px;border:1px solid #444;background:#222;color:#fff;margin-top:6px}}
small{{color:#aaa;display:block;margin-top:4px}} a{{color:#4ea3ff}}
button{{margin-top:24px;width:100%;padding:14px;font-size:18px;border:0;border-radius:8px;background:#e50914;color:#fff;font-weight:700}}
.ok{{background:#1d3b24;padding:14px;border-radius:8px}} .set{{color:#6c6}}
</style></head><body>{body}</body></html>"#
    ))
}

async fn page(State(st): State<St>, Path(token): Path<String>) -> Html<String> {
    if token != st.token {
        return layout("<h1>Enlace caducado</h1><p>Vuelve a abrir «Configurar desde el móvil» en la app.</p>");
    }
    let mut b = String::from("<h1>Ani · Configuración</h1><p>Rellena sólo lo que quieras cambiar; los campos vacíos se dejan como están.</p><form method=post>");
    for f in st.fields.iter() {
        let status = if f.is_set { " <span class=set>✓ configurado</span>" } else { "" };
        let link = f.link.map(|l| format!(" <a href=\"{0}\" target=_blank>{0}</a>", esc(l))).unwrap_or_default();
        b.push_str(&format!(
            "<label for=\"{k}\">{label}{status}</label><input id=\"{k}\" name=\"{k}\" autocomplete=off autocapitalize=off spellcheck=false><small>{help}{link}</small>",
            k = f.key,
            label = esc(f.label),
            help = esc(f.help),
        ));
    }
    b.push_str("<button type=submit>Guardar en la app</button></form>");
    layout(&b)
}

async fn save(State(st): State<St>, Path(token): Path<String>, Form(form): Form<HashMap<String, String>>) -> Html<String> {
    if token != st.token {
        return layout("<h1>Enlace caducado</h1>");
    }
    let values: HashMap<String, String> = form
        .into_iter()
        .filter(|(k, v)| !v.trim().is_empty() && st.fields.iter().any(|f| f.key == k))
        .map(|(k, v)| (k, v.trim().to_string()))
        .collect();
    let n = values.len();
    (st.on_save)(values);
    layout(&format!("<h1>Ani</h1><p class=ok>Guardado ({n} campo(s)). Ya puedes volver a la tele.</p><p><a href=\"/{}\">Cambiar algo más</a></p>", st.token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn page_and_save() {
        let got: Arc<Mutex<HashMap<String, String>>> = Default::default();
        let g = got.clone();
        let fields = vec![Field { key: "tmdb_api_key", label: "TMDB", help: "", link: None, is_set: false }];
        let srv = start(fields, Arc::new(move |v| *g.lock().unwrap() = v), 1).await.unwrap();
        let port = srv.url.rsplit(':').next().unwrap().split('/').next().unwrap().to_string();
        let token = srv.url.rsplit('/').next().unwrap().to_string();
        let local = format!("http://127.0.0.1:{port}/{token}");
        let c = reqwest::Client::new();
        let html = c.get(&local).send().await.unwrap().text().await.unwrap();
        assert!(html.contains("name=\"tmdb_api_key\""));
        let bad = c.get(format!("http://127.0.0.1:{port}/otro")).send().await.unwrap().text().await.unwrap();
        assert!(bad.contains("caducado"));
        c.post(&local).form(&[("tmdb_api_key", " abc "), ("otro", "x")]).send().await.unwrap();
        assert_eq!(got.lock().unwrap().get("tmdb_api_key").map(String::as_str), Some("abc"));
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
