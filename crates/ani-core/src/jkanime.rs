//! Scraper de jkanime.net.
//!
//! Las URLs, selectores y regex vienen de [`ScraperDef`] (`scraper/jkanime.json`).
//! Cada parser intenta primero la estructura definida y, si no encuentra nada,
//! cae a una extracción genérica basada en enlaces (`/slug/` y `/slug/episodio/`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use crate::models::*;
use crate::scraper_def::{Compiled, ScraperDef};

static RE_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)").unwrap());
static SEL_A: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
static SEL_A_ANY: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a").unwrap());
static SEL_IMG_ALT: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img[alt]").unwrap());
static SEL_TITLES: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h5, h4, h3, h2, .title, .card-title, strong").unwrap());

/// Parser ligado a una definición concreta.
pub struct Parser {
    pub def: ScraperDef,
    c: Compiled,
    host: String,
}

impl Parser {
    pub fn new(def: ScraperDef) -> Result<Self> {
        let c = Compiled::new(&def)?;
        let host = url::Url::parse(&def.base_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        Ok(Self { def, c, host })
    }

    fn base(&self) -> &str {
        self.def.base_url.trim_end_matches('/')
    }
}

#[derive(Clone)]
pub struct JkAnime {
    client: reqwest::Client,
    p: Arc<Parser>,
}

impl JkAnime {
    /// Crea el scraper. Si la definición es inválida usa la embebida.
    pub fn new(client: reqwest::Client, def: ScraperDef) -> Self {
        let p = Parser::new(def).unwrap_or_else(|e| {
            tracing::error!("definición de scraper inválida, uso la embebida: {e:#}");
            Parser::new(ScraperDef::embedded()).expect("definición embebida válida")
        });
        Self { client, p: Arc::new(p) }
    }

    pub fn def(&self) -> &ScraperDef {
        &self.p.def
    }

    pub fn base(&self) -> &str {
        self.p.base()
    }

