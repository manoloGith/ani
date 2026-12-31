//! App Tauri de Ani: expone el núcleo (`ani-core`) a la interfaz web.

use std::path::PathBuf;
use std::sync::Arc;

use std::collections::HashMap;

use ani_core::jkanime::JkAnime;
use ani_core::meta::{self, EpMeta, SeasonInfo, Tmdb};
use ani_core::models::*;
use ani_core::proxy::Proxy;
use ani_core::realdebrid::{self, RdDevice, RealDebrid};
use ani_core::resolver::{self, ResolverConfig};
use ani_core::scraper_def::{self, ScraperDef};
use ani_core::setup_server::{self, SetupServer};
use ani_core::store::{AnimeProgress, ContinueItem, Settings, Store};
use ani_core::trakt::{self, DeviceCode, MediaKind, PollResult, ScrobbleAction, Trakt, TraktLink};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{Manager, State};
use tokio::sync::{Mutex, RwLock};

type Res<T> = Result<T, String>;

fn e2s(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sniff_image(b: &[u8]) -> &'static str {
    match b {
        [0xFF, 0xD8, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ if b.starts_with(b"<svg") || b.starts_with(b"<?xml") => "image/svg+xml",
        _ => "image/jpeg",
    }
}

pub struct Core {
    http: ani_core::http::Client,
    proxy: Proxy,
    store: Store,
    data_dir: PathBuf,
    jk: RwLock<JkAnime>,
    scraper_source: RwLock<String>,
    /// Scrapers de los servidores de vídeo (incluidos + descargados).
    hosts: RwLock<Arc<Vec<ani_core::hosts::HostDef>>>,
    device: Mutex<Option<DeviceCode>>,
    seasons_cache: Mutex<HashMap<String, Vec<SeasonInfo>>>,
    rd_device: Mutex<Option<RdDevice>>,
    rd_domains: Mutex<Option<Vec<String>>>,
    eps_cache: Mutex<HashMap<String, Vec<EpMeta>>>,
    skip_cache: Mutex<HashMap<String, Value>>,
    /// Últimos episodios de la portada (para saber qué episodios ya se han publicado).
    latest_cache: Mutex<Vec<AnimeCard>>,
    /// Evita dos sincronizaciones de listas con Trakt a la vez.
    sync_lock: Mutex<()>,
    /// Página de configuración desde el móvil (si está abierta) y nº de guardados.
    setup: Mutex<Option<SetupServer>>,
    setup_saves: Arc<std::sync::atomic::AtomicU32>,
}

/// Client ID / secreto de Trakt del desarrollador, fijados al compilar
/// (variables `ANI_TRAKT_CLIENT_ID` y `ANI_TRAKT_CLIENT_SECRET` del CI).
const BUILTIN_TRAKT_ID: Option<&str> = option_env!("ANI_TRAKT_CLIENT_ID");
const BUILTIN_TRAKT_SECRET: Option<&str> = option_env!("ANI_TRAKT_CLIENT_SECRET");

fn builtin_trakt() -> Option<(String, String)> {
    let id = BUILTIN_TRAKT_ID.map(str::trim).filter(|s| !s.is_empty())?;
    Some((id.to_string(), BUILTIN_TRAKT_SECRET.unwrap_or("").trim().to_string()))
}

type AppState<'a> = State<'a, Arc<Core>>;

impl Core {
    fn scraper_path(&self) -> PathBuf {
        self.data_dir.join("scraper").join("jkanime.json")
    }

    fn server_log_path(&self) -> PathBuf {
        self.data_dir.join("registro").join("fallos-servidores.log")
    }

    fn hosts_dir(&self) -> PathBuf {
        self.data_dir.join("scraper").join("hosts")
    }

    /// Deja una copia visible y editable de los scrapers en `datos/scraper`
    /// (jkanime.json y hosts/*.json) si aún no existe o es más antigua.
    async fn write_scraper_files(&self) {
        let dir = self.hosts_dir();
        let _ = tokio::fs::create_dir_all(&dir).await;
        // Retirados (Filemoon se salta en el reproductor).
        let _ = tokio::fs::remove_file(dir.join("filemoon.json")).await;
        let older = |text: Option<String>, ver: u32| -> bool {
            text.and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("version").and_then(Value::as_u64)).map(|v| (v as u32) < ver).unwrap_or(true)
        };
        let jk = self.scraper_path();
        if older(tokio::fs::read_to_string(&jk).await.ok(), ScraperDef::embedded().version) {
            let _ = tokio::fs::write(&jk, scraper_def::EMBEDDED_JSON).await;
        }
        for (file, text) in ani_core::hosts::EMBEDDED {
            let p = dir.join(format!("{file}.json"));
            let ver = ani_core::hosts::HostDef::parse(text).map(|d| d.version).unwrap_or(0);
            if older(tokio::fs::read_to_string(&p).await.ok(), ver) {
                let _ = tokio::fs::write(&p, text).await;
            }
        }
        let idx = dir.join("index.json");
        if tokio::fs::metadata(&idx).await.is_err() {
            let _ = tokio::fs::write(&idx, ani_core::hosts::EMBEDDED_INDEX).await;
        }
    }

    /// Carga los scrapers de servidores de `datos/scraper/hosts` (los editados
    /// a mano o descargados; ganan si su versión es igual o mayor).
    async fn load_local_hosts(&self) {
        let mut extra = Vec::new();
        if let Ok(mut rd) = tokio::fs::read_dir(self.hosts_dir()).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                if e.path().file_name().is_some_and(|n| n == "index.json") {
                    continue;
                }
                if let Ok(t) = tokio::fs::read_to_string(e.path()).await {
                    match ani_core::hosts::HostDef::parse(&t) {
                        Ok(d) => extra.push(d),
                        Err(err) => tracing::warn!("scraper {:?}: {err:#}", e.path()),
                    }
                }
            }
        }
        *self.hosts.write().await = Arc::new(ani_core::hosts::merge(ani_core::hosts::embedded(), extra));
    }

    /// Descarga del repositorio los scrapers de servidores que tengan versión nueva.
    async fn update_hosts(&self) -> anyhow::Result<u32> {
        let text = self.http.get(ani_core::hosts::DEFAULT_INDEX_URL).send().await?.error_for_status()?.text().await?;
        let index = ani_core::hosts::parse_index(&text)?;
        let current = self.hosts.read().await.clone();
        let base = ani_core::hosts::DEFAULT_INDEX_URL.trim_end_matches("index.json");
        let mut n = 0;
        for (file, ver) in index {
            let have = current.iter().find(|d| d.name.to_lowercase().replace(['.', ' '], "") == file).map(|d| d.version).unwrap_or(0);
            if ver <= have || !file.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                continue;
            }
            let t = self.http.get(format!("{base}{file}.json")).send().await?.error_for_status()?.text().await?;
            if ani_core::hosts::HostDef::parse(&t).is_ok() {
                tokio::fs::create_dir_all(self.hosts_dir()).await?;
                tokio::fs::write(self.hosts_dir().join(format!("{file}.json")), t).await?;
                n += 1;
            }
        }
        if n > 0 {
            self.load_local_hosts().await;
        }
        Ok(n)
    }

    async fn resolver_cfg(&self) -> ResolverConfig {
        let s = self.store.settings();
        let jk = self.jk.read().await.clone();
        let mut cfg = ResolverConfig::from_def(jk.def());
        cfg.mode = s.resolve_mode;
        cfg.hosts = self.hosts.read().await.clone();
        if s.realdebrid_enabled {
            if let Some(rd) = self.rd_client().await {
                let cached = self.rd_domains.lock().await.clone();
                let domains = match cached {
                    Some(d) => d,
                    None => {
                        let d = rd.domains().await.unwrap_or_default();
                        if !d.is_empty() {
                            *self.rd_domains.lock().await = Some(d.clone());
                        }
                        d
                    }
                };
                let mut rd = rd;
                rd.prefer_hls = s.realdebrid_prefer_hls;
                cfg.realdebrid = Some(rd);
                cfg.rd_domains = domains;
            }
        }
        cfg
    }

    /// Cliente de Real-Debrid con token vigente (QR) o el token de API manual.
    async fn rd_client(&self) -> Option<RealDebrid> {
        if let Some(auth) = self.store.read(|d| d.realdebrid_auth.clone()) {
            let auth = match realdebrid::ensure_fresh(&self.http, &auth).await {
                Ok(Some(fresh)) => {
                    let _ = self.store.write(|d| d.realdebrid_auth = Some(fresh.clone()));
                    fresh
                }
                Ok(None) => auth,
                Err(e) => {
                    tracing::warn!("Real-Debrid: no se pudo renovar el token: {e:#}");
                    auth
                }
            };
            return RealDebrid::new(self.http.clone(), &auth.access_token);
        }
        RealDebrid::new(self.http.clone(), &self.store.settings().realdebrid_token)
    }

    /// Credenciales de Trakt: las del usuario (si las puso) o las integradas.
    fn trakt_creds(&self) -> (String, String) {
        let s = self.store.settings();
        if !s.trakt.client_id.trim().is_empty() {
            return (s.trakt.client_id.trim().into(), s.trakt.client_secret.trim().into());
        }
        builtin_trakt().unwrap_or_default()
    }

    fn trakt_client(&self) -> anyhow::Result<Trakt> {
        let (id, secret) = self.trakt_creds();
        Trakt::new(self.http.clone(), &id, &secret)
    }

    /// Reparte "Seguir viendo" (series de Mi lista, episodios sin ver ya
    /// publicados) y "Has empezado" (series empezadas fuera de Mi lista).
    fn split_continue(&self, latest: &[AnimeCard]) -> (Vec<ContinueItem>, Vec<ContinueItem>) {
        let items = self.store.continue_watching();
        let (mine, progress, dismissed): (std::collections::HashSet<String>, HashMap<String, AnimeProgress>, std::collections::HashSet<String>) =
            self.store.read(|d| (d.my_list.iter().map(|c| c.slug.clone()).collect(), d.progress.clone(), d.dismissed_started.clone()));
        let mut newest: HashMap<&str, u32> = HashMap::new();
        for c in latest {
            if let Some(e) = c.episode {
                let v = newest.entry(c.slug.as_str()).or_default();
                *v = (*v).max(e);
            }
        }
        let watched = |slug: &str, ep: u32| progress.get(slug).and_then(|p| p.episodes.get(&ep)).map(|e| e.watched).unwrap_or(false);
        // ¿Está publicado? Si no se sabe, se muestra.
        let released = |slug: &str, ep: u32| {
            let p = progress.get(slug);
            let known = p.and_then(|p| p.total_episodes.or(p.known_episodes)).into_iter().chain(newest.get(slug).copied()).max();
            known.map(|k| ep <= k).unwrap_or(true)
        };
        let mut cont = Vec::new();
        let mut started = Vec::new();
        for it in items {
            if watched(&it.card.slug, it.episode) || (it.position <= 0.0 && !released(&it.card.slug, it.episode)) {
                continue;
            }
            if mine.contains(&it.card.slug) {
                cont.push(it)
            } else if !dismissed.contains(&it.card.slug) {
                started.push(it)
            }
        }
        // Episodios nuevos de series de Mi lista que aún no se han empezado.
        for c in latest {
            let Some(ep) = c.episode else { continue };
            if !mine.contains(&c.slug) || cont.iter().any(|i| i.card.slug == c.slug) || watched(&c.slug, ep) {
                continue;
            }
            let last_seen = progress.get(&c.slug).map(|p| p.last_episode).unwrap_or(0);
            if last_seen > 0 && ep <= last_seen {
                continue;
            }
            let card = AnimeCard { episode: None, ..c.clone() };
            cont.push(ContinueItem { card, episode: if last_seen > 0 { last_seen + 1 } else { ep }, position: 0.0, percent: 0.0 });
        }
        (cont, started)
    }

    /// Guarda las carátulas de las tarjetas para reutilizarlas.
    fn remember_covers(&self, cards: &[AnimeCard]) {
        let new: Vec<(String, String)> = self.store.read(|d| {
            cards
                .iter()
                .filter(|c| c.episode.is_none())
                .filter_map(|c| c.image.as_ref().map(|i| (c.slug.clone(), i.clone())))
                .filter(|(s, i)| d.covers.get(s) != Some(i))
                .collect()
        });
        if !new.is_empty() {
            let _ = self.store.write(|d| d.covers.extend(new));
        }
    }

    /// "Últimos episodios" con la carátula del anime en vez de la captura.
    async fn latest_with_covers(&self, jk: &JkAnime, latest: &mut [AnimeCard]) {
        let known = self.store.read(|d| d.covers.clone());
        let mut missing: Vec<String> = Vec::new();
        for c in latest.iter_mut() {
            match known.get(&c.slug) {
                Some(cover) => c.image = Some(cover.clone()),
                None if !missing.contains(&c.slug) => missing.push(c.slug.clone()),
                None => {}
            }
        }
        if missing.is_empty() {
            return;
        }
        use futures_util::StreamExt;
        let found: Vec<(String, String)> = futures_util::stream::iter(missing.into_iter().take(40))
            .map(|slug| async move {
                let r = tokio::time::timeout(std::time::Duration::from_secs(12), jk.cover(&slug)).await;
                (slug, r.ok().and_then(|r| r.ok()).flatten())
            })
            .buffer_unordered(8)
            .filter_map(|(s, c)| async move { c.map(|c| (s, c)) })
            .collect()
            .await;
        for c in latest.iter_mut() {
            if let Some((_, cover)) = found.iter().find(|(s, _)| *s == c.slug) {
                c.image = Some(cover.clone());
            }
        }
        if !found.is_empty() {
            let _ = self.store.write(|d| d.covers.extend(found));
        }
    }

    /// Imagen remota a través de la app (con Referer de la web y caché en disco).
    async fn image(&self, url: &str) -> (u16, String, Vec<u8>) {
        let dir = self.data_dir.join("cache").join("img");
        let mut hash: u64 = 0xcbf29ce484222325;
        for b in url.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        let file = dir.join(format!("{hash:016x}"));
        if let Ok(bytes) = tokio::fs::read(&file).await {
            return (200, sniff_image(&bytes).into(), bytes);
        }
        let base = format!("{}/", self.jk.read().await.base());
        let mut req = self.http.get(url);
        if !url.contains("tmdb.org") && !url.contains("trakt.tv") {
            req = req.header("Referer", &base);
        }
        match req.send().await {
            Ok(r) if r.status().is_success() => match r.bytes().await {
                Ok(b) => {
                    let bytes = b.to_vec();
                    if bytes.len() > 200 {
                        let _ = tokio::fs::create_dir_all(&dir).await;
                        let _ = tokio::fs::write(&file, &bytes).await;
                    }
                    (200, sniff_image(&bytes).into(), bytes)
                }
                Err(e) => (502, "text/plain".into(), e.to_string().into_bytes()),
            },
            Ok(r) => (r.status().as_u16(), "text/plain".into(), Vec::new()),
            Err(e) => (502, "text/plain".into(), e.to_string().into_bytes()),
        }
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

    /// Vínculo con Trakt del anime; si no existe se busca automáticamente
    /// (p. ej. al reproducir desde "Últimos episodios" sin abrir la ficha).
    /// Segmentos de AniSkip; el error explica por qué no hay (para el registro).
    async fn aniskip(&self, slug: &str, episode: u32) -> Result<Value, String> {
        let key = format!("aniskip:{slug}:{episode}");
        if let Some(v) = self.skip_cache.lock().await.get(&key) {
            return if v.get("error").is_some() { Err(v["error"].as_str().unwrap_or("").to_string()) } else { Ok(v.clone()) };
        }
        let mal = match self.store.read(|d| d.mal_ids.get(slug).copied()) {
            Some(id) => id,
            None => {
                let title = self.store.read(|d| {
                    d.progress.get(slug).map(|p| p.card.title.clone()).or_else(|| d.my_list.iter().find(|c| c.slug == slug).map(|c| c.title.clone()))
                });
                let title = title.filter(|t| !t.is_empty()).unwrap_or_else(|| slug.replace('-', " "));
                let id = ani_core::aniskip::mal_id(&self.http, &meta::base_title(&title), slug).await.map_err(|e| format!("{e:#}"))?;
                let Some(id) = id else { return Err(format!("«{title}» no está en MyAnimeList")) };
                let _ = self.store.write(|d| {
                    d.mal_ids.insert(slug.to_string(), id);
                });
                id
            }
        };
        let segs = ani_core::aniskip::segments(&self.http, mal, episode).await.map_err(|e| format!("{e:#}"))?;
        let v = if segs.intro.is_some() || segs.outro.is_some() || segs.recap.is_some() {
            json!({ "source": "AniSkip", "intro": segs.intro, "recap": segs.recap, "outro": segs.outro, "mal": mal, "episode": episode })
        } else {
            json!({ "error": format!("sin tiempos para el episodio {episode} (MyAnimeList {mal})") })
        };
        self.skip_cache.lock().await.insert(key, v.clone());
        if v.get("error").is_some() { Err(v["error"].as_str().unwrap_or("").to_string()) } else { Ok(v) }
    }

    /// Guarda el progreso; si el episodio pasa a visto y `history`, lo añade al
    /// historial de Trakt en segundo plano.
    fn record_progress(self: &Arc<Self>, card: &AnimeCard, episode: u32, pos: f64, dur: f64, history: bool) -> anyhow::Result<bool> {
        let became = self.store.save_progress(card, episode, pos, dur)?;
        if became && history && self.store.read(|d| d.trakt_tokens.is_some()) {
            let core = self.clone();
            let card = card.clone();
            tauri::async_runtime::spawn(async move {
                let Some(link) = core.link_for_card(&card).await else { return };
                if let Ok((t, tok)) = core.trakt_auth().await {
                    let ep = core.map_ep(&link, episode).await;
                    match t.add_history(&tok, &link, &[ep]).await {
                        Ok(()) => tracing::info!("Trakt: {} episodio {episode} marcado como visto", card.slug),
                        Err(e) => tracing::warn!("Trakt historial: {e:#}"),
                    }
                }
            });
        }
        Ok(became)
    }

    /// Sincroniza en los dos sentidos las listas «Mi lista» y «Has empezado»
    /// con sus listas privadas de Trakt. Devuelve cuántos cambios hubo en la app.
    async fn sync_lists(self: &Arc<Self>) -> anyhow::Result<u32> {
        if self.store.read(|d| d.trakt_tokens.is_none()) {
            return Ok(0);
        }
        let _g = self.sync_lock.lock().await;
        let (t, tok) = self.trakt_auth().await?;
        let mut n = self.sync_list(&t, &tok, true).await?;
        n += self.sync_list(&t, &tok, false).await?;
        Ok(n)
    }

    /// Series de la app de una de las dos listas: id de Trakt → ficha.
    /// El segundo valor dice si alguna no se pudo vincular (Trakt no respondió).
    async fn local_list(&self, mine: bool) -> (HashMap<u64, (AnimeCard, TraktLink)>, bool) {
        let cards: Vec<AnimeCard> = if mine {
            self.store.read(|d| d.my_list.clone())
        } else {
            let latest = self.latest_cache.lock().await.clone();
            let mut v: Vec<AnimeCard> = Vec::new();
            for it in self.split_continue(&latest).1 {
                if !v.iter().any(|c| c.slug == it.card.slug) {
                    v.push(it.card);
                }
            }
            v
        };
        let mut out = HashMap::new();
        let mut unresolved = false;
        for c in cards {
            match self.link_for_card(&c).await.filter(|l| l.trakt_id > 0) {
                Some(l) => {
                    out.entry(l.trakt_id).or_insert((c, l));
                }
                None => unresolved = true,
            }
        }
        (out, unresolved)
    }

    /// Ficha de jkanime para una serie de Trakt: la ya vinculada o la primera
    /// que encuentre el buscador (y queda vinculada).
    async fn card_for_trakt(&self, it: &trakt::SearchItem) -> Option<AnimeCard> {
        let links = self.store.read(|d| d.trakt_links.clone());
        if let Some((slug, _)) = links.iter().find(|(_, l)| l.trakt_id == it.trakt_id) {
            let known = self.store.read(|d| {
                d.my_list.iter().find(|c| &c.slug == slug).cloned().or_else(|| d.progress.get(slug).map(|p| p.card.clone()))
            });
            let cover = self.store.read(|d| d.covers.get(slug).cloned());
            return Some(known.unwrap_or_else(|| AnimeCard { slug: slug.clone(), title: it.title.clone(), image: cover, ..Default::default() }));
        }
        let jk = self.jk.read().await.clone();
        let found = jk.search(&meta::base_title(&it.title), 1).await.ok()?.items.into_iter().next()?;
        let link = TraktLink {
            kind: it.kind,
            trakt_id: it.trakt_id,
            trakt_slug: it.slug.clone(),
            title: it.title.clone(),
            year: it.year,
            season: meta::guess_season(&found.title),
            episode_offset: 0,
            tmdb: it.tmdb,
            imdb: it.imdb.clone(),
            absolute: false,
            auto: true,
        };
        let _ = self.store.write(|d| {
            d.trakt_links.insert(found.slug.clone(), link);
        });
        self.remember_covers(std::slice::from_ref(&found));
        Some(AnimeCard { episode: None, ..found })
    }

    async fn sync_list(self: &Arc<Self>, t: &Trakt, tok: &str, mine: bool) -> anyhow::Result<u32> {
        let (name, desc) = if mine { (Trakt::LIST_NAME, "Series de «Mi lista» en Ani") } else { (Trakt::STARTED_LIST, "Series empezadas en Ani que no están en «Mi lista»") };
        let list = t.list_id(tok, name, desc).await?;
        let remote = t.list_items(tok, list).await?;
        let (local, unresolved) = self.local_list(mine).await;
        let prev: Vec<u64> = self.store.read(|d| d.trakt_synced.get(name).cloned().unwrap_or_default());
        let mut changes = 0u32;
        let (mut up, mut down): (Vec<TraktLink>, Vec<TraktLink>) = (Vec::new(), Vec::new());
        // Sólo en Trakt: o se quitó en la app (se quita allí) o se añadió en Trakt (se trae).
        for it in remote.iter().filter(|i| !local.contains_key(&i.trakt_id)) {
            if prev.contains(&it.trakt_id) {
                // Si alguna serie de la app no se pudo vincular ahora (sin red,
                // Trakt lento), podría ser ésta: no se borra nada en esta vuelta.
                if unresolved {
                    continue;
                }
                down.push(TraktLink { kind: it.kind, trakt_id: it.trakt_id, trakt_slug: None, title: it.title.clone(), year: None, season: 1, episode_offset: 0, tmdb: None, imdb: None, absolute: false, auto: true });
                continue;
            }
            let Some(card) = self.card_for_trakt(it).await else { continue };
            if mine {
                if !self.store.read(|d| d.my_list.iter().any(|c| c.slug == card.slug)) && self.store.toggle_my_list(&card)? {
                    changes += 1;
                }
            } else if !self.store.read(|d| d.my_list.iter().any(|c| c.slug == card.slug)) {
                // Añadida en Trakt a mano: vuelve aunque se hubiera quitado aquí.
                let _ = self.store.write(|d| {
                    d.dismissed_started.remove(&card.slug);
                });
                // Se traen de Trakt los episodios vistos para que aparezca en la fila.
                if let Some(link) = self.link_for(&card.slug) {
                    let seasons = if link.absolute { self.seasons_for(&link).await } else { vec![] };
                    let eps: Vec<u32> = t
                        .watched_episodes(tok, &link)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|(s, n)| if link.kind == MediaKind::Movie { Some(1) } else { meta::unmap_episode(&link, &seasons, s, n) })
                        .collect();
                    if !eps.is_empty() {
                        self.store.set_watched(&card, &eps, true)?;
                        changes += 1;
                    }
                }
            }
        }
        // Sólo en la app: o se quitó en Trakt (se quita aquí) o es nueva (se sube).
        for (id, (card, link)) in &local {
            if remote.iter().any(|i| i.trakt_id == *id) {
                continue;
            }
            if prev.contains(id) {
                if mine {
                    if self.store.read(|d| d.my_list.iter().any(|c| c.slug == card.slug)) {
                        self.store.toggle_my_list(card)?;
                    }
                } else {
                    // Quitada en Trakt: deja de salir en «Has empezado», sin borrar lo visto.
                    self.store.write(|d| {
                        d.dismissed_started.insert(card.slug.clone());
                    })?;
                }
                changes += 1;
            } else {
                up.push(link.clone());
            }
        }
        t.list_set(tok, list, &up.iter().collect::<Vec<_>>(), true).await?;
        t.list_set(tok, list, &down.iter().collect::<Vec<_>>(), false).await?;
        // Lo que queda en las dos partes es la referencia para la próxima vez.
        let mut now: Vec<u64> = self.local_list(mine).await.0.into_keys().collect();
        if unresolved {
            for id in prev.iter().filter(|id| remote.iter().any(|i| i.trakt_id == **id)) {
                if !now.contains(id) {
                    now.push(*id);
                }
            }
        }
        self.store.write(|d| {
            d.trakt_synced.insert(name.to_string(), now);
        })?;
        if changes > 0 {
            tracing::info!("lista «{name}» de Trakt: {changes} cambios en la app");
        }
        Ok(changes)
    }

    /// Vínculo de la ficha; si no lo hay y la cuenta de Trakt está conectada,
    /// lo busca solo (para que todo se guarde en Trakt sin pulsar nada).
    async fn link_for_card(&self, card: &AnimeCard) -> Option<TraktLink> {
        if let Some(l) = self.link_for(&card.slug) {
            // Un vínculo automático sólo con TMDB (Trakt no respondió) se reintenta.
            if !(l.auto && l.trakt_id == 0 && self.store.read(|d| d.trakt_tokens.is_some())) {
                return Some(l);
            }
            if let Some(n) = self.auto_link(&card.slug, &card.title, l.kind == MediaKind::Movie).await.filter(|n| n.trakt_id > 0) {
                return Some(n);
            }
            return Some(l);
        }
        if self.store.read(|d| d.trakt_tokens.is_none()) || card.title.is_empty() {
            return self.link_or_auto(&card.slug).await;
        }
        let is_movie = card.kind.as_deref().map(|k| k.to_lowercase().contains("pel")).unwrap_or(false);
        self.auto_link(&card.slug, &card.title, is_movie).await
    }

    async fn link_or_auto(&self, slug: &str) -> Option<TraktLink> {
        if let Some(l) = self.link_for(slug) {
            return Some(l);
        }
        let card = self.store.read(|d| d.progress.get(slug).map(|p| p.card.clone()));
        let title = card.as_ref().map(|c| c.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| slug.replace('-', " "));
        let is_movie = card.and_then(|c| c.kind).map(|k| k.to_lowercase().contains("pel")).unwrap_or(false);
        self.auto_link(slug, &title, is_movie).await
    }

    fn tmdb(&self) -> Option<Tmdb> {
        Tmdb::new(self.http.clone(), &self.store.settings().tmdb_api_key)
    }

    fn meta_key(link: &TraktLink) -> String {
        if link.trakt_id > 0 { format!("trakt:{}", link.trakt_id) } else { format!("tmdb:{}", link.tmdb.unwrap_or(0)) }
    }

    /// Temporadas de la serie vinculada (TMDB si hay clave, si no Trakt).
    async fn seasons_for(&self, link: &TraktLink) -> Vec<SeasonInfo> {
        if link.kind == MediaKind::Movie {
            return vec![];
        }
        let key = Self::meta_key(link);
        if let Some(v) = self.seasons_cache.lock().await.get(&key) {
            return v.clone();
        }
        let mut out = Vec::new();
        if let (Some(t), Some(id)) = (self.tmdb(), link.tmdb) {
            match t.seasons(id).await {
                Ok(v) => out = v,
                Err(e) => tracing::warn!("TMDB temporadas: {e:#}"),
            }
        }
        if out.is_empty() && link.trakt_id > 0 {
            if let Ok(t) = self.trakt_client() {
                match t.seasons(link.trakt_id).await {
                    Ok(v) => out = v,
                    Err(e) => tracing::warn!("Trakt temporadas: {e:#}"),
                }
            }
        }
        if !out.is_empty() {
            self.seasons_cache.lock().await.insert(key, out.clone());
        }
        out
    }

    async fn season_eps(&self, link: &TraktLink, season: u32) -> Vec<EpMeta> {
        let key = format!("{}:{season}", Self::meta_key(link));
        if let Some(v) = self.eps_cache.lock().await.get(&key) {
            return v.clone();
        }
        let mut out = Vec::new();
        if let (Some(t), Some(id)) = (self.tmdb(), link.tmdb) {
            match t.season(id, season).await {
                Ok(v) => out = v,
                Err(e) => tracing::warn!("TMDB temporada: {e:#}"),
            }
        }
        if out.is_empty() && link.trakt_id > 0 {
            if let Ok(t) = self.trakt_client() {
                match t.season_episodes(link.trakt_id, season, "es").await {
                    Ok(v) => out = v,
                    Err(e) => tracing::warn!("Trakt episodios: {e:#}"),
                }
            }
        }
        if !out.is_empty() {
            self.eps_cache.lock().await.insert(key, out.clone());
        }
        out
    }

    /// Busca en Trakt probando variantes: tal cual, sin «2nd Season» y
    /// similares, y con los títulos en inglés y romaji de AniList.
    async fn trakt_find(&self, query: &str) -> anyhow::Result<Vec<trakt::SearchItem>> {
        let t = self.trakt_client()?;
        let items = t.search(query).await?;
        if !items.is_empty() {
            return Ok(items);
        }
        let base = meta::base_title(query);
        if base != query.trim() {
            let items = t.search(&base).await?;
            if !items.is_empty() {
                return Ok(items);
            }
        }
        match ani_core::aniskip::anilist_titles(&self.http, &base).await {
            Ok(titles) => {
                for alt in titles {
                    let alt = meta::base_title(&alt);
                    if alt.eq_ignore_ascii_case(&base) {
                        continue;
                    }
                    let items = t.search(&alt).await?;
                    if !items.is_empty() {
                        return Ok(items);
                    }
                }
            }
            Err(e) => tracing::info!("AniList: {e:#}"),
        }
        Ok(vec![])
    }

    /// Busca la serie en Trakt (o TMDB) y crea un vínculo automático.
    async fn auto_link(&self, slug: &str, title: &str, is_movie: bool) -> Option<TraktLink> {
        let base = meta::base_title(title);
        let season = meta::guess_season(title);
        let mut link = None;
        if self.trakt_client().is_ok() {
            if let Ok(items) = self.trakt_find(&base).await {
                let want = if is_movie { MediaKind::Movie } else { MediaKind::Show };
                // Mejor el que se llama igual (en romaji o en inglés según AniList)
                // que el primero: así no se cuela un spin-off.
                let mut keys = vec![meta::title_key(&base)];
                if let Ok(alts) = ani_core::aniskip::anilist_titles(&self.http, &base).await {
                    keys.extend(alts.iter().map(|a| meta::title_key(a)));
                }
                let exact = items.iter().find(|i| i.kind == want && keys.contains(&meta::title_key(&i.title)));
                if let Some(it) = exact.or_else(|| items.iter().find(|i| i.kind == want)).or(items.first()) {
                    link = Some(TraktLink {
                        kind: it.kind,
                        trakt_id: it.trakt_id,
                        trakt_slug: it.slug.clone(),
                        title: it.title.clone(),
                        year: it.year,
                        season,
                        episode_offset: 0,
                        tmdb: it.tmdb,
                        imdb: it.imdb.clone(),
                        absolute: false,
                        auto: true,
                    });
                }
            }
        }
        if link.is_none() && !is_movie {
            if let Some(tm) = self.tmdb() {
                if let Ok(r) = tm.search_tv(&base).await {
                    if let Some((id, name, year)) = r.into_iter().next() {
                        link = Some(TraktLink { kind: MediaKind::Show, trakt_id: 0, trakt_slug: None, title: name, year, season, episode_offset: 0, tmdb: Some(id), imdb: None, absolute: false, auto: true });
                    }
                }
            }
        }
        if let Some(l) = &link {
            let _ = self.store.write(|d| {
                d.trakt_links.insert(slug.to_string(), l.clone());
            });
        }
        link
    }

    /// (temporada, episodio) de la serie para el episodio `n` de jkanime.
    async fn map_ep(&self, link: &TraktLink, n: u32) -> (u32, u32) {
        let seasons = if link.absolute { self.seasons_for(link).await } else { vec![] };
        meta::map_episode(link, &seasons, n)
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
        // Los scrapers de los servidores de vídeo se actualizan a la vez.
        let hosts_msg = match self.update_hosts().await {
            Ok(0) => String::new(),
            Ok(n) => format!(" · {n} servidor(es) actualizado(s)"),
            Err(e) => {
                tracing::warn!("scrapers de servidores: {e:#}");
                String::new()
            }
        };
        // La rama «main» no existe: se usa la rama por defecto (HEAD).
        let url = if s.scraper_update_url.trim().is_empty() { scraper_def::DEFAULT_UPDATE_URL.to_string() } else { s.scraper_update_url.replace("/manoloGith/ani/main/", "/manoloGith/ani/HEAD/") };
        let (def, text) = scraper_def::fetch_update(&self.http, &url).await?;
        self.store.write(|d| d.last_scraper_check = trakt::now())?;
        let current = self.jk.read().await.def().version;
        if def.version > current || (force_check && def.version >= current) {
            tokio::fs::create_dir_all(path.parent().unwrap()).await?;
            tokio::fs::write(&path, text).await?;
            let v = def.version;
            self.set_scraper(def, "actualizado").await;
            return Ok(format!("actualizado a la versión {v}{hosts_msg}"));
        }
        Ok(format!("ya tienes la última versión ({current}){hosts_msg}"))
    }

}

