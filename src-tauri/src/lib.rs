//! App Tauri de Ani: expone el núcleo (`ani-core`) a la interfaz web.

use std::path::PathBuf;
use std::sync::Arc;

use ani_core::jkanime::JkAnime;
use ani_core::models::*;
use ani_core::proxy::Proxy;
use ani_core::resolver::{self, ResolverConfig};
use ani_core::scraper_def::{self, ScraperDef};
use ani_core::store::{AnimeProgress, ContinueItem, Settings, Store};
use ani_core::trakt::{self, DeviceCode, PollResult, ScrobbleAction, Trakt, TraktLink};
use ani_core::ytdlp;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{Manager, State};
use tokio::sync::{Mutex, RwLock};

type Res<T> = Result<T, String>;

fn e2s(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct Core {
    http: ani_core::http::Client,
    proxy: Proxy,
    store: Store,
    data_dir: PathBuf,
    jk: RwLock<JkAnime>,
    scraper_source: RwLock<String>,
    ytdlp: RwLock<Option<PathBuf>>,
    device: Mutex<Option<DeviceCode>>,
}

type AppState<'a> = State<'a, Arc<Core>>;

impl Core {
    fn scraper_path(&self) -> PathBuf {
        self.data_dir.join("scraper").join("jkanime.json")
    }

    async fn resolver_cfg(&self) -> ResolverConfig {
        let s = self.store.settings();
        let jk = self.jk.read().await.clone();
        let mut cfg = ResolverConfig::from_def(jk.def());
        cfg.mode = s.resolve_mode;
        cfg.ytdlp = self.ytdlp.read().await.clone();
        cfg.remote_url = Some(s.remote_resolver_url.clone()).filter(|u| !u.trim().is_empty());
        cfg.remote_token = Some(s.remote_resolver_token.clone()).filter(|u| !u.trim().is_empty());
        cfg
    }

    fn trakt_client(&self) -> anyhow::Result<Trakt> {
        let s = self.store.settings();
        Trakt::new(self.http.clone(), &s.trakt.client_id, &s.trakt.client_secret)
    }

    /// Cliente y access token válidos (renueva si hace falta).
    async fn trakt_auth(&self) -> anyhow::Result<(Trakt, String)> {
        let t = self.trakt_client()?;
        let tokens = self.store.read(|d| d.trakt_tokens.clone()).ok_or_else(|| anyhow::anyhow!("Trakt no está vinculado"))?;
        if let Some(fresh) = t.ensure_fresh(&tokens).await? {
            let tok = fresh.access_token.clone();
            self.store.write(|d| d.trakt_tokens = Some(fresh))?;
            return Ok((t, tok));
        }
        Ok((t, tokens.access_token))
    }

    fn link_for(&self, slug: &str) -> Option<TraktLink> {
        self.store.read(|d| d.trakt_links.get(slug).cloned())
    }

    async fn set_scraper(&self, def: ScraperDef, source: &str) {
        let jk = JkAnime::new(self.http.clone(), def);
        *self.jk.write().await = jk;
        *self.scraper_source.write().await = source.to_string();
    }

    /// Carga la definición guardada en la carpeta de datos, si existe.
    async fn load_local_scraper(&self) {
        if let Ok(text) = tokio::fs::read_to_string(self.scraper_path()).await {
            match ScraperDef::parse(&text) {
                Ok(def) if def.version >= ScraperDef::embedded().version => self.set_scraper(def, "local").await,
                Ok(_) => tracing::info!("la definición local es más antigua que la embebida; se ignora"),
                Err(e) => tracing::warn!("scraper local inválido: {e:#}"),
            }
        }
    }

    /// Busca una definición nueva del scraper en el repositorio.
    async fn init_scraper(&self, force_check: bool) -> anyhow::Result<String> {
        let path = self.scraper_path();
        let s = self.store.settings();
        let last = self.store.read(|d| d.last_scraper_check);
        if !force_check && (!s.scraper_auto_update || trakt::now() - last < 6 * 3600) {
            return Ok("sin comprobar".into());
        }
        let url = if s.scraper_update_url.trim().is_empty() { scraper_def::DEFAULT_UPDATE_URL.to_string() } else { s.scraper_update_url.clone() };
        let (def, text) = scraper_def::fetch_update(&self.http, &url).await?;
        self.store.write(|d| d.last_scraper_check = trakt::now())?;
        let current = self.jk.read().await.def().version;
        if def.version > current || (force_check && def.version >= current) {
            tokio::fs::create_dir_all(path.parent().unwrap()).await?;
            tokio::fs::write(&path, text).await?;
            let v = def.version;
            self.set_scraper(def, "actualizado").await;
            return Ok(format!("actualizado a la versión {v}"));
        }
        Ok(format!("ya tienes la última versión ({current})"))
    }

    /// Localiza, instala y actualiza yt-dlp según los ajustes.
    async fn init_ytdlp(&self) {
        if !ytdlp::supported_on_this_platform() {
            return;
        }
        let s = self.store.settings();
        let mut bin = ytdlp::find(s.ytdlp_path.as_deref(), &self.data_dir);
        if bin.is_none() && s.ytdlp_auto_update {
            match ytdlp::download(&self.http, &self.data_dir).await {
                Ok(p) => {
                    let _ = self.store.write(|d| d.last_ytdlp_update = trakt::now());
                    bin = Some(p);
                }
                Err(e) => tracing::warn!("no se pudo instalar yt-dlp: {e:#}"),
            }
        } else if let Some(b) = &bin {
            let last = self.store.read(|d| d.last_ytdlp_update);
            if s.ytdlp_auto_update && trakt::now() - last > 24 * 3600 {
                match ytdlp::update(b).await {
                    Ok(out) => tracing::info!("yt-dlp -U: {out}"),
                    Err(e) => tracing::warn!("yt-dlp -U falló: {e:#}"),
                }
                let _ = self.store.write(|d| d.last_ytdlp_update = trakt::now());
            }
        }
        *self.ytdlp.write().await = bin;
    }
}

// ============================================================ información

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    platform: &'static str,
    ytdlp_supported: bool,
    scraper_version: u32,
    scraper_source: String,
    base_url: String,
}