    async fn get_html(&self, url: &str) -> Result<(String, String)> {
        // jkanime (y su Cloudflare) a veces corta o responde 5xx/403 un momento:
        // se reintenta un par de veces antes de dar error.
        let mut last = anyhow!("sin respuesta");
        for attempt in 0..3u64 {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(700 * attempt)).await;
            }
            let resp = match self.client.get(url).header("Referer", format!("{}/", self.base())).send().await {
                Ok(r) => r,
                Err(e) => {
                    last = anyhow!(e).context(format!("no se pudo conectar con {url}"));
                    continue;
                }
            };
            let final_url = resp.url().to_string();
            let status = resp.status();
            let body = match resp.text().await {
                Ok(b) => b,
                Err(e) => {
                    last = anyhow!(e).context(format!("{url}: respuesta cortada"));
                    continue;
                }
            };
            if status.is_success() {
                return Ok((final_url, body));
            }
            last = anyhow!("{url} respondió {status}");
            let retry = status.is_server_error() || status.as_u16() == 403 || status.as_u16() == 429;
            if !retry {
                break;
            }
        }
        Err(last)
    }

    // ------------------------------------------------------------------ catálogo

    /// Directorio con filtros (populares, en emisión, por estrenar…).
    pub async fn directory(&self, filters: &DirectoryFilters, page: u32) -> Result<Page<AnimeCard>> {
        let d = &self.p.def;
        let mut url = url::Url::parse(&d.fill(&d.paths.directory, &[]))?;
        {
            let mut q = url.query_pairs_mut();
            for (k, v) in filters.pairs() {
                q.append_pair(k, &v);
            }
            if page > 1 {
                q.append_pair(&d.paths.page_param, &page.to_string());
            }
        }
        let (_, html) = self.get_html(url.as_str()).await?;
        Ok(self.p.parse_directory(&html))
    }

    pub async fn search(&self, query: &str, page: u32) -> Result<Page<AnimeCard>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Page { items: vec![], has_next: false });
        }
        let d = &self.p.def;
        let enc = percent_encoding::utf8_percent_encode(q, percent_encoding::NON_ALPHANUMERIC).to_string();
        let pg = page.to_string();
        let url = if page > 1 {
            d.fill(&d.paths.search_page, &[("q", &enc), ("page", &pg)])
        } else {
            d.fill(&d.paths.search, &[("q", &enc)])
        };
        let (final_url, html) = self.get_html(&url).await?;
        if final_url.contains("/directorio") || self.p.c.animes_json.is_match(&html) {
            let p = self.p.parse_directory(&html);
            if !p.items.is_empty() {
                return Ok(p);
            }
        }
        Ok(self.p.parse_search(&html, page))
    }

    /// Portada: (últimos episodios, animes destacados).
    pub async fn home(&self) -> Result<(Vec<AnimeCard>, Vec<AnimeCard>)> {
        let d = &self.p.def;
        let (_, html) = self.get_html(&d.fill(&d.paths.home, &[])).await?;
        let latest = self.p.parse_latest_episodes(&html);
        let doc = Html::parse_document(&html);
        let mut featured = self.p.parse_anime_items(&doc);
        if featured.is_empty() {
            featured = self.p.generic_anime_cards(&doc);
        }
        Ok((latest, featured))
    }

    /// Sólo la carátula de un anime (una petición, sin episodios).
    pub async fn cover(&self, slug: &str) -> Result<Option<String>> {
        let d = &self.p.def;
        let url = d.fill(&d.paths.anime, &[("slug", slug.trim_matches('/'))]);
        let (_, html) = self.get_html(&url).await?;
        Ok(self.p.parse_details(&html, slug).image)
    }

    // ------------------------------------------------------------------ ficha

    pub async fn details(&self, slug: &str) -> Result<AnimeDetails> {
        let d = &self.p.def;
        let slug = slug.trim_matches('/');
        let url = d.fill(&d.paths.anime, &[("slug", slug)]);
        let (_, html) = self.get_html(&url).await?;
        let mut details = self.p.parse_details(&html, slug);

        let (anime_id, token) = {
            let doc = Html::parse_document(&html);
            let anime_id = doc
                .select(&self.p.c.anime_id)
                .next()
                .and_then(|e| e.value().attr(&d.selectors.anime_id_attr))
                .map(str::to_string);
            let token = doc.select(&self.p.c.csrf_token).next().and_then(|e| e.value().attr("content")).map(str::to_string);
            (anime_id, token)
        };

        if let Some(id) = anime_id {
            for attempt in 0..2 {
                match self.fetch_episodes(&id, token.as_deref().unwrap_or(""), &url).await {
                    Ok(eps) if !eps.is_empty() => {
                        details.episodes = eps;
                        break;
                    }
                    Ok(_) => break,
                    Err(e) => {
                        tracing::warn!("episodios por ajax fallaron (intento {}): {e:#}", attempt + 1);
                        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                    }
                }
            }
        }
        if details.episodes.is_empty() {
            details.episodes = self.p.fallback_episodes(&html, &details);
        }
        details.episodes.sort_by_key(|e| e.number);
        details.episodes.dedup_by_key(|e| e.number);
        Ok(details)
    }

    async fn fetch_episodes(&self, anime_id: &str, token: &str, referer: &str) -> Result<Vec<Episode>> {
        let d = &self.p.def;
        let f = &d.json_fields;
        let mut out = Vec::new();
        let mut page = 1u32;
        loop {
            let pg = page.to_string();
            let resp = self
                .client
                .post(d.fill(&d.paths.episodes_ajax, &[("id", anime_id), ("page", &pg)]))
                .header("Referer", referer)
                .header("X-Requested-With", "XMLHttpRequest")
                .form(&[("_token", token)])
                .send()
                .await?;
            let v: Value = resp.json().await.context("respuesta de episodios no es JSON")?;
            let data = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
            for item in &data {
                let number = str_field(item, &f.episode_number).and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.0) as u32;
                if number == 0 {
                    continue;
                }
                out.push(Episode {
                    number,
                    title: str_field(item, &f.episode_title).filter(|t| !t.is_empty()),
                    image: str_field(item, &f.episode_image).map(|i| absolutize(&i, self.base())),
                    date: str_field(item, &f.episode_date),
                });
            }
            let has_next = v.get("next_page_url").map(|n| n.is_string() && n.as_str() != Some("")).unwrap_or(false);
            if !has_next || data.is_empty() || page >= 80 {
                break;
            }
            page += 1;
            if page % 10 == 0 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------ episodio

    pub async fn episode_servers(&self, slug: &str, episode: u32) -> Result<EpisodeServers> {
        let d = &self.p.def;
        let slug = slug.trim_matches('/');
        let ep = episode.to_string();
        let url = d.fill(&d.paths.episode, &[("slug", slug), ("ep", &ep)]);
        let (_, html) = self.get_html(&url).await?;
        let mut out = self.p.parse_episode_page(&html, slug, episode);
        if out.servers.is_empty() {
            return Err(anyhow!("no se encontraron servidores para el episodio {episode}"));
        }
        out.servers = self.p.sort_servers(out.servers);
        Ok(out)
    }

    pub fn episode_url(&self, slug: &str, episode: u32) -> String {
        let d = &self.p.def;
        d.fill(&d.paths.episode, &[("slug", slug), ("ep", &episode.to_string())])
    }

    /// ¿Es un reproductor propio de la web (necesita extractor nativo)?
    pub fn is_own_player(&self, url: &str) -> bool {
        let l = url.to_lowercase();
        l.contains(&self.p.host) && self.p.def.own_player_markers.iter().any(|m| l.contains(&m.to_lowercase()))
    }
}