// ============================================================ información

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    platform: &'static str,
    scraper_version: u32,
    scraper_source: String,
    base_url: String,
    data_dir: String,
    /// Se está ejecutando desde dentro del zip: lo guardado se perdería.
    from_temp: bool,
}

#[tauri::command]
async fn app_info(st: AppState<'_>) -> Res<AppInfo> {
    let jk = st.jk.read().await;
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        platform: if cfg!(target_os = "android") { "android" } else if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" },
        scraper_version: jk.def().version,
        scraper_source: st.scraper_source.read().await.clone(),
        base_url: jk.base().to_string(),
        data_dir: st.data_dir.display().to_string(),
        from_temp: RUNNING_FROM_TEMP.load(std::sync::atomic::Ordering::SeqCst),
    })
}

// ============================================================ actualizaciones de la app

const UPDATE_ASSET: &str = if cfg!(target_os = "android") { ".apk" } else { ".exe" };

/// ¿Hay una versión nueva en GitHub (incluidas las beta si así está en Ajustes)?
#[tauri::command]
async fn update_check(st: AppState<'_>) -> Res<ani_core::update::UpdateInfo> {
    let betas = st.store.settings().app_update_betas;
    ani_core::update::check(&st.http, env!("CARGO_PKG_VERSION"), betas, UPDATE_ASSET).await.map_err(|e| format!("{e:#}"))
}