#[tauri::command]
async fn app_info(st: AppState<'_>) -> Res<AppInfo> {
    let jk = st.jk.read().await;
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        platform: if cfg!(target_os = "android") { "android" } else if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" },
        ytdlp_supported: ytdlp::supported_on_this_platform(),
        scraper_version: jk.def().version,
        scraper_source: st.scraper_source.read().await.clone(),
        base_url: jk.base().to_string(),
    })
}

#[tauri::command]
async fn filters(st: AppState<'_>) -> Res<Value> {
    Ok(serde_json::to_value(&st.jk.read().await.def().filters).map_err(e2s)?)
}

// ============================================================ catálogo

#[derive(Serialize, Default)]
struct Home {
    continue_watching: Vec<ContinueItem>,
    my_list: Vec<AnimeCard>,
    latest: Vec<AnimeCard>,
    featured: Vec<AnimeCard>,
    airing: Vec<AnimeCard>,
    popular: Vec<AnimeCard>,
    upcoming: Vec<AnimeCard>,
    errors: Vec<String>,
}

#[tauri::command]
async fn home(st: AppState<'_>) -> Res<Home> {
    let jk = st.jk.read().await.clone();
    let airing_f = DirectoryFilters { estado: Some("emision".into()), ..Default::default() };
    let popular_f = DirectoryFilters { filtro: Some("popularidad".into()), ..Default::default() };
    let upcoming_f = DirectoryFilters { estado: Some("estrenos".into()), ..Default::default() };
    let (h, a, p, u) = tokio::join!(jk.home(), jk.directory(&airing_f, 1), jk.directory(&popular_f, 1), jk.directory(&upcoming_f, 1));
    let mut out = Home { continue_watching: st.store.continue_watching(), my_list: st.store.read(|d| d.my_list.clone()), ..Default::default() };
    match h {
        Ok((latest, featured)) => {
            out.latest = latest;
            out.featured = featured;
        }
        Err(e) => out.errors.push(format!("portada: {e:#}")),
    }
    match a {
        Ok(p) => out.airing = p.items,
        Err(e) => out.errors.push(format!("en emisión: {e:#}")),
    }
    match p {
        Ok(p) => out.popular = p.items,
        Err(e) => out.errors.push(format!("populares: {e:#}")),
    }
    match u {
        Ok(p) => out.upcoming = p.items,
        Err(e) => out.errors.push(format!("estrenos: {e:#}")),
    }
    Ok(out)
}

/// Sólo los datos locales de la portada (rápido, sin red).
#[tauri::command]
async fn home_local(st: AppState<'_>) -> Res<Value> {
    Ok(json!({
        "continue_watching": st.store.continue_watching(),
        "my_list": st.store.read(|d| d.my_list.clone()),
    }))
}

