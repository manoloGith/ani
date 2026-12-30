//! Scrapers de los servidores de vídeo (VOE, Streamwish, Filemoon…).
//! Nozomi (jkanime) va aparte, en `resolver`, porque necesita un POST encadenado.
//!
//! Igual que el de jkanime, cada servidor se describe en su propio archivo JSON
//! (`scraper/hosts/<nombre>.json`) que la app actualiza sola desde el
//! repositorio, sin recompilar. Un archivo es una lista de pasos sencillos:
//!
//! - `fetch`: descarga una página (GET o POST) y la guarda en una variable.
//! - `find`: busca una expresión regular y guarda los grupos en variables.
//! - `decode`: transforma una variable (base64, rot13, invertir, JSON, hex,
//!   AES-CBC…).
//! - `unpack`: desempaqueta scripts `eval(function(p,a,c,k,e,d)…)`.
//! - `set`: compone una variable a partir de otras.
//! - `try`: prueba varias alternativas y se queda con la primera que funciona.
//!
//! Las plantillas usan `{variable}`, `{rand:10}` (letras al azar) y `{now_ms}`.
//! Al final, `result` dice la URL del vídeo, su tipo y las cabeceras.

use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::USER_AGENT;
use crate::models::{Stream, StreamKind};

/// Archivos incluidos en la app (los de `scraper/hosts`).
pub const EMBEDDED: &[(&str, &str)] = &[
    ("jkanime", include_str!("../../../scraper/hosts/jkanime.json")),
    ("voe", include_str!("../../../scraper/hosts/voe.json")),
    ("streamwish", include_str!("../../../scraper/hosts/streamwish.json")),
    ("vidhide", include_str!("../../../scraper/hosts/vidhide.json")),
    ("mp4upload", include_str!("../../../scraper/hosts/mp4upload.json")),
    ("streamtape", include_str!("../../../scraper/hosts/streamtape.json")),
    ("doodstream", include_str!("../../../scraper/hosts/doodstream.json")),
    ("mixdrop", include_str!("../../../scraper/hosts/mixdrop.json")),
    ("okru", include_str!("../../../scraper/hosts/okru.json")),
    ("mediafire", include_str!("../../../scraper/hosts/mediafire.json")),
];

/// Índice con la versión de cada archivo (para actualizar sólo lo que cambió).
pub const EMBEDDED_INDEX: &str = include_str!("../../../scraper/hosts/index.json");
pub const DEFAULT_INDEX_URL: &str = "https://raw.githubusercontent.com/manoloGith/ani/HEAD/scraper/hosts/index.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostDef {
    pub name: String,
    pub version: u32,
    /// Trozos del dominio que identifican al servidor (voe.sx, streamwish…).
    #[serde(default)]
    pub domains: Vec<String>,
    /// Trozos de la ruta que también deben aparecer (p. ej. «jkplayer»).
    #[serde(default)]
    pub paths: Vec<String>,
    /// Nombres con los que jkanime muestra el servidor (si el dominio es nuevo).
    #[serde(default)]
    pub names: Vec<String>,
    /// Cambios en la URL antes de empezar: [["/f/", "/e/"], …].
    #[serde(default)]
    pub rewrite: Vec<(String, String)>,
    pub steps: Vec<Op>,
    pub result: ResultDef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Op {
    Fetch {
        #[serde(default = "d_url")]
        url: String,
        #[serde(default)]
        method: Option<String>,
        #[serde(default)]
        referer: Option<String>,
        #[serde(default)]
        headers: HashMap<String, String>,
        #[serde(default)]
        form: Option<HashMap<String, String>>,
        #[serde(default = "d_page")]
        into: String,
        /// Cabeceras de la respuesta que se guardan como `{into}_h_<nombre>`.
        #[serde(default)]
        save_headers: Vec<String>,
    },
    Find {
        regex: String,
        #[serde(default = "d_page")]
        from: String,
        /// Nombres para los grupos 1, 2, 3…
        into: Vec<String>,
    },
    Decode {
        var: String,
        steps: Vec<String>,
        #[serde(default)]
        into: Option<String>,
    },
    Unpack {
        #[serde(default = "d_page")]
        var: String,
    },
    Set {
        var: String,
        value: String,
    },
    Try {
        alternatives: Vec<Vec<Op>>,
        /// Si ninguna funciona, se sigue igualmente (paso opcional).
        #[serde(default)]
        optional: bool,
    },
}