/// Descarga e instala la versión nueva. Android: abre el instalador del
/// sistema. Windows: cambia Ani.exe por el nuevo y reinicia la app.
#[tauri::command]
async fn update_install(app: tauri::AppHandle, st: AppState<'_>, url: String) -> Res<String> {
    if !url.starts_with("https://github.com/manoloGith/ani/releases/download/") && !url.starts_with("https://github.com/manologith/ani/releases/download/") {
        return Err("enlace de actualización no válido".into());
    }
    let bytes = ani_core::update::download(&st.http, &url).await.map_err(|e| format!("{e:#}"))?;
    #[cfg(target_os = "android")]
    {
        let dir = app.path().app_cache_dir().map_err(e2s)?.join("updates");
        std::fs::create_dir_all(&dir).map_err(e2s)?;
        let path = dir.join("ani-update.apk");
        std::fs::write(&path, &bytes).map_err(e2s)?;
        let p = path.display().to_string();
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || handle.state::<tauri_plugin_exoplayer::ExoPlayer<tauri::Wry>>().install_apk(&p)).await.map_err(e2s)??;
        return Ok("Se ha abierto el instalador de Android.".into());
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().map_err(e2s)?;
        let old = exe.with_extension("old.exe");
        let _ = std::fs::remove_file(&old);
        // Windows deja renombrar el programa en marcha (no borrarlo).
        std::fs::rename(&exe, &old).map_err(|e| format!("no se pudo apartar la versión actual: {e}"))?;
        if let Err(e) = std::fs::write(&exe, &bytes) {
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("no se pudo guardar la versión nueva: {e}"));
        }
        std::process::Command::new(&exe).spawn().map_err(|e| format!("no se pudo abrir la versión nueva: {e}"))?;
        app.exit(0);
        return Ok("Reiniciando…".into());
    }
    #[allow(unreachable_code)]
    {
        let _ = (app, bytes);
        Err("La actualización automática sólo está disponible en Windows y Android.".into())
    }
}