// ====================================================================== utilidades

fn str_field(v: &Value, keys: &[String]) -> Option<String> {
    keys.iter().find_map(|k| match v.get(k.as_str()) {
        Some(Value::String(s)) => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

pub fn absolutize(url: &str, base: &str) -> String {
    let url = url.trim();
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else if url.starts_with('/') {
        format!("{base}{url}")
    } else {
        format!("{base}/{url}")
    }
}

fn path_segments(href: &str) -> Vec<&str> {
    let path = href.split("://").nth(1).map(|r| r.split_once('/').map(|(_, p)| p).unwrap_or("")).unwrap_or(href);
    path.split(['?', '#']).next().unwrap_or("").split('/').filter(|s| !s.is_empty()).collect()
}

/// ¿Está el enlace dentro de una pestaña/sección de donghuas, OVAs o hentai?
fn in_excluded_tab(a: ElementRef) -> bool {
    let mut cur = a.parent();
    while let Some(n) = cur {
        if let Some(el) = n.value().as_element() {
            let id = el.id().unwrap_or("").to_lowercase();
            let class = el.attr("class").unwrap_or("").to_lowercase();
            let bad = |t: &str| t.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "donghua" | "donghuas" | "ova" | "ovas" | "hentai"));
            if bad(&id) || class.split_whitespace().any(bad) {
                return true;
            }
        }
        cur = n.parent();
    }
    false
}

/// «Hoy» → 0, «Ayer» → 1, «Viernes 18» → días desde el último día 18.
fn days_ago(text: &str, today: chrono::NaiveDate) -> Option<u32> {
    use chrono::Datelike;
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(hoy|ayer|(?:lunes|martes|mi[ée]rcoles|jueves|viernes|s[áa]bado|domingo)\s+(\d{1,2}))\b").unwrap()
    });
    let c = RE.captures(text)?;
    let w = c.get(1)?.as_str().to_lowercase();
    if w == "hoy" {
        return Some(0);
    }
    if w == "ayer" {
        return Some(1);
    }
    let day: u32 = c.get(2)?.as_str().parse().ok()?;
    (0..62u32).find(|&d| (today - chrono::Duration::days(d as i64)).day() == day)
}