fn d_url() -> String {
    "{url}".into()
}
fn d_page() -> String {
    "page".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultDef {
    pub url: String,
    /// "auto", "hls" o "mp4".
    #[serde(default)]
    pub kind: Option<String>,
    /// Referer para reproducir (por defecto, el origen de la página).
    #[serde(default)]
    pub referer: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

impl HostDef {
    pub fn parse(text: &str) -> Result<Self> {
        let d: HostDef = serde_json::from_str(text).context("scraper de servidor inválido")?;
        d.validate()?;
        Ok(d)
    }

    fn validate(&self) -> Result<()> {
        fn check(ops: &[Op]) -> Result<()> {
            for op in ops {
                match op {
                    Op::Find { regex, .. } => {
                        Regex::new(regex).with_context(|| format!("expresión inválida: {regex}"))?;
                    }
                    Op::Try { alternatives, .. } => {
                        for a in alternatives {
                            check(a)?;
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        check(&self.steps)
    }

    /// ¿Es de este servidor la URL?
    pub fn matches(&self, url: &str) -> bool {
        let Ok(u) = url::Url::parse(url) else { return false };
        let host = u.host_str().unwrap_or("").to_lowercase();
        let path = u.path().to_lowercase();
        self.domains.iter().any(|d| host.contains(&d.to_lowercase())) && (self.paths.is_empty() || self.paths.iter().any(|p| path.contains(&p.to_lowercase())))
    }
}

/// Definiciones incluidas en la app.
pub fn embedded() -> Vec<HostDef> {
    EMBEDDED.iter().filter_map(|(n, t)| HostDef::parse(t).map_err(|e| tracing::error!("scraper {n}: {e:#}")).ok()).collect()
}

/// Versiones del índice: nombre → versión.
pub fn parse_index(text: &str) -> Result<HashMap<String, u32>> {
    let v: Value = serde_json::from_str(text)?;
    let hosts = v.get("hosts").and_then(Value::as_object).ok_or_else(|| anyhow!("índice sin «hosts»"))?;
    Ok(hosts.iter().filter_map(|(k, v)| Some((k.clone(), v.as_u64()? as u32))).collect())
}

/// Combina las incluidas con las descargadas (gana la versión más alta).
pub fn merge(base: Vec<HostDef>, extra: Vec<HostDef>) -> Vec<HostDef> {
    let mut out = base;
    for d in extra {
        match out.iter_mut().find(|x| x.name == d.name) {
            // Igual versión también: así vale editar el archivo a mano.
            Some(x) if d.version >= x.version => *x = d,
            Some(_) => {}
            None => out.push(d),
        }
    }
    out
}

/// Scraper para la URL; si el dominio no es conocido, por el nombre del servidor.
pub fn find<'a>(defs: &'a [HostDef], url: &str) -> Option<&'a HostDef> {
    find_for(defs, url, None)
}

pub fn find_for<'a>(defs: &'a [HostDef], url: &str, server: Option<&str>) -> Option<&'a HostDef> {
    defs.iter().find(|d| d.matches(url)).or_else(|| {
        let n = server?.trim().to_lowercase();
        if n.is_empty() {
            return None;
        }
        defs.iter().find(|d| d.names.iter().any(|x| n.contains(&x.to_lowercase())))
    })
}

// ====================================================================== motor

type Vars = HashMap<String, String>;

static RE_TPL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([a-z0-9_]+)(?::(\d+))?\}").unwrap());

fn fill(t: &str, vars: &Vars) -> String {
    RE_TPL
        .replace_all(t, |c: &regex::Captures| match &c[1] {
            "rand" => {
                let n: usize = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(10);
                const CH: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
                (0..n).map(|_| CH[rand::random_range(0..CH.len())] as char).collect::<String>()
            }
            "now_ms" => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0).to_string(),
            k => vars.get(k).cloned().unwrap_or_default(),
        })
        .into_owned()
}

fn origin_of(url: &str) -> String {
    url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default()
}

fn html_unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&#34;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn b64(s: &str) -> Result<String> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let e = base64::engine::general_purpose::STANDARD;
    let bytes = e
        .decode(clean.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.trim_end_matches('=').as_bytes()))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(clean.trim_end_matches('=').as_bytes()))
        .context("base64 inválido")?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn unhex(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        bail!("hexadecimal impar");
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).context("hexadecimal inválido")).collect()
}