#[tauri::command]
async fn directory(st: AppState<'_>, filters: DirectoryFilters, page: Option<u32>) -> Res<Page<AnimeCard>> {
    let jk = st.jk.read().await.clone();
    jk.directory(&filters, page.unwrap_or(1)).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn search(st: AppState<'_>, query: String, page: Option<u32>) -> Res<Page<AnimeCard>> {
    let jk = st.jk.read().await.clone();
    jk.search(&query, page.unwrap_or(1)).await.map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
struct AnimeView {
    details: AnimeDetails,
    progress: Option<AnimeProgress>,
    in_list: bool,
    trakt_link: Option<TraktLink>,
}

#[tauri::command]
async fn anime(st: AppState<'_>, slug: String) -> Res<AnimeView> {
    let jk = st.jk.read().await.clone();
    let details = jk.details(&slug).await.map_err(|e| format!("{e:#}"))?;
    let total = details.episodes.last().map(|e| e.number);
    let finished = details.status.as_deref() == Some("Finalizado");
    let _ = st.store.write(|d| {
        if let Some(p) = d.progress.get_mut(&slug) {
            if finished {
                p.total_episodes = total;
            }
            if p.card.image.is_none() {
                p.card.image = details.image.clone();
            }
        }
    });
    Ok(AnimeView {
        progress: st.store.read(|d| d.progress.get(&slug).cloned()),
        in_list: st.store.read(|d| d.my_list.iter().any(|c| c.slug == slug)),
        trakt_link: st.link_for(&slug),
        details,
    })
}

#[tauri::command]
async fn episode(st: AppState<'_>, slug: String, episode: u32) -> Res<EpisodeServers> {
    let jk = st.jk.read().await.clone();
    let mut eps = jk.episode_servers(&slug, episode).await.map_err(|e| format!("{e:#}"))?;
    let lang = st.store.settings().preferred_lang.to_uppercase();
    // Idioma preferido primero, manteniendo el orden por calidad del scraper.
    eps.servers.sort_by_key(|s| if s.lang.to_uppercase() == lang || s.lang.is_empty() { 0 } else { 1 });
    Ok(eps)
}

#[derive(Serialize)]
struct Playable {
    url: String,
    kind: StreamKind,
    via: String,
    original: String,
}

#[tauri::command]
async fn resolve(st: AppState<'_>, url: String, slug: Option<String>, episode: Option<u32>) -> Res<Playable> {
    let cfg = st.resolver_cfg().await;
    let referer = match (slug, episode) {
        (Some(s), Some(e)) => Some(st.jk.read().await.episode_url(&s, e)),
        _ => None,
    };
    let stream = resolver::resolve(&st.http, &cfg, &url, referer.as_deref()).await.map_err(|e| format!("{e:#}"))?;
    let local = st.proxy.register(&stream).await;
    Ok(Playable { url: local, kind: stream.kind, via: stream.via, original: stream.url })
}

// ============================================================ progreso y lista

#[tauri::command]
async fn save_progress(st: AppState<'_>, card: AnimeCard, episode: u32, position: f64, duration: f64) -> Res<bool> {
    let became = st.store.save_progress(&card, episode, position, duration).map_err(e2s)?;
    let s = st.store.settings();
    if became && !s.trakt.scrobble {
        if let Some(link) = st.link_for(&card.slug) {
            let core = st.inner().clone();
            tokio::spawn(async move {
                if let Ok((t, tok)) = core.trakt_auth().await {
                    if let Err(e) = t.add_history(&tok, &link, &[episode]).await {
                        tracing::warn!("Trakt historial: {e:#}");
                    }
                }
            });
        }
    }
    Ok(became)
}

#[tauri::command]
async fn set_watched(st: AppState<'_>, card: AnimeCard, episodes: Vec<u32>, watched: bool, sync_trakt: Option<bool>) -> Res<Option<AnimeProgress>> {
    st.store.set_watched(&card, &episodes, watched).map_err(e2s)?;
    if sync_trakt.unwrap_or(true) {
        if let Some(link) = st.link_for(&card.slug) {
            if let Ok((t, tok)) = st.trakt_auth().await {
                let r = if watched { t.add_history(&tok, &link, &episodes).await } else { t.remove_history(&tok, &link, &episodes).await };
                r.map_err(|e| format!("Guardado en local, pero Trakt falló: {e:#}"))?;
            }
        }
    }
    Ok(st.store.read(|d| d.progress.get(&card.slug).cloned()))
}

#[tauri::command]
async fn toggle_my_list(st: AppState<'_>, card: AnimeCard) -> Res<bool> {
    st.store.toggle_my_list(&card).map_err(e2s)
}

#[tauri::command]
async fn remove_progress(st: AppState<'_>, slug: String) -> Res<()> {
    st.store.remove_progress(&slug).map_err(e2s)
}

// ============================================================ ajustes

#[tauri::command]
async fn get_settings(st: AppState<'_>) -> Res<Settings> {
    Ok(st.store.settings())
}

#[tauri::command]
async fn save_settings(st: AppState<'_>, settings: Settings) -> Res<()> {
    let path_changed = st.store.settings().ytdlp_path != settings.ytdlp_path;
    st.store.write(|d| d.settings = settings).map_err(e2s)?;
    if path_changed {
        let s = st.store.settings();
        *st.ytdlp.write().await = ytdlp::find(s.ytdlp_path.as_deref(), &st.data_dir);
    }
    Ok(())
}

#[tauri::command]
async fn ytdlp_status(st: AppState<'_>) -> Res<Value> {
    let bin = st.ytdlp.read().await.clone();
    let version = match &bin {
        Some(b) => ytdlp::version(b).await.ok(),
        None => None,
    };
    let last = st.store.read(|d| d.last_ytdlp_update);
    Ok(json!({
        "supported": ytdlp::supported_on_this_platform(),
        "path": bin.map(|b| b.display().to_string()),
        "version": version,
        "last_update": last,
    }))
}

#[tauri::command]
async fn ytdlp_install(st: AppState<'_>) -> Res<String> {
    let p = ytdlp::download(&st.http, &st.data_dir).await.map_err(|e| format!("{e:#}"))?;
    *st.ytdlp.write().await = Some(p.clone());
    st.store.write(|d| d.last_ytdlp_update = trakt::now()).map_err(e2s)?;
    Ok(ytdlp::version(&p).await.unwrap_or_default())
}

#[tauri::command]
async fn ytdlp_update(st: AppState<'_>) -> Res<String> {
    let bin = st.ytdlp.read().await.clone().ok_or("yt-dlp no está instalado")?;
    let out = ytdlp::update(&bin).await.map_err(|e| format!("{e:#}"))?;
    st.store.write(|d| d.last_ytdlp_update = trakt::now()).map_err(e2s)?;
    Ok(out)
}

#[tauri::command]
async fn scraper_update(st: AppState<'_>) -> Res<String> {
    st.init_scraper(true).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn scraper_reset(st: AppState<'_>) -> Res<()> {
    let _ = tokio::fs::remove_file(st.scraper_path()).await;
    st.set_scraper(ScraperDef::embedded(), "embebido").await;
    Ok(())
}

// ============================================================ Trakt

#[tauri::command]
async fn trakt_status(st: AppState<'_>) -> Res<Value> {
    let s = st.store.settings();
    let tokens = st.store.read(|d| d.trakt_tokens.clone());
    Ok(json!({
        "configured": !s.trakt.client_id.is_empty() && !s.trakt.client_secret.is_empty(),
        "connected": tokens.is_some(),
        "username": tokens.and_then(|t| t.username),
    }))
}

#[tauri::command]
async fn trakt_device_start(st: AppState<'_>) -> Res<Value> {
    let t = st.trakt_client().map_err(e2s)?;
    let dc = t.device_code().await.map_err(|e| format!("{e:#}"))?;
    let link = trakt::activation_link(&dc);
    let qr = trakt::qr_svg(&link).map_err(e2s)?;
    let out = json!({
        "user_code": dc.user_code,
        "verification_url": dc.verification_url,
        "link": link,
        "qr_svg": qr,
        "expires_in": dc.expires_in,
        "interval": dc.interval,
    });
    *st.device.lock().await = Some(dc);
    Ok(out)
}

#[tauri::command]
async fn trakt_device_poll(st: AppState<'_>) -> Res<Value> {
    let dc = st.device.lock().await.clone().ok_or("no hay vinculación en curso")?;
    let t = st.trakt_client().map_err(e2s)?;
    let r = t.poll_device(&dc.device_code).await.map_err(|e| format!("{e:#}"))?;
    if let PollResult::Done { tokens } = &r {
        let username = tokens.username.clone();
        st.store.write(|d| d.trakt_tokens = Some(tokens.clone())).map_err(e2s)?;
        *st.device.lock().await = None;
        return Ok(json!({ "status": "done", "username": username }));
    }
    Ok(json!({ "status": match r { PollResult::Pending => "pending", PollResult::SlowDown => "slow_down", PollResult::Expired => "expired", PollResult::Denied => "denied", PollResult::Done { .. } => "done" } }))
}

#[tauri::command]
async fn trakt_logout(st: AppState<'_>) -> Res<()> {
    if let (Ok(t), Some(tokens)) = (st.trakt_client(), st.store.read(|d| d.trakt_tokens.clone())) {
        let _ = t.revoke(&tokens).await;
    }
    st.store.write(|d| d.trakt_tokens = None).map_err(e2s)
}

#[tauri::command]
async fn trakt_search(st: AppState<'_>, query: String) -> Res<Vec<trakt::SearchItem>> {
    st.trakt_client().map_err(e2s)?.search(&query).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn trakt_link(st: AppState<'_>, slug: String, link: Option<TraktLink>) -> Res<()> {
    st.store
        .write(|d| match link {
            Some(l) => {
                d.trakt_links.insert(slug, l);
            }
            None => {
                d.trakt_links.remove(&slug);
            }
        })
        .map_err(e2s)
}

/// Trae de Trakt los episodios vistos y los marca en local.
#[tauri::command]
async fn trakt_sync_anime(st: AppState<'_>, card: AnimeCard) -> Res<Option<AnimeProgress>> {
    let Some(link) = st.link_for(&card.slug) else { return Ok(None) };
    if !st.store.settings().trakt.sync_watched {
        return Ok(None);
    }
    let (t, tok) = st.trakt_auth().await.map_err(|e| format!("{e:#}"))?;
    let watched: Vec<u32> = t.watched_episodes(&tok, &link).await.map_err(|e| format!("{e:#}"))?.into_iter().collect();
    if !watched.is_empty() {
        st.store.set_watched(&card, &watched, true).map_err(e2s)?;
    }
    Ok(st.store.read(|d| d.progress.get(&card.slug).cloned()))
}

#[tauri::command]
async fn trakt_scrobble(st: AppState<'_>, slug: String, episode: u32, action: ScrobbleAction, progress: f64) -> Res<bool> {
    if !st.store.settings().trakt.scrobble {
        return Ok(false);
    }
    let Some(link) = st.link_for(&slug) else { return Ok(false) };
    let (t, tok) = st.trakt_auth().await.map_err(|e| format!("{e:#}"))?;
    t.scrobble(&tok, action, &link, episode, progress).await.map_err(|e| format!("{e:#}"))?;
    Ok(true)
}

#[tauri::command]
async fn trakt_calendar(st: AppState<'_>) -> Res<Vec<trakt::CalendarItem>> {
    let (t, tok) = st.trakt_auth().await.map_err(|e| format!("{e:#}"))?;
    t.calendar(&tok, 14).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn trakt_trending(st: AppState<'_>) -> Res<Vec<trakt::TrendingItem>> {
    st.trakt_client().map_err(e2s)?.trending_anime().await.map_err(|e| format!("{e:#}"))
}

// ============================================================ arranque

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,ani_core=debug".into()))
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("."));
            std::fs::create_dir_all(&data_dir)?;
            let store = Store::open(&data_dir)?;
            let http = ani_core::http::build_client();
            let proxy = tauri::async_runtime::block_on(Proxy::start(ani_core::http::build_stream_client()))?;
            let core = Arc::new(Core {
                jk: RwLock::new(JkAnime::new(http.clone(), ScraperDef::embedded())),
                scraper_source: RwLock::new("embebido".into()),
                ytdlp: RwLock::new(None),
                device: Mutex::new(None),
                http,
                proxy,
                store,
                data_dir,
            });
            // La definición local se carga ya; la comprobación remota y yt-dlp, en segundo plano.
            tauri::async_runtime::block_on(core.load_local_scraper());
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = c.init_scraper(false).await {
                    tracing::warn!("actualización del scraper: {e:#}");
                }
                c.init_ytdlp().await;
            });
            app.manage(core);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            filters,
            home,
            home_local,
            directory,
            search,
            anime,
            episode,
            resolve,
            save_progress,
            set_watched,
            toggle_my_list,
            remove_progress,
            get_settings,
            save_settings,
            ytdlp_status,
            ytdlp_install,
            ytdlp_update,
            scraper_update,
            scraper_reset,
            trakt_status,
            trakt_device_start,
            trakt_device_poll,
            trakt_logout,
            trakt_search,
            trakt_link,
            trakt_sync_anime,
            trakt_scrobble,
            trakt_calendar,
            trakt_trending,
        ])
        .run(tauri::generate_context!())
        .expect("error al iniciar Ani");
}