#[tauri::command]
async fn filters(st: AppState<'_>) -> Res<Value> {
    let mut v = serde_json::to_value(&st.jk.read().await.def().filters).map_err(e2s)?;
    // Sólo anime: fuera OVAs, ONAs, especiales y donghuas.
    if let Some(t) = v.get_mut("tipo").and_then(Value::as_array_mut) {
        t.retain(|o| matches!(o.get(0).and_then(Value::as_str), Some("" | "animes" | "peliculas")));
        if let Some(first) = t.first_mut() {
            *first = json!(["", "Series y películas"]);
        }
    }
    if let Some(c) = v.get_mut("categoria").and_then(Value::as_array_mut) {
        c.retain(|o| !o.get(0).and_then(Value::as_str).unwrap_or("").contains("donghua"));
    }
    // Sólo lo ya estrenado.
    if let Some(c) = v.get_mut("estado").and_then(Value::as_array_mut) {
        c.retain(|o| !o.get(0).and_then(Value::as_str).unwrap_or("").contains("estren"));
    }
    Ok(v)
}

/// ¿Es anime (serie o película)? Fuera OVAs, ONAs, especiales y donghuas.
fn is_anime(c: &AnimeCard) -> bool {
    let k = c.kind.as_deref().unwrap_or("").to_lowercase();
    let bad = ["ova", "ona", "especial", "special", "donghua", "hentai"];
    !bad.iter().any(|b| k.split(|ch: char| !ch.is_alphanumeric()).any(|w| w == *b || (b.len() > 3 && w.starts_with(b))))
        && !c.slug.contains("donghua")
        && c.status.as_deref() != Some("Por estrenar")
}

fn only_anime(items: &mut Vec<AnimeCard>) {
    items.retain(is_anime);
}

// ============================================================ catálogo

#[derive(Serialize, Default)]
struct Home {
    /// Episodios sin ver de las series de Mi lista.
    continue_watching: Vec<ContinueItem>,
    /// Series empezadas que no están en Mi lista.
    started: Vec<ContinueItem>,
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
    let anime = || Some("animes".to_string());
    let airing_f = DirectoryFilters { estado: Some("emision".into()), tipo: anime(), ..Default::default() };
    let popular_f = DirectoryFilters { filtro: Some("popularidad".into()), tipo: anime(), ..Default::default() };
    // Sin «Próximos estrenos»: sólo se muestra lo ya estrenado.
    let (h, a, p) = tokio::join!(jk.home(), jk.directory(&airing_f, 1), jk.directory(&popular_f, 1));
    let mut out = Home { my_list: st.store.read(|d| d.my_list.clone()), ..Default::default() };
    match h {
        Ok((latest, featured)) => {
            st.remember_covers(&featured);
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
    for v in [&mut out.featured, &mut out.airing, &mut out.popular, &mut out.upcoming] {
        only_anime(v);
    }
    st.remember_covers(&out.airing);
    st.remember_covers(&out.popular);
    st.remember_covers(&out.upcoming);
    st.latest_with_covers(&jk, &mut out.latest).await;
    if !out.latest.is_empty() {
        *st.latest_cache.lock().await = out.latest.clone();
    }
    let (cont, started) = st.split_continue(&out.latest);
    out.continue_watching = cont;
    out.started = started;
    Ok(out)
}

/// Sólo los datos locales de la portada (rápido, sin red).
#[tauri::command]
async fn home_local(st: AppState<'_>) -> Res<Value> {
    let latest: Vec<AnimeCard> = st.latest_cache.lock().await.clone();
    let (cont, started) = st.split_continue(&latest);
    Ok(json!({
        "continue_watching": cont,
        "started": started,
        "my_list": st.store.read(|d| d.my_list.clone()),
    }))
}

#[tauri::command]
async fn directory(st: AppState<'_>, filters: DirectoryFilters, page: Option<u32>) -> Res<Page<AnimeCard>> {
    let jk = st.jk.read().await.clone();
    let mut filters = filters;
    if filters.categoria.as_deref().is_some_and(|c| c.contains("donghua")) {
        filters.categoria = None;
    }
    if filters.estado.as_deref().is_some_and(|e| e.contains("estren")) {
        filters.estado = None;
    }
    if !matches!(filters.tipo.as_deref(), Some("animes" | "peliculas")) {
        filters.tipo = None;
    }
    let mut p = jk.directory(&filters, page.unwrap_or(1)).await.map_err(|e| format!("{e:#}"))?;
    only_anime(&mut p.items);
    st.remember_covers(&p.items);
    Ok(p)
}

#[tauri::command]
async fn search(st: AppState<'_>, query: String, page: Option<u32>) -> Res<Page<AnimeCard>> {
    let jk = st.jk.read().await.clone();
    let mut p = jk.search(&query, page.unwrap_or(1)).await.map_err(|e| format!("{e:#}"))?;
    // jkanime usa los títulos en romaji: si buscando en inglés (u otro nombre)
    // no sale nada, se prueba con el título romaji de AniList.
    if p.items.is_empty() && page.unwrap_or(1) == 1 {
        if let Ok(alts) = ani_core::aniskip::anilist_titles(&st.http, &query).await {
            for alt in alts.iter().rev() {
                if alt.eq_ignore_ascii_case(query.trim()) {
                    continue;
                }
                if let Ok(q) = jk.search(&meta::base_title(alt), 1).await {
                    if !q.items.is_empty() {
                        p = q;
                        break;
                    }
                }
            }
        }
    }
    only_anime(&mut p.items);
    st.remember_covers(&p.items);
    Ok(p)
}

#[derive(Serialize)]
struct AnimeView {
    details: AnimeDetails,
    progress: Option<AnimeProgress>,
    in_list: bool,
    in_started: bool,
    trakt_link: Option<TraktLink>,
}

/// Quita una serie de «Has empezado» (sin borrar lo visto) y de su lista de Trakt.
#[tauri::command]
async fn started_remove(st: AppState<'_>, slug: String) -> Res<()> {
    st.store
        .write(|d| {
            d.dismissed_started.insert(slug.clone());
        })
        .map_err(e2s)?;
    let core = st.inner().clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = core.sync_lists().await {
            tracing::warn!("Trakt (listas): {e:#}");
        }
    });
    Ok(())
}