fn aes_cbc(encrypt: bool, key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
    if iv.len() != 16 {
        bail!("el IV debe tener 16 bytes");
    }
    macro_rules! run {
        ($aes:ty) => {{
            if encrypt {
                Ok(cbc::Encryptor::<$aes>::new_from_slices(key, iv).map_err(|e| anyhow!("{e}"))?.encrypt_padded_vec_mut::<Pkcs7>(data))
            } else {
                cbc::Decryptor::<$aes>::new_from_slices(key, iv).map_err(|e| anyhow!("{e}"))?.decrypt_padded_vec_mut::<Pkcs7>(data).map_err(|_| anyhow!("no se pudo descifrar"))
            }
        }};
    }
    match key.len() {
        16 => run!(aes::Aes128),
        24 => run!(aes::Aes192),
        32 => run!(aes::Aes256),
        n => bail!("clave AES de {n} bytes"),
    }
}

/// Aplica un paso de `decode`.
pub fn transform(v: &str, step: &str, vars: &Vars) -> Result<String> {
    let (name, arg) = step.split_once(':').map(|(a, b)| (a, Some(fill(b, vars)))).unwrap_or((step, None));
    Ok(match name {
        "base64" => b64(v)?,
        "rot13" => v
            .chars()
            .map(|c| match c {
                'a'..='z' => (((c as u8 - b'a' + 13) % 26) + b'a') as char,
                'A'..='Z' => (((c as u8 - b'A' + 13) % 26) + b'A') as char,
                _ => c,
            })
            .collect(),
        "reverse" => v.chars().rev().collect(),
        // Desplaza cada carácter N posiciones (p. ej. shift:-3).
        "shift" => {
            let n: i32 = arg.as_deref().unwrap_or("0").parse().context("shift sin número")?;
            v.chars().map(|c| char::from_u32((c as i32 + n).max(0) as u32).unwrap_or(c)).collect()
        }
        // Quita trozos separados por comas: strip:@$,^^,~@
        "strip" => {
            let mut s = v.to_string();
            for p in arg.as_deref().unwrap_or("").split(',').filter(|p| !p.is_empty()) {
                s = s.replace(p, "");
            }
            s
        }
        // strip_js:['@$','^^',…] → quita cada trozo de una lista JS (la de VOE
        // cambia y viene en su propio script).
        "strip_js" => {
            static RE_ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"'((?:\\.|[^'\\])*)'|"((?:\\.|[^"\\])*)""#).unwrap());
            let list = arg.unwrap_or_default();
            let mut s = v.to_string();
            let mut n = 0;
            for c in RE_ITEM.captures_iter(&list) {
                let item = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
                let item = item.replace("\\'", "'").replace("\\\"", "\"").replace("\\\\", "\\");
                if !item.is_empty() {
                    s = s.replace(&item, "");
                    n += 1;
                }
            }
            if n == 0 {
                bail!("strip_js sin elementos");
            }
            s
        }
        // replace:de=>a
        "replace" => {
            let a = arg.unwrap_or_default();
            let (from, to) = a.split_once("=>").ok_or_else(|| anyhow!("replace necesita «de=>a»"))?;
            v.replace(from, to)
        }
        "substring" => {
            let n: usize = arg.as_deref().unwrap_or("0").parse().context("substring sin número")?;
            v.chars().skip(n).collect()
        }
        "prefix" => format!("{}{v}", arg.unwrap_or_default()),
        "suffix" => format!("{v}{}", arg.unwrap_or_default()),
        "html_unescape" => html_unescape(v),
        "unescape_slashes" => v.replace("\\/", "/"),
        "urldecode" => percent_encoding::percent_decode_str(v).decode_utf8_lossy().into_owned(),
        // URL absoluta respecto a la página actual («//x» o «/x»).
        "absolute" => {
            let base = vars.get("page_url").cloned().unwrap_or_default();
            if v.starts_with("//") {
                format!("https:{v}")
            } else {
                url::Url::parse(&base).and_then(|b| b.join(v)).map(|u| u.to_string()).unwrap_or_else(|_| v.to_string())
            }
        }
        // json:/ruta → valor en esa ruta (si es texto JSON se vuelve a leer).
        "json" => {
            let mut val: Value = serde_json::from_str(v.trim()).context("JSON inválido")?;
            if let Some(p) = arg.as_deref().filter(|p| !p.is_empty()) {
                val = val.pointer(p).cloned().ok_or_else(|| anyhow!("JSON sin «{p}»"))?;
            }
            match val {
                Value::String(s) => s,
                other => other.to_string(),
            }
        }
        "hex" => v.bytes().map(|b| format!("{b:02x}")).collect(),
        "unhex" => String::from_utf8_lossy(&unhex(v)?).into_owned(),
        "take" => v.chars().take(arg.as_deref().unwrap_or("0").parse().context("take sin número")?).collect(),
        // padend:32:0 → rellena por la derecha hasta 32 caracteres con «0».
        "padend" => {
            let a = arg.unwrap_or_default();
            let (n, c) = a.split_once(':').unwrap_or((&a, " "));
            let n: usize = n.parse().context("padend sin número")?;
            let c = c.chars().next().unwrap_or(' ');
            let mut s = v.to_string();
            while s.chars().count() < n {
                s.push(c);
            }
            s
        }
        // AES-128/256-CBC con PKCS7. Clave e IV en hexadecimal: aes_cbc_encrypt:CLAVE:IV
        // (texto → hex) y aes_cbc_decrypt:CLAVE:IV (hex → texto).
        "aes_cbc_encrypt" | "aes_cbc_decrypt" => {
            let a = arg.unwrap_or_default();
            let (k, iv) = a.split_once(':').ok_or_else(|| anyhow!("{name} necesita CLAVE:IV"))?;
            let (k, iv) = (unhex(k)?, unhex(iv)?);
            if name == "aes_cbc_encrypt" {
                aes_cbc(true, &k, &iv, v.as_bytes())?.iter().map(|b| format!("{b:02x}")).collect()
            } else {
                String::from_utf8_lossy(&aes_cbc(false, &k, &iv, &unhex(v.trim())?)?).into_owned()
            }
        }
        other => bail!("paso de decodificación desconocido: {other}"),
    })
}

fn run<'a>(client: &'a reqwest::Client, ops: &'a [Op], vars: &'a mut Vars) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        for op in ops {
            match op {
                Op::Fetch { url, method, referer, headers, form, into, save_headers } => {
                    let u = fill(url, vars);
                    if !u.starts_with("http") {
                        bail!("URL no válida para descargar: «{u}»");
                    }
                    let post = method.as_deref().map(|m| m.eq_ignore_ascii_case("post")).unwrap_or(false);
                    let mut req = if post { client.post(&u) } else { client.get(&u) };
                    let referer = referer.as_ref().map(|r| fill(r, vars)).or_else(|| vars.get("referer").cloned()).unwrap_or_default();
                    if !referer.is_empty() {
                        req = req.header("Referer", referer);
                    }
                    for (k, v) in headers {
                        req = req.header(k.as_str(), fill(v, vars));
                    }
                    if let Some(f) = form {
                        let f: Vec<(String, String)> = f.iter().map(|(k, v)| (k.clone(), fill(v, vars))).collect();
                        req = req.form(&f);
                    }
                    let resp = req.send().await.with_context(|| format!("no se pudo abrir {}", origin_of(&u)))?;
                    let status = resp.status();
                    let final_url = resp.url().to_string();
                    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
                    vars.insert(format!("{into}_type"), ctype.clone());
                    for h in save_headers {
                        let v = resp.headers().get(h.as_str()).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                        vars.insert(format!("{into}_h_{}", h.to_lowercase().replace('-', "_")), v);
                    }
                    // Si ya es el vídeo, no se descarga.
                    let body = if ctype.starts_with("video/") || ctype.contains("octet-stream") { String::new() } else { resp.text().await.unwrap_or_default() };
                    if !status.is_success() {
                        bail!("{} respondió {status}", origin_of(&final_url));
                    }
                    if into == "page" {
                        vars.insert("page_url".into(), final_url.clone());
                        vars.insert("origin".into(), origin_of(&final_url));
                        vars.insert("host".into(), url::Url::parse(&final_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default());
                    }
                    vars.insert(format!("{into}_url"), final_url);
                    vars.insert(into.clone(), body);
                }
                Op::Find { regex, from, into } => {
                    let re = Regex::new(regex)?;
                    let text = vars.get(from).cloned().unwrap_or_default();
                    let cap = re.captures(&text).ok_or_else(|| anyhow!("no se encontró «{}»", short(regex)))?;
                    for (i, name) in into.iter().enumerate() {
                        let v = cap.get(i + 1).map(|m| m.as_str().to_string()).unwrap_or_default();
                        vars.insert(name.clone(), v);
                    }
                }
                Op::Decode { var, steps, into } => {
                    let mut v = vars.get(var).cloned().ok_or_else(|| anyhow!("variable «{var}» vacía"))?;
                    for s in steps {
                        v = transform(&v, s, vars).with_context(|| format!("{s} sobre «{var}»"))?;
                    }
                    vars.insert(into.clone().unwrap_or_else(|| var.clone()), v);
                }
                Op::Unpack { var } => {
                    let text = vars.get(var).cloned().unwrap_or_default();
                    let unpacked = crate::unpacker::unpack_all(&text);
                    if unpacked.is_empty() {
                        bail!("no hay scripts empaquetados");
                    }
                    vars.insert(var.clone(), format!("{text}\n{}", unpacked.join("\n")));
                }
                Op::Set { var, value } => {
                    let v = fill(value, vars);
                    vars.insert(var.clone(), v);
                }
                Op::Try { alternatives, optional } => {
                    let mut errors = Vec::new();
                    let mut ok = false;
                    for alt in alternatives {
                        let mut v2 = vars.clone();
                        match run(client, alt, &mut v2).await {
                            Ok(()) => {
                                *vars = v2;
                                ok = true;
                                break;
                            }
                            Err(e) => errors.push(format!("{e:#}")),
                        }
                    }
                    if !ok && !optional {
                        bail!("{}", errors.join(" / "));
                    }
                }
            }
        }
        Ok(())
    })
}