fn text_of(e: ElementRef) -> String {
    e.text().collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn image_attr(el: &scraper::node::Element) -> Option<String> {
    for a in ["data-setbg", "data-src", "data-lazy-src", "data-bg", "src"] {
        if let Some(v) = el.attr(a) {
            let v = v.trim();
            if !v.is_empty() && !v.starts_with("data:") && !v.contains("anime.png") && !v.ends_with(".svg") && !v.ends_with(".gif") {
                return Some(v.to_string());
            }
        }
    }
    if let Some(style) = el.attr("style") {
        if let Some(i) = style.find("url(") {
            let rest = &style[i + 4..];
            let end = rest.find(')').unwrap_or(rest.len());
            let u = rest[..end].trim_matches(['\'', '"', ' ']);
            if !u.is_empty() {
                return Some(u.to_string());
            }
        }
    }
    None
}

fn find_image(e: ElementRef) -> Option<String> {
    if let Some(v) = image_attr(e.value()) {
        if e.value().name() != "script" && e.value().name() != "iframe" {
            return Some(v);
        }
    }
    e.descendants()
        .filter_map(ElementRef::wrap)
        .filter(|d| !matches!(d.value().name(), "script" | "iframe" | "source" | "video"))
        .find_map(|d| image_attr(d.value()))
}

fn find_image_near(e: ElementRef, levels: usize) -> Option<String> {
    let mut cur = Some(e);
    for _ in 0..=levels {
        let el = cur?;
        if let Some(i) = find_image(el) {
            return Some(i);
        }
        cur = el.parent().and_then(ElementRef::wrap);
    }
    None
}

fn find_title_near(e: ElementRef, levels: usize) -> Option<String> {
    let mut cur = Some(e);
    for _ in 0..=levels {
        let el = cur?;
        if let Some(t) = el.select(&SEL_TITLES).map(text_of).find(|t| t.len() > 1) {
            return Some(t);
        }
        if let Some(t) = el.value().attr("title").map(str::trim).filter(|t| !t.is_empty()) {
            return Some(t.to_string());
        }
        if let Some(t) = el.select(&SEL_IMG_ALT).filter_map(|i| i.value().attr("alt")).map(str::trim).find(|t| t.len() > 1) {
            return Some(t.to_string());
        }
        cur = el.parent().and_then(ElementRef::wrap);
    }
    None
}

fn normalize_status(s: &str) -> String {
    let l = s.to_lowercase();
    if l == "1" || l.contains("emisi") || l.contains("curso") {
        "En emisión".into()
    } else if l == "2" || l.contains("final") || l.contains("conclu") {
        "Finalizado".into()
    } else if l == "3" || l.contains("estren") || l.contains("pronto") {
        "Por estrenar".into()
    } else {
        s.to_string()
    }
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

// ====================================================================== parsers

impl Parser {
    fn is_reserved(&self, seg: &str) -> bool {
        self.def.reserved_paths.iter().any(|r| r == seg)
    }

    fn is_foreign(&self, href: &str) -> bool {
        href.starts_with("http") && !href.contains(&self.host)
    }

    /// Slug de una URL `https://host/slug/` o `/slug/12/`.
    pub fn slug_from_url(&self, url: &str) -> Option<String> {
        let first = *path_segments(url).first()?;
        if first.is_empty() || self.is_reserved(first) {
            return None;
        }
        Some(first.to_string())
    }

    fn card_from_json(&self, item: &Value) -> Option<AnimeCard> {
        let f = &self.def.json_fields;
        let slug = str_field(item, &f.slug)
            .filter(|s| !s.is_empty())
            .or_else(|| str_field(item, &f.url).and_then(|u| self.slug_from_url(&u)))?;
        let title = str_field(item, &f.title).unwrap_or_else(|| slug.replace('-', " "));
        Some(AnimeCard {
            slug,
            title: html_unescape(&title),
            image: str_field(item, &f.image).map(|i| absolutize(&i, self.base())),
            synopsis: str_field(item, &f.synopsis).map(|s| html_unescape(&s)),
            kind: str_field(item, &f.kind),
            status: str_field(item, &f.status).map(|s| normalize_status(&s)),
            episode: None,
        })
    }

    pub fn parse_directory(&self, html: &str) -> Page<AnimeCard> {
        if let Some(cap) = self.c.animes_json.captures(html) {
            if let Ok(v) = serde_json::from_str::<Value>(cap.get(1).map(|m| m.as_str()).unwrap_or("")) {
                let items: Vec<AnimeCard> = v
                    .get("data")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(|i| self.card_from_json(i)).collect())
                    .unwrap_or_default();
                let has_next = v.get("next_page_url").map(|n| n.is_string() && n.as_str() != Some("")).unwrap_or(false);
                return Page { items, has_next };
            }
        }
        let doc = Html::parse_document(html);
        let mut items = self.parse_anime_items(&doc);
        if items.is_empty() {
            items = self.generic_anime_cards(&doc);
        }
        let has_next = doc.select(&self.c.next_page).next().is_some();
        Page { items, has_next }
    }

    pub fn parse_search(&self, html: &str, page: u32) -> Page<AnimeCard> {
        let doc = Html::parse_document(html);
        let mut items = self.parse_anime_items(&doc);
        if items.is_empty() {
            items = self.generic_anime_cards(&doc);
        }
        let next_href = format!("/{}/", page + 1);
        let has_next = doc
            .select(&SEL_A)
            .any(|a| a.value().attr("href").map(|h| h.contains("/buscar/") && h.ends_with(&next_href)).unwrap_or(false))
            || doc.select(&self.c.next_page).next().is_some();
        Page { items, has_next }
    }

    pub fn parse_anime_items(&self, doc: &Html) -> Vec<AnimeCard> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for item in doc.select(&self.c.anime_item) {
            let link = item
                .select(&self.c.anime_item_link)
                .find_map(|a| a.value().attr("href").and_then(|h| self.slug_from_url(h)).map(|s| (s, a)));
            let Some((slug, a)) = link else { continue };
            if !seen.insert(slug.clone()) {
                continue;
            }
            let title = item
                .select(&self.c.anime_item_title)
                .next()
                .map(text_of)
                .filter(|t| !t.is_empty())
                .or_else(|| a.value().attr("title").map(str::to_string))
                .unwrap_or_else(|| slug.replace('-', " "));
            let image = find_image(item).map(|i| absolutize(&i, self.base()));
            let kind = item.select(&self.c.anime_item_kind).map(text_of).find(|t| !t.is_empty());
            out.push(AnimeCard { slug, title: html_unescape(&title), image, kind, ..Default::default() });
        }
        out
    }

    /// Extracción genérica: cualquier enlace a `/slug/` con imagen cercana.
    pub fn generic_anime_cards(&self, doc: &Html) -> Vec<AnimeCard> {
        let mut order = Vec::new();
        let mut map: HashMap<String, AnimeCard> = HashMap::new();
        for a in doc.select(&SEL_A) {
            let href = a.value().attr("href").unwrap_or_default();
            if self.is_foreign(href) || path_segments(href).len() != 1 {
                continue;
            }
            let Some(slug) = self.slug_from_url(href) else { continue };
            let image = find_image_near(a, 2).map(|i| absolutize(&i, self.base()));
            let title = find_title_near(a, 2).or_else(|| Some(text_of(a)).filter(|t| t.len() > 1));
            let entry = map.entry(slug.clone()).or_insert_with(|| {
                order.push(slug.clone());
                AnimeCard { slug: slug.clone(), ..Default::default() }
            });
            if entry.image.is_none() {
                entry.image = image;
            }
            if entry.title.is_empty() {
                if let Some(t) = title {
                    entry.title = t;
                }
            }
        }
        order
            .into_iter()
            .filter_map(|s| map.remove(&s))
            .filter(|c| c.image.is_some())
            .map(|mut c| {
                if c.title.is_empty() {
                    c.title = c.slug.replace('-', " ");
                }
                c
            })
            .collect()
    }

    /// Últimos episodios, del más reciente al más antiguo (máx. 40).
    ///
    /// La portada tiene arriba un carrusel con episodios de días anteriores y
    /// después «Programación» (pestañas Animes, Donghuas, OVAs) con la fecha de
    /// cada episodio («Hoy», «Ayer», «Viernes 18»…). Se ordena por esa fecha;
    /// los enlaces sin fecha (carrusel) van al final y los repetidos se juntan.
    pub fn parse_latest_episodes(&self, html: &str) -> Vec<AnimeCard> {
        self.parse_latest_episodes_at(html, chrono::Local::now().date_naive())
    }

    pub fn parse_latest_episodes_at(&self, html: &str, today: chrono::NaiveDate) -> Vec<AnimeCard> {
        let doc = Html::parse_document(html);
        // (días hacia atrás o None, orden en la página, ficha)
        let mut out: Vec<(Option<u32>, usize, AnimeCard)> = Vec::new();
        for a in doc.select(&SEL_A) {
            let href = a.value().attr("href").unwrap_or_default();
            if self.is_foreign(href) {
                continue;
            }
            let segs = path_segments(href);
            if segs.len() != 2 || self.is_reserved(segs[0]) {
                continue;
            }
            let Ok(ep) = segs[1].parse::<u32>() else { continue };
            // Sólo anime: fuera las pestañas de Donghuas, OVAs y Hentai.
            if in_excluded_tab(a) {
                continue;
            }
            let slug = segs[0].to_string();
            let days = days_ago(&text_of(a), today).or_else(|| a.parent().and_then(ElementRef::wrap).and_then(|p| days_ago(&text_of(p), today)));
            if let Some(i) = out.iter().position(|(_, _, c)| c.slug == slug && c.episode == Some(ep)) {
                if out[i].0.is_none() && days.is_some() {
                    out[i].0 = days;
                }
                continue;
            }
            let image = find_image_near(a, 2).map(|i| absolutize(&i, self.base()));
            let mut title = find_title_near(a, 1).unwrap_or_else(|| slug.replace('-', " "));
            if let Some(i) = title.to_lowercase().find(" episodio") {
                title.truncate(i);
            }
            let n = out.len();
            out.push((days, n, AnimeCard { slug, title: html_unescape(title.trim()), image, episode: Some(ep), ..Default::default() }));
        }
        if out.iter().any(|(d, _, _)| d.is_some()) {
            out.sort_by_key(|(d, i, _)| (d.unwrap_or(u32::MAX), *i));
        }
        out.into_iter().map(|(_, _, c)| c).take(40).collect()
    }

    pub fn parse_details(&self, html: &str, slug: &str) -> AnimeDetails {
        let doc = Html::parse_document(html);
        let meta = |prop: &str| -> Option<String> {
            Selector::parse(&format!("meta[property='{prop}'], meta[name='{prop}']"))
                .ok()
                .and_then(|s| doc.select(&s).next().and_then(|m| m.value().attr("content")).map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
        };

        let title = doc
            .select(&self.c.details_title)
            .map(text_of)
            .find(|t| !t.is_empty())
            .or_else(|| meta("og:title").map(|t| t.split(" - ").next().unwrap_or(&t).to_string()))
            .unwrap_or_else(|| slug.replace('-', " "));
        let image = doc.select(&self.c.details_image).find_map(find_image).or_else(|| meta("og:image")).map(|i| absolutize(&i, self.base()));
        let banner = doc.select(&self.c.details_banner).find_map(find_image).map(|i| absolutize(&i, self.base()));
        let synopsis = doc
            .select(&self.c.details_synopsis)
            .map(text_of)
            .find(|t| t.len() > 20)
            .or_else(|| meta("og:description"))
            .or_else(|| meta("description"));

        let labels = &self.def.info_labels;
        let starts = |label: &str, keys: &[String]| {
            let l = label.to_lowercase();
            keys.iter().any(|k| l.starts_with(&k.to_lowercase()))
        };
        let mut info: Vec<(String, String)> = Vec::new();
        let mut genres = Vec::new();
        for li in doc.select(&self.c.details_info_item) {
            let Some(span) = li.select(&self.c.details_info_label).next() else { continue };
            let label_raw = text_of(span);
            let label = label_raw.trim_end_matches(':').trim().to_string();
            if label.is_empty() || label.len() > 25 {
                continue;
            }
            let full = text_of(li);
            let value = full.strip_prefix(&label_raw).unwrap_or(&full).trim().trim_start_matches(':').trim().to_string();
            if starts(&label, &labels.genres) {
                genres = li.select(&SEL_A_ANY).map(text_of).filter(|t| !t.is_empty()).collect();
                if genres.is_empty() {
                    genres = value.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                }
                continue;
            }
            if !value.is_empty() && value.len() < 200 && !info.iter().any(|(l, _)| l == &label) {
                info.push((label, value));
            }
        }
        let find_info = |keys: &[String]| info.iter().find(|(l, _)| starts(l, keys)).map(|(_, v)| v.clone());
        let kind = find_info(&labels.kind);
        let studios = find_info(&labels.studios);
        let aired = find_info(&labels.aired);
        let mut status = find_info(&labels.status).map(|s| normalize_status(&s));
        if status.is_none() {
            if doc.select(&self.c.status_finished).next().is_some() {
                status = Some("Finalizado".into());
            } else if doc.select(&self.c.status_airing).next().is_some() {
                status = Some("En emisión".into());
            }
        }

        let mut related = Vec::new();
        let mut seen = HashSet::new();
        for a in doc.select(&self.c.details_related) {
            if let Some(s) = a.value().attr("href").and_then(|h| self.slug_from_url(h)) {
                if s != slug && seen.insert(s.clone()) {
                    related.push(AnimeCard { slug: s, title: text_of(a), ..Default::default() });
                }
            }
        }

        AnimeDetails {
            slug: slug.to_string(),
            title: html_unescape(&title),
            image,
            banner,
            synopsis: synopsis.map(|s| html_unescape(&s)),
            genres,
            kind,
            status,
            aired,
            studios,
            info,
            episodes: vec![],
            related,
        }
    }

    pub fn fallback_episodes(&self, html: &str, details: &AnimeDetails) -> Vec<Episode> {
        let doc = Html::parse_document(html);
        let mut nums: Vec<u32> = doc
            .select(&SEL_A)
            .filter_map(|a| a.value().attr("href"))
            .filter_map(|h| {
                let segs = path_segments(h);
                (segs.len() == 2 && segs[0] == details.slug).then(|| segs[1].parse::<u32>().ok()).flatten()
            })
            .collect();
        nums.sort_unstable();
        nums.dedup();
        let keys = &self.def.info_labels.episodes;
        let total = details
            .info
            .iter()
            .find(|(l, _)| keys.iter().any(|k| l.to_lowercase().starts_with(&k.to_lowercase())))
            .and_then(|(_, v)| RE_NUMBER.captures(v).and_then(|c| c[1].parse::<u32>().ok()))
            .unwrap_or(0);
        let max = nums.last().copied().unwrap_or(0).max(total);
        (1..=max).map(|n| Episode { number: n, ..Default::default() }).collect()
    }

    fn lang_label(&self, code: &Value) -> String {
        let key = match code {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => String::new(),
        };
        self.def.languages.get(&key).cloned().unwrap_or_else(|| key.to_uppercase())
    }

    pub fn server_name_from_url(&self, url: &str) -> String {
        let l = url.to_lowercase();
        if let Some((_, n)) = self.def.server_names.iter().find(|(k, _)| l.contains(&k.to_lowercase())) {
            return n.clone();
        }
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").split('.').next().unwrap_or(h).to_string()))
            .unwrap_or_else(|| "Servidor".into())
    }

    pub fn parse_episode_page(&self, html: &str, slug: &str, episode: u32) -> EpisodeServers {
        let mut servers: Vec<Server> = Vec::new();
        let b64 = base64::engine::general_purpose::STANDARD;

        if let Some(cap) = self.c.servers_json.captures(html) {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(cap.get(1).map(|m| m.as_str()).unwrap_or("")) {
                for s in arr {
                    let Some(remote) = s.get("remote").and_then(Value::as_str) else { continue };
                    let url = b64
                        .decode(remote.trim())
                        .ok()
                        .and_then(|b| String::from_utf8(b).ok())
                        .unwrap_or_else(|| remote.to_string());
                    if !url.starts_with("http") {
                        continue;
                    }
                    let name = s.get("server").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| self.server_name_from_url(&url));
                    let lang = s.get("lang").map(|l| self.lang_label(l)).unwrap_or_default();
                    servers.push(Server { name, lang, url });
                }
            }
        }

        let default_lang = self.def.languages.get("1").cloned().unwrap_or_else(|| "JAP".into());
        for cap in self.c.video_iframe.captures_iter(html) {
            let Some(m) = cap.get(1) else { continue };
            let url = absolutize(&m.as_str().replace("\\/", "/"), self.base());
            if !servers.iter().any(|s| s.url == url) {
                servers.insert(0, Server { name: self.server_name_from_url(&url), lang: default_lang.clone(), url });
            }
        }

        let doc = Html::parse_document(html);
        for f in doc.select(&self.c.player_iframe) {
            let src = f.value().attr("src").unwrap_or_default();
            let l = src.to_lowercase();
            if self.def.own_player_markers.iter().any(|m| l.contains(&m.to_lowercase())) {
                let url = absolutize(src, self.base());
                if !servers.iter().any(|s| s.url == url) {
                    servers.insert(0, Server { name: self.server_name_from_url(&url), lang: default_lang.clone(), url });
                }
            }
        }

        let title = doc.select(&self.c.episode_title).map(text_of).find(|t| !t.is_empty());
        let link_to = |n: u32| {
            doc.select(&SEL_A).any(|a| {
                a.value()
                    .attr("href")
                    .map(|h| {
                        let s = path_segments(h);
                        s.len() == 2 && s[0] == slug && s[1] == n.to_string()
                    })
                    .unwrap_or(false)
            })
        };

        EpisodeServers { slug: slug.to_string(), episode, title, has_next: link_to(episode + 1), has_prev: episode > 1, servers }
    }

    /// Ordena según `server_priority` de la definición.
    pub fn sort_servers(&self, mut servers: Vec<Server>) -> Vec<Server> {
        let prio = &self.def.server_priority;
        servers.sort_by_key(|s| {
            let n = s.name.to_lowercase();
            prio.iter().position(|o| n.contains(&o.to_lowercase())).unwrap_or(usize::MAX)
        });
        servers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Parser {
        Parser::new(ScraperDef::embedded()).unwrap()
    }

    #[test]
    fn directory_json() {
        let html = r#"<script>
        var animes = {"current_page":1,"data":[{"id":1,"slug":"one-piece","title":"One Piece","image":"https://cdn.jkdesu.com/assets/images/animes/image/one-piece.jpg","synopsis":"Piratas","type":"Serie","estado":"1","url":"https://jkanime.net/one-piece/"}],"next_page_url":"https://jkanime.net/directorio?p=2"};
        var x = 1;
        </script>"#;
        let pg = p().parse_directory(html);
        assert_eq!(pg.items.len(), 1);
        assert_eq!(pg.items[0].slug, "one-piece");
        assert_eq!(pg.items[0].status.as_deref(), Some("En emisión"));
        assert!(pg.has_next);
    }

    #[test]
    fn search_items() {
        let html = r#"<div class="anime__item"><a href="https://jkanime.net/naruto/"><div class="anime__item__pic set-bg" data-setbg="https://cdn/naruto.jpg"></div></a>
        <div class="anime__item__text"><ul><li>Serie</li></ul><h5><a href="https://jkanime.net/naruto/">Naruto</a></h5></div></div>"#;
        let pg = p().parse_search(html, 1);
        assert_eq!(pg.items.len(), 1);
        assert_eq!(pg.items[0].title, "Naruto");
        assert_eq!(pg.items[0].image.as_deref(), Some("https://cdn/naruto.jpg"));
    }

    #[test]
    fn generic_cards() {
        let html = r#"<div><a href="/bleach/"><img src="https://cdn/b.jpg" alt="Bleach"></a></div><a href="/directorio/">dir</a>"#;
        let doc = Html::parse_document(html);
        let c = p().generic_anime_cards(&doc);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].title, "Bleach");
    }

    #[test]
    fn latest_sorted_by_date() {
        let html = r#"<div class="hero"><a href="/viejo/3">Ver ahora</a><a href="/kanata-kara/12">Ver ahora</a></div>
        <h4>Programación</h4>
        <div id="animes"><a href="https://jkanime.net/kanata-kara/12/"><h5>Kanata kara</h5> Ep 12 Hoy</a>
        <a href="https://jkanime.net/tank-chair/12/"><h5>Tank Chair</h5> Ep 12 Ayer</a>
        <a href="https://jkanime.net/ao/11/"><h5>Ao</h5> Ep 11 Viernes 18</a></div>
        <div id="donghuas"><a href="https://jkanime.net/dong/50/"><h5>Dong</h5> Ep 50 Hoy</a></div>"#;
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let l = p().parse_latest_episodes_at(html, today);
        let order: Vec<&str> = l.iter().map(|c| c.slug.as_str()).collect();
        assert_eq!(order, ["kanata-kara", "tank-chair", "ao", "viejo"]);
        assert_eq!(days_ago("Ep 11 Viernes 18", today), Some(2));
    }

    #[test]
    fn latest() {
        let html = r#"<div class="card"><a href="https://jkanime.net/dandadan/12/"><img src="https://cdn/d.jpg" alt="Dandadan"><h5>Dandadan</h5></a></div>
        <a href="/directorio/2/">x</a>"#;
        let l = p().parse_latest_episodes(html);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].slug, "dandadan");
        assert_eq!(l[0].episode, Some(12));
        assert_eq!(l[0].title, "Dandadan");
    }

    #[test]
    fn episode_servers() {
        let remote = base64::engine::general_purpose::STANDARD.encode("https://streamwish.to/e/abc");
        let html = format!(
            r#"<script>var video = []; video[1] = '<iframe class="player_conte" src="https://jkanime.net/jkplayer/um?e=xyz" width="640"></iframe>';
            var servers = [{{"remote":"{remote}","server":"Streamwish","lang":1}}];</script>
            <a href="https://jkanime.net/foo/3/">sig</a>"#
        );
        let e = p().parse_episode_page(&html, "foo", 2);
        assert_eq!(e.servers.len(), 2);
        assert!(e.servers.iter().any(|s| s.url == "https://streamwish.to/e/abc" && s.lang == "JAP"));
        assert!(e.has_next);
    }

    #[test]
    fn details_basic() {
        let html = r#"<div class="anime_info"><img data-src="https://cdn/x.jpg"><h3>Mi Anime</h3>
        <p class="scroll">Una sinopsis suficientemente larga para pasar el filtro.</p></div>
        <ul><li><span>Tipo:</span> Serie</li><li><span>Generos:</span><a>Acción</a>, <a>Comedia</a></li>
        <li><span>Estado:</span> En emision</li><li><span>Episodios:</span> 12</li></ul>"#;
        let parser = p();
        let d = parser.parse_details(html, "mi-anime");
        assert_eq!(d.title, "Mi Anime");
        assert_eq!(d.image.as_deref(), Some("https://cdn/x.jpg"));
        assert_eq!(d.genres, vec!["Acción", "Comedia"]);
        assert_eq!(d.kind.as_deref(), Some("Serie"));
        assert_eq!(d.status.as_deref(), Some("En emisión"));
        assert_eq!(parser.fallback_episodes(html, &d).len(), 12);
    }
}