#[tauri::command]
async fn anime(st: AppState<'_>, slug: String) -> Res<AnimeView> {
    let jk = st.jk.read().await.clone();
    let details = jk.details(&slug).await.map_err(|e| format!("{e:#}"))?;
    let total = details.episodes.last().map(|e| e.number);
    let finished = details.status.as_deref() == Some("Finalizado");
    let _ = st.store.write(|d| {
        if let Some(img) = &details.image {
            d.covers.insert(slug.clone(), img.clone());
        }
        if let Some(p) = d.progress.get_mut(&slug) {
            p.known_episodes = total;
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
        in_started: {
            let latest = st.latest_cache.lock().await.clone();
            st.split_continue(&latest).1.iter().any(|i| i.card.slug == slug)
        },
        trakt_link: st.link_for(&slug),
        details,
    })
}

#[tauri::command]
async fn episode(st: AppState<'_>, slug: String, episode: u32) -> Res<EpisodeServers> {
    let jk = st.jk.read().await.clone();
    let mut eps = jk.episode_servers(&slug, episode).await.map_err(|e| format!("{e:#}"))?;
    let lang = st.store.settings().preferred_lang.to_uppercase();
    // Idioma preferido primero; dentro de cada idioma, los servidores que mejor
    // han funcionado (los que dieron «límite» hace poco, al final, sin
    // considerarlos peores) y, a igualdad, los que empiezan antes.
    let stats = st.store.read(|d| d.server_stats.clone());
    let hosts = st.hosts.read().await.clone();
    let now = trakt::now();
    let key = |s: &ani_core::Server| -> (u8, u8, i64, i64) {
        let l = if s.lang.to_uppercase() == lang || s.lang.is_empty() { 0 } else { 1 };
        match stats.get(&server_key(&hosts, &s.name, &s.url)) {
            Some(x) => (l, x.is_limited(now) as u8, -(x.score() * 1000.0) as i64, x.avg_ms as i64),
            None => (l, 0, -500, 0),
        }
    };
    eps.servers.sort_by_key(|s| key(s));
    Ok(eps)
}

/// Clave con la que se guardan las estadísticas de un servidor: el scraper que
/// lo resuelve o, si no tiene, su nombre en jkanime.
fn server_key(hosts: &[ani_core::hosts::HostDef], name: &str, url: &str) -> String {
    let l = url.to_lowercase();
    if l.contains("/um2") || l.contains("nozomi") {
        return "Nozomi".into();
    }
    match ani_core::hosts::find_for(hosts, url, Some(name)) {
        Some(d) if d.name == "jkanime" => name.trim().to_string(),
        Some(d) => d.name.clone(),
        None => name.trim().to_string(),
    }
}

/// Resultado de probar un servidor (para ordenarlos y para el registro de fallos).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn server_report(st: AppState<'_>, name: String, url: String, ok: bool, error: Option<String>, stage: Option<String>, slug: Option<String>, episode: Option<u32>, ms: Option<f64>) -> Res<String> {
    let hosts = st.hosts.read().await.clone();
    let key = server_key(&hosts, &name, &url);
    let err = error.unwrap_or_default();
    let outcome = if ok {
        ani_core::store::Outcome::Ok
    } else if ani_core::store::is_limit_error(&err) {
        ani_core::store::Outcome::Limited
    } else {
        ani_core::store::Outcome::Fail
    };
    let now = trakt::now();
    st.store.write(|d| d.server_stats.entry(key.clone()).or_default().record(outcome, ms, &err, now)).map_err(e2s)?;
    if !ok {
        // Registro de fallos para mejorar los scrapers.
        let kind = if outcome == ani_core::store::Outcome::Limited { "LÍMITE" } else { "FALLO" };
        let version = hosts.iter().find(|d| d.name == key).map(|d| format!(" v{}", d.version)).unwrap_or_default();
        let line = format!(
            "{} [{kind}] {key}{version} · servidor «{name}» · {} · {} ep. {}\n    url: {url}\n    error: {}\n",
            ani_core::store::local_time(),
            stage.as_deref().unwrap_or("resolver"),
            slug.as_deref().unwrap_or("-"),
            episode.map(|e| e.to_string()).unwrap_or_else(|| "-".into()),
            err.replace('\n', " "),
        );
        let path = st.server_log_path();
        let _ = tokio::fs::create_dir_all(path.parent().unwrap()).await;
        // Se guarda como mucho ~1 MB: al pasarse se empieza otro.
        if tokio::fs::metadata(&path).await.map(|m| m.len() > 1_000_000).unwrap_or(false) {
            let _ = tokio::fs::rename(&path, path.with_extension("old.log")).await;
        }
        use tokio::io::AsyncWriteExt;
        if let Ok(mut f) = tokio::fs::OpenOptions::new().create(true).append(true).open(&path).await {
            let _ = f.write_all(line.as_bytes()).await;
        }
    }
    Ok(key)
}

/// Estadísticas de los servidores (para Ajustes).
#[tauri::command]
async fn server_stats(st: AppState<'_>) -> Res<Value> {
    let now = trakt::now();
    let mut v: Vec<(String, ani_core::store::ServerStat)> = st.store.read(|d| d.server_stats.clone()).into_iter().collect();
    v.sort_by(|a, b| b.1.score().partial_cmp(&a.1.score()).unwrap_or(std::cmp::Ordering::Equal));
    let log = st.server_log_path();
    let log_lines = tokio::fs::read_to_string(&log).await.map(|t| t.lines().filter(|l| !l.starts_with(' ')).count()).unwrap_or(0);
    Ok(json!({
        "servers": v.iter().map(|(k, x)| json!({
            "name": k, "ok": x.ok, "fail": x.fail, "limited": x.limited, "score": x.score(),
            "avg_ms": x.avg_ms, "limited_now": x.is_limited(now), "last_error": x.last_error,
        })).collect::<Vec<_>>(),
        "log_path": log.to_string_lossy(),
        "log_entries": log_lines,
    }))
}

/// Últimas entradas del registro de fallos (para verlo en la app).
#[tauri::command]
async fn server_log(st: AppState<'_>) -> Res<String> {
    let t = tokio::fs::read_to_string(st.server_log_path()).await.unwrap_or_default();
    let lines: Vec<&str> = t.lines().collect();
    Ok(lines[lines.len().saturating_sub(300)..].join("\n"))
}

#[tauri::command]
async fn server_stats_reset(st: AppState<'_>) -> Res<()> {
    st.store.write(|d| d.server_stats.clear()).map_err(e2s)?;
    let _ = tokio::fs::remove_file(st.server_log_path()).await;
    Ok(())
}

#[derive(Serialize)]
struct Playable {
    /// URL por el servidor local 127.0.0.1.
    url: String,
    /// Ruta `/s/…` para el protocolo interno `stream:` (vacía en los embed).
    path: String,
    kind: StreamKind,
    via: String,
    original: String,
    /// Cabeceras que exige el servidor (para el reproductor nativo).
    headers: HashMap<String, String>,
}

/// Resuelve un servidor. Con `rd = true` sólo se usa Real-Debrid.
#[tauri::command]
async fn resolve(st: AppState<'_>, url: String, slug: Option<String>, episode: Option<u32>, rd: Option<bool>, server: Option<String>) -> Res<Playable> {
    let cfg = st.resolver_cfg().await;
    let stream = if rd.unwrap_or(false) {
        if cfg.realdebrid.is_none() {
            return Err("Real-Debrid no está vinculado o no está activado".into());
        }
        resolver::resolve_rd(&cfg, &url).await.map_err(|e| format!("{e:#}"))?
    } else {
        let mut cfg = cfg;
        cfg.realdebrid = None;
        let referer = match (slug, episode) {
            (Some(s), Some(e)) => Some(st.jk.read().await.episode_url(&s, e)),
            _ => None,
        };
        resolver::resolve(&st.http, &cfg, &url, referer.as_deref(), server.as_deref()).await.map_err(|e| format!("{e:#}"))?
    };
    if stream.kind == StreamKind::Embed {
        return Ok(Playable { url: stream.url.clone(), path: String::new(), kind: stream.kind, via: stream.via, original: stream.url, headers: stream.headers });
    }
    let path = st.proxy.register_path(&stream).await;
    let local = format!("http://127.0.0.1:{}{path}", st.proxy.port());
    Ok(Playable { url: local, path, kind: stream.kind, via: stream.via, original: stream.url, headers: stream.headers })
}

/// Intro, resumen y créditos del episodio según IntroDB (vacío si no hay datos).
#[tauri::command]
async fn skip_segments(st: AppState<'_>, slug: String, episode: u32) -> Res<Value> {
    if !st.store.settings().skip_intro {
        return Ok(Value::Null);
    }
    // 1) AniSkip (por id de MyAnimeList, con el título original de jkanime).
    let aniskip_err = match st.aniskip(&slug, episode).await {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    let fail = |introdb: &str| Ok(json!({ "error": format!("AniSkip: {aniskip_err} · IntroDB: {introdb}") }));
    // 2) IntroDB (por id de IMDb vía Trakt/TMDB).
    let Some(mut link) = st.link_or_auto(&slug).await else {
        return fail("sin vincular con Trakt/TMDB");
    };
    if link.imdb.is_none() {
        let mut imdb = None;
        if link.trakt_id > 0 {
            if let Ok(t) = st.trakt_client() {
                imdb = t.imdb_id(link.kind, link.trakt_id).await.ok().flatten();
            }
        }
        if imdb.is_none() {
            if let (Some(tm), Some(id)) = (st.tmdb(), link.tmdb) {
                imdb = tm.imdb_id(id, link.kind == MediaKind::Movie).await.ok().flatten();
            }
        }
        let Some(imdb) = imdb else { return fail("no se encontró el id de IMDb") };
        link.imdb = Some(imdb);
        let l = link.clone();
        let _ = st.store.write(|d| {
            d.trakt_links.insert(slug.clone(), l);
        });
    }
    let imdb = link.imdb.clone().unwrap_or_default();
    let (season, number) = if link.kind == MediaKind::Movie { (None, None) } else {
        let (s, n) = st.map_ep(&link, episode).await;
        (Some(s), Some(n))
    };
    let key = format!("{imdb}:{season:?}:{number:?}");
    if let Some(v) = st.skip_cache.lock().await.get(&key) {
        return Ok(v.clone());
    }
    let segs = ani_core::introdb::segments(&st.http, &imdb, season, number).await.map_err(|e| format!("{e:#}"))?;
    let v = json!({ "source": "IntroDB", "intro": segs.intro, "recap": segs.recap, "outro": segs.outro, "imdb": imdb, "season": season, "episode": number, "aniskip": aniskip_err });
    st.skip_cache.lock().await.insert(key, v.clone());
    Ok(v)
}

/// El reproductor nativo avisa del progreso cada 15 s al servidor local: así se
/// guarda (y llega a Trakt) aunque Android cierre la app sin volver a ella.
/// Devuelve (puerto, clave) para el reproductor.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn native_progress_hook(core: &Arc<Core>, args: &Value) -> Option<(u16, String)> {
    let card: AnimeCard = args.get("card").cloned().and_then(|c| serde_json::from_value(c).ok())?;
    let episode = args.get("episode").and_then(Value::as_u64).filter(|&e| e > 0)? as u32;
    let c = core.clone();
    let hook: ani_core::proxy::ProgressHook = Arc::new(move |pos, dur, done| {
        let pos = if done { dur } else { pos };
        if let Err(e) = c.record_progress(&card, episode, pos, dur, true) {
            tracing::warn!("progreso del reproductor nativo: {e:#}");
        }
    });
    Some((core.proxy.port(), core.proxy.set_progress_hook(Some(hook))))
}