fn short(s: &str) -> String {
    if s.chars().count() > 40 { format!("{}…", s.chars().take(40).collect::<String>()) } else { s.to_string() }
}

/// Saca el vídeo de `url` con la definición del servidor.
pub async fn extract(client: &reqwest::Client, def: &HostDef, url: &str, referer: &str) -> Result<Stream> {
    let mut u = url.to_string();
    for (from, to) in &def.rewrite {
        u = u.replace(from.as_str(), to.as_str());
    }
    let mut vars: Vars = HashMap::new();
    vars.insert("url".into(), u.clone());
    vars.insert("referer".into(), referer.to_string());
    vars.insert("page_url".into(), u.clone());
    vars.insert("origin".into(), origin_of(&u));
    vars.insert("host".into(), url::Url::parse(&u).ok().and_then(|x| x.host_str().map(str::to_string)).unwrap_or_default());
    run(client, &def.steps, &mut vars).await.map_err(|e| anyhow!("{}: {e:#}", def.name))?;
    // Las URL sacadas del HTML pueden venir escapadas (&amp;).
    let video = html_unescape(&fill(&def.result.url, &vars).replace("\\/", "/"));
    let video = if video.starts_with("//") { format!("https:{video}") } else { video };
    if !video.starts_with("http") {
        bail!("{}: no se obtuvo la URL del vídeo", def.name);
    }
    let kind = match def.result.kind.as_deref() {
        Some("hls") => StreamKind::Hls,
        Some("mp4") => StreamKind::Mp4,
        _ => Stream::guess_kind(&video),
    };
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("User-Agent".into(), USER_AGENT.into());
    let referer = def.result.referer.as_ref().map(|r| fill(r, &vars)).unwrap_or_else(|| format!("{}/", vars.get("origin").cloned().unwrap_or_default()));
    if referer.len() > 1 {
        headers.insert("Origin".into(), origin_of(&referer));
        headers.insert("Referer".into(), referer);
    }
    for (k, v) in &def.result.headers {
        headers.insert(k.clone(), fill(v, &vars));
    }
    let s = Stream { url: video, kind, headers, via: format!("scraper {}", def.name), title: None };
    probe(client, &s).await.map_err(|e| anyhow!("{}: el enlace obtenido no sirve: {e:#}", def.name))?;
    Ok(s)
}