/// Reproduce con ExoPlayer (Android) y espera a que se cierre.
#[tauri::command]
async fn native_play(app: tauri::AppHandle, args: Value) -> Res<tauri_plugin_exoplayer::PlayResult> {
    #[cfg(target_os = "android")]
    {
        let g = |k: &str| args.get(k).and_then(Value::as_f64).unwrap_or(-1.0);
        let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let b = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
        let headers: HashMap<String, String> = args.get("headers").cloned().and_then(|h| serde_json::from_value(h).ok()).unwrap_or_default();
        let pa = tauri_plugin_exoplayer::PlayArgs {
            url: s("url"),
            headers,
            title: s("title"),
            subtitle: s("subtitle"),
            start: g("start").max(0.0),
            kind: s("kind"),
            intro_start: g("intro_start"),
            intro_end: g("intro_end"),
            recap_start: g("recap_start"),
            recap_end: g("recap_end"),
            has_next: b("has_next"),
            has_prev: b("has_prev"),
            progress_port: 0,
            progress_token: String::new(),
        };
        let mut pa = pa;
        if let Some((port, token)) = native_progress_hook(&app.state::<Arc<Core>>(), &args) {
            pa.progress_port = port;
            pa.progress_token = token;
        }
        let core = app.state::<Arc<Core>>().inner().clone();
        let token = pa.progress_token.clone();
        let handle = app.clone();
        let r = tauri::async_runtime::spawn_blocking(move || handle.state::<tauri_plugin_exoplayer::ExoPlayer<tauri::Wry>>().play(pa))
            .await
            .map_err(e2s)?;
        // Se deja un momento para que llegue el último aviso antes de quitar el gancho.
        let c = core.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            c.proxy.clear_progress_hook(&token);
        });
        return r;
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, args);
        Err("el reproductor nativo sólo existe en Android".into())
    }
}

/// Estado de la descarga anticipada del vídeo actual (para el registro).
#[tauri::command]
async fn stream_status(st: AppState<'_>) -> Res<Value> {
    Ok(match st.proxy.prefetch_status() {
        Some((pct, mb, failed)) => json!({ "percent": pct, "total_mb": mb, "failed": failed }),
        None => match st.proxy.prefetch_error() {
            Some(e) => json!({ "error": e }),
            None => Value::Null,
        },
    })
}

#[tauri::command]
async fn rd_enabled(st: AppState<'_>) -> Res<bool> {
    let s = st.store.settings();
    Ok(s.realdebrid_enabled && (st.store.read(|d| d.realdebrid_auth.is_some()) || !s.realdebrid_token.trim().is_empty()))
}

// ============================================================ progreso y lista

#[tauri::command]
async fn save_progress(st: AppState<'_>, card: AnimeCard, episode: u32, position: f64, duration: f64) -> Res<bool> {
    // Con scrobble activo, el «visto» lo marca el scrobble al parar.
    let history = !st.store.settings().trakt.scrobble;
    st.inner().record_progress(&card, episode, position, duration, history).map_err(e2s)
}

#[tauri::command]
async fn set_watched(st: AppState<'_>, card: AnimeCard, episodes: Vec<u32>, watched: bool, sync_trakt: Option<bool>) -> Res<Option<AnimeProgress>> {
    st.store.set_watched(&card, &episodes, watched).map_err(e2s)?;
    if sync_trakt.unwrap_or(true) {
        let linked = if st.store.read(|d| d.trakt_tokens.is_some()) { st.link_for_card(&card).await } else { None };
        if let Some(link) = linked {
            if let Ok((t, tok)) = st.trakt_auth().await {
                let mut eps = Vec::new();
                for e in &episodes {
                    eps.push(st.map_ep(&link, *e).await);
                }
                let r = if watched { t.add_history(&tok, &link, &eps).await } else { t.remove_history(&tok, &link, &eps).await };
                r.map_err(|e| format!("Guardado en local, pero Trakt falló: {e:#}"))?;
            }
        }
    }
    Ok(st.store.read(|d| d.progress.get(&card.slug).cloned()))
}

#[tauri::command]
async fn toggle_my_list(st: AppState<'_>, card: AnimeCard) -> Res<bool> {
    let on = st.store.toggle_my_list(&card).map_err(e2s)?;
    // Mi lista también en la watchlist de Trakt (si la cuenta está vinculada).
    if st.store.read(|d| d.trakt_tokens.is_some()) {
        let core = st.inner().clone();
        tokio::spawn(async move {
            if let Err(e) = core.sync_lists().await {
                tracing::warn!("listas de Trakt: {e:#}");
            }
        });
    }
    Ok(on)
}

/// Sincroniza «Mi lista» y «Has empezado» con Trakt (al abrir la app).
#[tauri::command]
async fn trakt_sync_list(st: AppState<'_>) -> Res<u32> {
    st.inner().sync_lists().await.map_err(|e| format!("{e:#}"))
}

/// Igual que `trakt_sync_list`, tras ver algo (cambia «Has empezado»).
#[tauri::command]
async fn trakt_sync_started(st: AppState<'_>) -> Res<()> {
    st.inner().sync_lists().await.map(|_| ()).map_err(|e| format!("{e:#}"))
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
    st.store.write(|d| d.settings = settings).map_err(e2s)?;
    Ok(())
}

#[tauri::command]
async fn scraper_update(st: AppState<'_>) -> Res<String> {
    st.init_scraper(true).await.map_err(|e| format!("{e:#}"))
}

/// Servidores de vídeo con scraper propio (para Ajustes).
#[tauri::command]
async fn hosts_list(st: AppState<'_>) -> Res<Value> {
    let defs = st.hosts.read().await.clone();
    let embedded = ani_core::hosts::embedded();
    Ok(json!(defs
        .iter()
        .map(|d| {
            let updated = embedded.iter().find(|e| e.name == d.name).map(|e| d.version > e.version).unwrap_or(true);
            json!({ "name": d.name, "version": d.version, "updated": updated })
        })
        .collect::<Vec<_>>()))
}

#[tauri::command]
async fn scraper_reset(st: AppState<'_>) -> Res<()> {
    let _ = tokio::fs::remove_file(st.scraper_path()).await;
    let _ = tokio::fs::remove_dir_all(st.hosts_dir()).await;
    st.write_scraper_files().await;
    st.set_scraper(ScraperDef::embedded(), "embebido").await;
    st.load_local_hosts().await;
    Ok(())
}

// ============================================================ Trakt