/// Comprueba que la URL es de verdad un vídeo o una lista HLS (y no una página).
/// Si el servidor tarda o no conecta no se descarta (puede ir lento sólo al
/// principio): sólo cuenta una respuesta que demuestre que no sirve.
pub async fn probe(client: &reqwest::Client, s: &Stream) -> Result<()> {
    let mut req = client.get(&s.url).timeout(std::time::Duration::from_secs(12));
    for (k, v) in &s.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if s.kind != StreamKind::Hls {
        req = req.header("Range", "bytes=0-65535");
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::info!("no se pudo comprobar {}: {e}", origin_of(&s.url));
            return Ok(());
        }
    };
    let status = resp.status();
    if !status.is_success() {
        bail!("responde {status}");
    }
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    if s.kind == StreamKind::Hls {
        let body = match resp.text().await {
            Ok(b) => b,
            Err(_) => return Ok(()),
        };
        if !body.trim_start().starts_with("#EXTM3U") {
            bail!("no es una lista HLS ({})", if ctype.is_empty() { "sin tipo".into() } else { ctype });
        }
    } else {
        if ctype.starts_with("text/html") || ctype.starts_with("application/json") {
            bail!("devuelve una página ({ctype}), no un vídeo");
        }
        let head = resp.bytes().await.unwrap_or_default();
        if !cfg!(target_os = "android") && is_hevc(&head) {
            bail!("el vídeo está en H.265 (HEVC) y el reproductor de Windows no lo admite");
        }
    }
    Ok(())
}

/// ¿Declara el MP4 vídeo H.265 en su cabecera?
pub fn is_hevc(head: &[u8]) -> bool {
    head.windows(4).any(|w| w == b"hvc1" || w == b"hev1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_parse_and_index_matches() {
        let defs = embedded();
        assert_eq!(defs.len(), EMBEDDED.len());
        let idx = parse_index(EMBEDDED_INDEX).unwrap();
        for (file, _) in EMBEDDED {
            let d = defs.iter().find(|d| d.name.to_lowercase().replace(['.', ' '], "") == *file).unwrap_or_else(|| panic!("{file}: el nombre no coincide"));
            assert_eq!(idx.get(*file), Some(&d.version), "{file}: versión distinta en index.json");
        }
    }

    #[test]
    fn matching() {
        let defs = embedded();
        let name = |u: &str| find(&defs, u).map(|d| d.name.clone());
        assert_eq!(name("https://voe.sx/e/abc").as_deref(), Some("VOE"));
        assert_eq!(name("https://streamwish.to/e/abc").as_deref(), Some("Streamwish"));
        assert_eq!(name("https://www.mp4upload.com/embed-abc.html").as_deref(), Some("Mp4upload"));
        assert_eq!(name("https://jkanime.net/jkplayer/um?e=abc").as_deref(), Some("jkanime"));
        assert_eq!(find_for(&defs, "https://hgcloud.to/e/x", Some("Streamwish")).map(|d| d.name.as_str()), Some("Streamwish"));
        assert_eq!(name("https://jkanime.net/dandadan/1/"), None);
        assert_eq!(name("https://ok.ru/videoembed/123").as_deref(), Some("Ok.ru"));
        assert_eq!(name("https://mega.nz/embed/abc"), None);
    }

    #[test]
    fn hevc() {
        assert!(is_hevc(b"....ftypisom....moov....stsd....hvc1...."));
        assert!(!is_hevc(b"....ftypisom....moov....stsd....avc1...."));
    }

    #[test]
    fn transforms() {
        let v = Vars::new();
        assert_eq!(transform("uryyb", "rot13", &v).unwrap(), "hello");
        assert_eq!(transform("abc", "reverse", &v).unwrap(), "cba");
        assert_eq!(transform("dhk", "shift:-3", &v).unwrap(), "aeh");
        assert_eq!(transform("a@$b^^c", "strip:@$,^^", &v).unwrap(), "abc");
        assert_eq!(transform("aGk=", "base64", &v).unwrap(), "hi");
        assert_eq!(transform(r#"{"a":{"b":"x"}}"#, "json:/a/b", &v).unwrap(), "x");
        assert_eq!(transform("xyzabc", "substring:3", &v).unwrap(), "abc");
        assert_eq!(transform("/f/1", "replace:/f/=>/e/", &v).unwrap(), "/e/1");
        assert_eq!(transform("ab", "hex", &v).unwrap(), "6162");
        assert_eq!(transform("ab", "padend:4:0", &v).unwrap(), "ab00");
        let k = "1d54a1d53c1d56e1d6811d53c1d6831d";
        let iv = "000102030405060708090a0b0c0d0e0f";
        let enc = transform("slug123", &format!("aes_cbc_encrypt:{k}:{iv}"), &v).unwrap();
        assert_eq!(transform(&enc, &format!("aes_cbc_decrypt:{k}:{iv}"), &v).unwrap(), "slug123");
    }

    #[test]
    fn strip_js() {
        let mut v = Vars::new();
        v.insert("lut".into(), "['@$','^^','~@','%?','*~','!!','#&']".into());
        assert_eq!(transform("a@$b^^c#&d", "strip_js:{lut}", &v).unwrap(), "abcd");
    }

    /// VOE: la cadena de decodificación actual (rot13, limpiar, base64, -3, invertir, base64, JSON).
    #[test]
    fn voe_chain() {
        let original = r#"{"source":"https://cdn.voe/x/master.m3u8"}"#;
        let e = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let shifted: String = e(original).chars().rev().map(|c| char::from_u32(c as u32 + 3).unwrap()).collect();
        let mut s = e(&shifted);
        s.insert_str(4, "@$");
        let encoded = transform(&s, "rot13", &Vars::new()).unwrap();
        let page = format!(r#"<script type="application/json">["{encoded}"]</script>"#);
        let def = embedded().into_iter().find(|d| d.name == "VOE").unwrap();
        // Sólo los pasos de decodificación, sin red.
        let mut vars = Vars::new();
        vars.insert("page".into(), page);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let client = reqwest::Client::new();
        let steps: Vec<Op> = def.steps.clone().into_iter().filter(|o| !matches!(o, Op::Fetch { .. })).collect();
        rt.block_on(run(&client, &steps, &mut vars)).unwrap();
        assert_eq!(fill(&def.result.url, &vars), "https://cdn.voe/x/master.m3u8");

        // Variante actual: la lista de trozos a quitar viene en el script de la página.
        let mut s = e(&shifted);
        s.insert_str(6, "&%");
        let encoded = transform(&s, "rot13", &Vars::new()).unwrap();
        let page = format!(r#"<script type="application/json">["{encoded}"]</script><script src="/js/x.js"></script>"#);
        let Op::Try { alternatives, .. } = def.steps.last().unwrap() else { panic!() };
        let alt: Vec<Op> = alternatives[0].iter().filter(|o| !matches!(o, Op::Fetch { .. })).cloned().collect();
        let mut vars = Vars::new();
        vars.insert("page".into(), page);
        vars.insert("page_url".into(), "https://voe.sx/e/abc".into());
        vars.insert("jsfile".into(), "var a=['&%','@$','^^'];".into());
        rt.block_on(run(&client, &alt, &mut vars)).unwrap();
        assert_eq!(vars["js_url"], "https://voe.sx/js/x.js");
        assert_eq!(vars["video"], "https://cdn.voe/x/master.m3u8");
    }
}