#[tauri::command]
async fn trakt_status(st: AppState<'_>) -> Res<Value> {
    let s = st.store.settings();
    let tokens = st.store.read(|d| d.trakt_tokens.clone());
    Ok(json!({
        "configured": !st.trakt_creds().0.is_empty(),
        "builtin": builtin_trakt().is_some(),
        "custom": !s.trakt.client_id.trim().is_empty(),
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
    st.trakt_find(&query).await.map_err(|e| format!("{e:#}"))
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
    if !st.store.settings().trakt.sync_watched || st.store.read(|d| d.trakt_tokens.is_none()) {
        return Ok(None);
    }
    let Some(link) = st.link_for_card(&card).await else { return Ok(None) };
    let (t, tok) = st.trakt_auth().await.map_err(|e| format!("{e:#}"))?;
    let seasons = if link.absolute { st.seasons_for(&link).await } else { vec![] };
    let watched: Vec<u32> = t
        .watched_episodes(&tok, &link)
        .await
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter_map(|(s, n)| if link.kind == MediaKind::Movie { Some(1) } else { meta::unmap_episode(&link, &seasons, s, n) })
        .collect();
    if !watched.is_empty() {
        st.store.set_watched(&card, &watched, true).map_err(e2s)?;
    }
    Ok(st.store.read(|d| d.progress.get(&card.slug).cloned()))
}

/// Devuelve un texto para el registro del reproductor (vacío si no aplica).
#[tauri::command]
async fn trakt_scrobble(st: AppState<'_>, slug: String, episode: u32, action: ScrobbleAction, progress: f64, card: Option<AnimeCard>) -> Res<String> {
    if !st.store.settings().trakt.scrobble || st.store.read(|d| d.trakt_tokens.is_none()) {
        return Ok(String::new());
    }
    let link = match &card {
        Some(c) if c.slug == slug => st.link_for_card(c).await,
        _ => st.link_or_auto(&slug).await,
    };
    let Some(link) = link else { return Err("no se encontró la serie en Trakt; vincúlala desde la ficha (botón Trakt)".into()) };
    if link.trakt_id == 0 {
        return Err("la serie sólo está vinculada con TMDB; elige la serie de Trakt desde la ficha".into());
    }
    let (t, tok) = st.trakt_auth().await.map_err(|e| format!("{e:#}"))?;
    let ep = st.map_ep(&link, episode).await;
    if let Err(e) = t.scrobble(&tok, action, &link, ep, progress).await {
        // Si el scrobble falla al terminar, se marca igualmente como visto.
        if matches!(action, ScrobbleAction::Stop) && progress >= 80.0 {
            t.add_history(&tok, &link, &[ep]).await.map_err(|e2| format!("{e:#} · historial: {e2:#}"))?;
        } else {
            return Err(format!("{e:#}"));
        }
    }
    Ok(match link.kind {
        MediaKind::Movie => link.title.clone(),
        _ => format!("{} T{}E{}", link.title, ep.0, ep.1),
    })
}

// ============================================================ Real-Debrid

#[tauri::command]
async fn rd_status(st: AppState<'_>) -> Res<Value> {
    let s = st.store.settings();
    let linked_qr = st.store.read(|d| d.realdebrid_auth.is_some());
    let Some(rd) = st.rd_client().await else {
        return Ok(json!({ "enabled": s.realdebrid_enabled, "connected": false }));
    };
    match rd.user().await {
        Ok(u) => Ok(json!({ "enabled": s.realdebrid_enabled, "connected": true, "via_qr": linked_qr, "username": u.username, "premium": u.premium, "expiration": u.expiration })),
        Err(e) => Ok(json!({ "enabled": s.realdebrid_enabled, "connected": false, "error": format!("{e:#}") })),
    }
}

#[tauri::command]
async fn rd_device_start(st: AppState<'_>) -> Res<Value> {
    let dc = realdebrid::device_start(&st.http).await.map_err(|e| format!("{e:#}"))?;
    let link = dc.direct_verification_url.clone().unwrap_or_else(|| dc.verification_url.clone());
    let qr = trakt::qr_svg(&link).map_err(e2s)?;
    let out = json!({ "user_code": dc.user_code, "verification_url": dc.verification_url, "link": link, "qr_svg": qr, "expires_in": dc.expires_in, "interval": dc.interval });
    *st.rd_device.lock().await = Some(dc);
    Ok(out)
}

#[tauri::command]
async fn rd_device_poll(st: AppState<'_>) -> Res<Value> {
    let dc = st.rd_device.lock().await.clone().ok_or("no hay vinculación en curso")?;
    match realdebrid::device_poll(&st.http, &dc.device_code).await.map_err(|e| format!("{e:#}"))? {
        Some(mut auth) => {
            if let Some(rd) = RealDebrid::new(st.http.clone(), &auth.access_token) {
                auth.username = rd.user().await.ok().map(|u| u.username);
            }
            let username = auth.username.clone();
            st.store
                .write(|d| {
                    d.realdebrid_auth = Some(auth);
                    d.settings.realdebrid_enabled = true;
                })
                .map_err(e2s)?;
            *st.rd_device.lock().await = None;
            *st.rd_domains.lock().await = None;
            Ok(json!({ "status": "done", "username": username }))
        }
        None => Ok(json!({ "status": "pending" })),
    }
}

#[tauri::command]
async fn rd_logout(st: AppState<'_>) -> Res<()> {
    *st.rd_domains.lock().await = None;
    st.store
        .write(|d| {
            d.realdebrid_auth = None;
            d.settings.realdebrid_token.clear();
            d.settings.realdebrid_enabled = false;
        })
        .map_err(e2s)
}

#[derive(Serialize)]
struct SeasonView {
    number: u32,
    name: Option<String>,
    episode_count: u32,
    poster: Option<String>,
    /// Entrada de jkanime que contiene esta temporada (si se conoce).
    slug: Option<String>,
}

#[derive(Serialize)]
struct SeriesView {
    link: Option<TraktLink>,
    absolute: bool,
    current_season: Option<u32>,
    seasons: Vec<SeasonView>,
    has_meta_source: bool,
}

/// Temporadas de la serie a la que pertenece esta entrada de jkanime.
#[tauri::command]
async fn series(st: AppState<'_>, slug: String, title: String, kind: Option<String>, related: Vec<AnimeCard>, episode_count: u32) -> Res<SeriesView> {
    let s = st.store.settings();
    let has_source = !st.trakt_creds().0.is_empty() || !s.tmdb_api_key.trim().is_empty();
    let is_movie = kind.as_deref().map(|k| k.to_lowercase().contains("pel")).unwrap_or(false);
    // Temporadas de esta serie en jkanime (relacionados y búsqueda por título base),
    // aunque Trakt no la conozca.
    let own = meta::guess_season(&title);
    let mut jk_seasons: std::collections::BTreeMap<u32, String> = std::collections::BTreeMap::new();
    if !is_movie {
        jk_seasons.insert(own, slug.clone());
        let base = meta::title_key(&title);
        let mut title_len: HashMap<u32, usize> = HashMap::new();
        let mut cands: Vec<AnimeCard> = related;
        let jk = st.jk.read().await.clone();
        if let Ok(p) = jk.search(&meta::base_title(&title), 1).await {
            cands.extend(p.items);
        }
        for c in cands {
            if c.slug == slug || c.title.is_empty() {
                continue;
            }
            let k = c.kind.as_deref().unwrap_or("").to_lowercase();
            if k.contains("pel") || k.contains("ova") || k.contains("especial") || meta::is_side_story(&c.title) {
                continue;
            }
            if meta::title_key(&c.title) == base {
                // Si dos entradas dicen ser la misma temporada (p. ej. «II» y una
                // OVA «II: …»), se queda la de título más corto.
                let n = meta::guess_season(&c.title);
                let len = c.title.chars().count();
                match jk_seasons.get(&n) {
                    Some(sl) if *sl == slug => {}
                    Some(_) if title_len.get(&n).is_some_and(|l| *l <= len) => {}
                    _ => {
                        jk_seasons.insert(n, c.slug.clone());
                        title_len.insert(n, len);
                    }
                }
            }
        }
    }
    let jk_only = |cur: u32| -> SeriesView {
        let seasons = if jk_seasons.len() > 1 {
            jk_seasons.iter().map(|(n, sl)| SeasonView { number: *n, name: None, episode_count: 0, poster: None, slug: Some(sl.clone()) }).collect()
        } else {
            vec![]
        };
        SeriesView { link: None, absolute: false, current_season: Some(cur), seasons, has_meta_source: has_source }
    };
    let mut link = st.link_for(&slug);
    if link.is_none() && has_source {
        link = st.auto_link(&slug, &title, is_movie).await;
    }
    let Some(mut link) = link else {
        return Ok(jk_only(own));
    };
    let seasons = st.seasons_for(&link).await;
    // Vínculo automático hecho antes de reconocer la temporada en el título
    // (p. ej. «IV: Shin Shou…» quedó como temporada 1, o como numeración
    // continua desde la 1): se corrige a la temporada que dice el título.
    if link.auto && link.kind == MediaKind::Show && own > 1 && link.season != own && link.episode_offset == 0 && seasons.iter().any(|s| s.number == own) {
        link.season = own;
        link.absolute = false;
        let l = link.clone();
        let _ = st.store.write(|d| {
            d.trakt_links.insert(slug.clone(), l);
        });
    }
    // «2nd Season» de jkanime que en Trakt es la continuación de la última
    // temporada (p. ej. la segunda parte de una temporada de 26 episodios):
    // se enlaza a esa temporada con el desplazamiento de las partes anteriores.
    let max_season = seasons.iter().filter(|s| s.number > 0).map(|s| s.number).max();
    let continuation = link.kind == MediaKind::Show && !link.absolute && max_season.is_some_and(|m| own > m);
    if continuation && link.auto && max_season.is_some_and(|m| link.season > m) {
        let last = max_season.unwrap_or(1);
        let jk = st.jk.read().await.clone();
        let mut offset = 0u32;
        let mut known = true;
        for n in last..own {
            match jk_seasons.get(&n) {
                Some(sl) => match jk.details(sl).await {
                    Ok(d) => offset += d.episodes.len() as u32,
                    Err(_) => known = false,
                },
                None => known = false,
            }
        }
        if !known {
            let total = seasons.iter().find(|s| s.number == last).map(|s| s.episode_count).unwrap_or(0);
            offset = total.saturating_sub(episode_count);
        }
        link.season = last;
        link.episode_offset = offset as i32;
        let l = link.clone();
        let _ = st.store.write(|d| {
            d.trakt_links.insert(slug.clone(), l);
        });
    }
    // Número de temporada con el que se muestra esta entrada.
    let cur = if continuation { own } else { link.season };
    if link.auto && !link.absolute && link.season == 1 && meta::looks_absolute(&link, &seasons, episode_count) {
        link.absolute = true;
        let l = link.clone();
        let _ = st.store.write(|d| {
            d.trakt_links.insert(slug.clone(), l);
        });
    }

    // Temporada → entrada de jkanime.
    let mut by_season: HashMap<u32, String> = HashMap::new();
    if link.absolute {
        let mut acc = 0u32;
        for s in seasons.iter().filter(|s| s.number >= link.season) {
            if acc < episode_count {
                by_season.insert(s.number, slug.clone());
            }
            acc += s.episode_count;
        }
        // Las entradas siguientes de jkanime («2nd Season»…) van detrás de lo
        // que ya cubre esta entrada.
        let mut next = by_season.keys().max().copied().unwrap_or(link.season);
        for (_, sl) in jk_seasons.iter().filter(|(n, _)| **n > own) {
            next += 1;
            by_season.entry(next).or_insert(sl.clone());
        }
    } else {
        by_season.insert(cur, slug.clone());
        // Primero lo que dice jkanime (títulos de cada temporada) y después los
        // vínculos guardados, sin OVAs ni especiales (que Trakt mete en la serie).
        for (n, sl) in &jk_seasons {
            by_season.entry(*n).or_insert(sl.clone());
        }
        let same = |l: &TraktLink| (link.trakt_id > 0 && l.trakt_id == link.trakt_id) || (link.trakt_id == 0 && l.tmdb.is_some() && l.tmdb == link.tmdb);
        for (sl, l) in st.store.read(|d| d.trakt_links.clone()) {
            // Las continuaciones (con desplazamiento) no son el inicio de una temporada.
            if same(&l) && !l.absolute && l.episode_offset == 0 && !meta::is_side_story(&sl.replace('-', " ")) {
                by_season.entry(l.season).or_insert(sl);
            }
        }
    }

    let mut out: Vec<SeasonView> = seasons
        .iter()
        .map(|s| SeasonView { number: s.number, name: s.name.clone(), episode_count: s.episode_count, poster: s.poster.clone(), slug: by_season.get(&s.number).cloned() })
        .collect();
    // Temporadas que hay en jkanime pero no en Trakt (partes de una misma temporada).
    if link.kind == MediaKind::Show {
        let mut extra: Vec<u32> = by_season.keys().copied().filter(|n| !out.iter().any(|s| s.number == *n)).collect();
        extra.sort_unstable();
        for n in extra {
            out.push(SeasonView { number: n, name: None, episode_count: 0, poster: None, slug: by_season.get(&n).cloned() });
        }
        out.sort_by_key(|s| s.number);
    }
    Ok(SeriesView { absolute: link.absolute, current_season: (link.kind == MediaKind::Show).then_some(cur), seasons: out, has_meta_source: has_source, link: Some(link) })
}

#[derive(Serialize)]
struct EpisodeMetaView {
    /// Número de episodio en jkanime.
    jk: u32,
    season: u32,
    number: u32,
    title: Option<String>,
    overview: Option<String>,
    still: Option<String>,
    runtime: Option<u32>,
    air_date: Option<String>,
}

/// Títulos, sinopsis y capturas de los episodios de una temporada.
#[tauri::command]
async fn episodes_meta(st: AppState<'_>, slug: String, season: Option<u32>) -> Res<Vec<EpisodeMetaView>> {
    let Some(link) = st.link_for(&slug) else { return Ok(vec![]) };
    if link.kind == MediaKind::Movie {
        return Ok(vec![]);
    }
    let season = if link.absolute { season.unwrap_or(link.season) } else { link.season };
    let seasons = if link.absolute { st.seasons_for(&link).await } else { vec![] };
    let eps = st.season_eps(&link, season).await;
    Ok(eps
        .into_iter()
        .filter_map(|e| {
            let jk = meta::unmap_episode(&link, &seasons, e.season, e.number)?;
            Some(EpisodeMetaView { jk, season: e.season, number: e.number, title: e.title, overview: e.overview, still: e.still, runtime: e.runtime, air_date: e.air_date })
        })
        .collect())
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

// ============================================================ configurar desde el móvil

#[tauri::command]
async fn phone_setup_start(st: AppState<'_>) -> Res<Value> {
    let s = st.store.settings();
    let has_rd = st.store.read(|d| d.realdebrid_auth.is_some()) || !s.realdebrid_token.is_empty();
    let builtin = builtin_trakt().is_some();
    let fields = vec![
        setup_server::Field {
            key: "trakt_client_id",
            label: "Trakt: Client ID",
            help: if builtin { "Opcional: la app ya trae uno. Sólo si quieres usar tu propia app de Trakt (Redirect URI: urn:ietf:wg:oauth:2.0:oob)." } else { "Crea una app en Trakt (Redirect URI: urn:ietf:wg:oauth:2.0:oob) y copia su Client ID." },
            link: Some("https://trakt.tv/oauth/applications/new"),
            is_set: !s.trakt.client_id.is_empty(),
        },
        setup_server::Field { key: "trakt_client_secret", label: "Trakt: Client Secret (opcional)", help: "Sólo si tu app de Trakt lo muestra.", link: None, is_set: !s.trakt.client_secret.is_empty() },
        setup_server::Field { key: "tmdb_api_key", label: "TMDB: API key o token de lectura", help: "Capturas y sinopsis de los episodios en español.", link: Some("https://www.themoviedb.org/settings/api"), is_set: !s.tmdb_api_key.is_empty() },
        setup_server::Field { key: "realdebrid_token", label: "Real-Debrid: token de API", help: "Alternativa a vincular con QR. Activa Real-Debrid al guardarlo.", link: Some("https://real-debrid.com/apitoken"), is_set: has_rd },
    ];
    let core = st.inner().clone();
    let on_save: setup_server::OnSave = Arc::new(move |vals: HashMap<String, String>| {
        let core = core.clone();
        let _ = core.store.write(|d| {
            let s = &mut d.settings;
            for (k, v) in &vals {
                match k.as_str() {
                    "trakt_client_id" => s.trakt.client_id = v.clone(),
                    "trakt_client_secret" => s.trakt.client_secret = v.clone(),
                    "tmdb_api_key" => s.tmdb_api_key = v.clone(),
                    "realdebrid_token" => {
                        s.realdebrid_token = v.clone();
                        s.realdebrid_enabled = true;
                    }
                    _ => {}
                }
            }
        });
        if vals.contains_key("realdebrid_token") {
            if let Ok(mut g) = core.rd_domains.try_lock() {
                *g = None;
            }
        }
        core.setup_saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let server = setup_server::start(fields, on_save, 10).await.map_err(|e| format!("{e:#}"))?;
    let url = server.url.clone();
    let qr = trakt::qr_svg(&url).map_err(e2s)?;
    *st.setup.lock().await = Some(server);
    Ok(json!({ "url": url, "qr_svg": qr, "saves": st.setup_saves.load(std::sync::atomic::Ordering::SeqCst), "lan": setup_server::lan_ip().is_some() }))
}

#[tauri::command]
async fn phone_setup_poll(st: AppState<'_>) -> Res<u32> {
    Ok(st.setup_saves.load(std::sync::atomic::Ordering::SeqCst))
}

#[tauri::command]
async fn phone_setup_stop(st: AppState<'_>) -> Res<()> {
    if let Some(s) = st.setup.lock().await.take() {
        s.stop();
    }
    Ok(())
}

// ============================================================ protocolo stream:

fn http_response(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> tauri::http::Response<Vec<u8>> {
    let mut b = tauri::http::Response::builder()
        .status(status)
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Headers", "*")
        .header("Access-Control-Expose-Headers", "Content-Length, Content-Range, Accept-Ranges");
    for (k, v) in headers {
        b = b.header(k, v);
    }
    b.body(body).unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}

/// `stream://localhost/s/{id}?u=…` (vídeo) y `/img?u=…` (imágenes), servidos
/// dentro de la propia WebView: no dependen de abrir un puerto local.
async fn handle_stream(core: Arc<Core>, req: tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
    if req.method() == tauri::http::Method::OPTIONS {
        return http_response(204, vec![("Access-Control-Allow-Methods".into(), "GET, OPTIONS".into())], Vec::new());
    }
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("");
    let u = url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "u").map(|(_, v)| v.into_owned()).unwrap_or_default();
    if u.is_empty() {
        return http_response(400, vec![], b"falta u".to_vec());
    }
    if path == "/img" {
        let (status, ct, body) = core.image(&u).await;
        return http_response(status, vec![("Content-Type".into(), ct), ("Cache-Control".into(), "max-age=604800".into())], body);
    }
    if let Some(id) = path.strip_prefix("/s/") {
        let range = req.headers().get("range").and_then(|v| v.to_str().ok()).map(str::to_string);
        let b = core.proxy.fetch_buffered(id, &u, range.as_deref()).await;
        return http_response(b.status, b.headers, b.body);
    }
    http_response(404, vec![], Vec::new())
}

static RUNNING_FROM_TEMP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Carpeta de datos: en Windows, `datos` junto al ejecutable (portable).
fn data_dir_for(app: &tauri::App) -> PathBuf {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok();
        // Abierto desde dentro del .zip: Windows lo extrae en Temp y lo borra al cerrar.
        let in_temp = exe.as_ref().map(|e| {
            let e = e.to_string_lossy().to_lowercase();
            let t = std::env::temp_dir().to_string_lossy().to_lowercase();
            !t.is_empty() && e.starts_with(t.trim_end_matches('\\'))
        });
        if in_temp == Some(true) {
            tracing::warn!("Ani se está ejecutando desde una carpeta temporal (¿dentro del zip?)");
            RUNNING_FROM_TEMP.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(dir) = exe.and_then(|e| e.parent().map(|p| p.join("datos"))).filter(|_| in_temp != Some(true)) {
            let probe = dir.join(".escritura");
            if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&probe, b"ok").is_ok() {
                let _ = std::fs::remove_file(&probe);
                return dir;
            }
            tracing::warn!("no se puede escribir en {}; se usa la carpeta de usuario", dir.display());
        }
    }
    app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("datos"))
}

// ============================================================ arranque

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,ani_core=debug".into()))
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_exoplayer::init())
        .register_asynchronous_uri_scheme_protocol("stream", |ctx, req, responder| {
            let Some(core) = ctx.app_handle().try_state::<Arc<Core>>().map(|s| s.inner().clone()) else {
                responder.respond(http_response(503, vec![], b"iniciando".to_vec()));
                return;
            };
            tauri::async_runtime::spawn(async move {
                responder.respond(handle_stream(core, req).await);
            });
        })
        .setup(|app| {
            // Restos de una actualización anterior (Windows).
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::fs::remove_file(exe.with_extension("old.exe"));
            }
            let data_dir = data_dir_for(app);
            std::fs::create_dir_all(&data_dir)?;
            #[cfg(windows)]
            let data_dir_ui = data_dir.join("webview");
            let store = Store::open(&data_dir)?;
            let http = ani_core::http::build_client();
            // Descarga anticipada de vídeo: caché de la app (en Android /data/local/tmp no es escribible).
            let video_cache = app.path().app_cache_dir().map(|d| d.join("video")).unwrap_or_else(|_| std::env::temp_dir().join("ani-video"));
            let proxy = tauri::async_runtime::block_on(Proxy::start_with(ani_core::http::build_stream_client(), video_cache))?;
            let core = Arc::new(Core {
                jk: RwLock::new(JkAnime::new(http.clone(), ScraperDef::embedded())),
                scraper_source: RwLock::new("embebido".into()),
                hosts: RwLock::new(Arc::new(ani_core::hosts::embedded())),
                device: Mutex::new(None),
                seasons_cache: Mutex::new(HashMap::new()),
                rd_device: Mutex::new(None),
                rd_domains: Mutex::new(None),
                eps_cache: Mutex::new(HashMap::new()),
                skip_cache: Mutex::new(HashMap::new()),
                latest_cache: Mutex::new(Vec::new()),
                sync_lock: Mutex::new(()),
                setup: Mutex::new(None),
                setup_saves: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                http,
                proxy,
                store,
                data_dir,
            });
            // La definición local se carga ya; la comprobación remota y yt-dlp, en segundo plano.
            tauri::async_runtime::block_on(core.write_scraper_files());
            tauri::async_runtime::block_on(core.load_local_scraper());
            tauri::async_runtime::block_on(core.load_local_hosts());
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = c.init_scraper(false).await {
                    tracing::warn!("actualización del scraper: {e:#}");
                }
            });
            app.manage(core);

            // Ventana principal creada aquí para fijar la carpeta de datos de la WebView.
            let conf = app.config().app.windows.first().cloned().ok_or("falta la ventana en tauri.conf.json")?;
            #[allow(unused_mut)]
            let mut wb = tauri::WebviewWindowBuilder::from_config(app.handle(), &conf)?;
            #[cfg(windows)]
            {
                wb = wb.data_directory(data_dir_ui);
            }
            wb.build()?;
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
            scraper_update,
            scraper_reset,
            trakt_status,
            trakt_device_start,
            trakt_device_poll,
            trakt_logout,
            trakt_search,
            started_remove,
            trakt_link,
            trakt_sync_anime,
            trakt_scrobble,
            trakt_calendar,
            series,
            episodes_meta,
            rd_status,
            rd_device_start,
            rd_device_poll,
            rd_logout,
            trakt_trending,
            rd_enabled,
            stream_status,
            native_play,
            update_check,
            update_install,
            trakt_sync_list,
            hosts_list,
            server_report,
            server_stats,
            server_log,
            server_stats_reset,
            trakt_sync_started,
            skip_segments,
            phone_setup_start,
            phone_setup_poll,
            phone_setup_stop,
        ])
        .run(tauri::generate_context!())
        .expect("error al iniciar Ani");
}
