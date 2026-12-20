//! Descarga anticipada de vídeos MP4 a disco con varias conexiones a la vez.
//!
//! El reproductor de la WebView pide el vídeo con una sola conexión y, si el
//! servidor entrega los datos a trompicones, se queda sin colchón aunque la
//! línea sea rápida. Aquí el archivo se baja por trozos con varias conexiones
//! en paralelo (empezando por donde está viendo el usuario) a un fichero
//! temporal, y el proxy local sirve los rangos desde ese fichero en cuanto
//! cada trozo está disponible. Los saltos reordenan la descarga.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use bytes::Bytes;
use futures_util::StreamExt;
use tokio::sync::Notify;

/// Tamaño de cada trozo.
pub const PIECE: u64 = 2 * 1024 * 1024;
/// Conexiones simultáneas.
const WORKERS: usize = 6;
/// Hasta dónde se adelanta la descarga respecto a lo que se está viendo.
const MAX_AHEAD: u64 = 600 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum P {
    Missing,
    Busy,
    Done,
}

pub struct Download {
    pub url: String,
    pub total: u64,
    pub content_type: String,
    headers: HashMap<String, String>,
    file: PathBuf,
    pieces: Mutex<Vec<P>>,
    notify: Notify,
    /// Trozo a partir del cual se prioriza la descarga si no hay lectores.
    want: AtomicU64,
    /// Posición (trozo) de cada lectura abierta. El reproductor suele leer en
    /// varias zonas a la vez (p. ej. MP4 con audio y vídeo poco intercalados):
    /// todas avanzan en paralelo en vez de quitarse la prioridad unas a otras.
    readers: Mutex<HashMap<u64, usize>>,
    next_reader: AtomicU64,
    stop: AtomicBool,
    /// Todos los trabajadores se rindieron: lo que falte se pide al leerlo.
    pub failed: AtomicBool,
    workers: std::sync::atomic::AtomicUsize,
    client: reqwest::Client,
}

impl Download {
    /// Comprueba que el servidor admite rangos, crea el fichero y arranca los trabajadores.
    pub async fn start(client: reqwest::Client, url: &str, headers: HashMap<String, String>, dir: &Path) -> Result<Arc<Self>> {
        let mut req = client.get(url).header("Range", "bytes=0-0");
        for (k, v) in &headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await?;
        if resp.status().as_u16() != 206 {
            bail!("el servidor no admite rangos ({})", resp.status());
        }
        let total = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .and_then(|t| t.parse::<u64>().ok())
            .ok_or_else(|| anyhow!("tamaño desconocido"))?;
        let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("video/mp4").to_string();
        let content_type = if content_type.starts_with("video/") || content_type.starts_with("audio/") { content_type } else { "video/mp4".into() };
        let final_url = resp.url().to_string();
        drop(resp);

        tokio::fs::create_dir_all(dir).await?;
        // Sólo se conserva el vídeo actual.
        if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                let _ = tokio::fs::remove_file(e.path()).await;
            }
        }
        let file = dir.join(format!("v{}.part", rand::random::<u32>()));
        {
            let f = std::fs::File::create(&file)?;
            f.set_len(total)?;
        }
        let n = total.div_ceil(PIECE) as usize;
        let dl = Arc::new(Self {
            url: final_url,
            total,
            content_type,
            headers,
            file,
            pieces: Mutex::new(vec![P::Missing; n]),
            notify: Notify::new(),
            want: AtomicU64::new(0),
            readers: Mutex::new(HashMap::new()),
            next_reader: AtomicU64::new(1),
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            workers: std::sync::atomic::AtomicUsize::new(WORKERS),
            client: client.clone(),
        });
        for _ in 0..WORKERS {
            let (d, c) = (dl.clone(), client.clone());
            tokio::spawn(async move { d.worker(c).await });
        }
        tracing::info!("descarga anticipada: {} MB en {} trozos", total / 1_048_576, n);
        Ok(dl)
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        let _ = std::fs::remove_file(&self.file);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn next_piece(&self) -> Option<usize> {
        let mut p = self.pieces.lock().unwrap();
        let ahead = (MAX_AHEAD / PIECE) as usize;
        let mut starts: Vec<usize> = self.readers.lock().unwrap().values().copied().collect();
        if starts.is_empty() {
            starts.push(self.want.load(Ordering::SeqCst) as usize);
        }
        // El lector con menos colchón descargado delante va primero.
        let mut best: Option<(usize, usize)> = None; // (colchón, trozo)
        for st in starts {
            let end = p.len().min(st + ahead);
            if let Some(i) = (st..end).find(|&i| p[i] == P::Missing) {
                let ready = (st..i).take_while(|&j| p[j] == P::Done).count();
                if best.map(|(d, _)| ready < d).unwrap_or(true) {
                    best = Some((ready, i));
                }
            }
        }
        // Sin nada pendiente cerca de los lectores: se completa el resto del archivo.
        let idx = best.map(|(_, i)| i).or_else(|| p.iter().position(|x| *x == P::Missing))?;
        p[idx] = P::Busy;
        Some(idx)
    }

    async fn worker(self: Arc<Self>, client: reqwest::Client) {
        let mut errors = 0u32;
        while !self.is_stopped() {
            let Some(idx) = self.next_piece() else {
                // Nada que bajar cerca de la posición actual: se espera a un salto o a que avance.
                tokio::select! {
                    _ = self.notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
                if self.pieces.lock().unwrap().iter().all(|p| *p == P::Done) {
                    return;
                }
                continue;
            };
            match self.fetch_piece(&client, idx).await {
                Ok(()) => {
                    errors = 0;
                    self.pieces.lock().unwrap()[idx] = P::Done;
                    self.notify.notify_waiters();
                }
                Err(e) => {
                    self.pieces.lock().unwrap()[idx] = P::Missing;
                    errors += 1;
                    tracing::info!("trozo {idx} falló ({errors}): {e:#}");
                    // Este trabajador se retira (el servidor puede limitar las
                    // conexiones); los demás siguen. Si se retiran todos, lo que
                    // falte se descarga al leerlo.
                    if errors >= 6 {
                        if self.workers.fetch_sub(1, Ordering::SeqCst) == 1 {
                            self.failed.store(true, Ordering::SeqCst);
                        }
                        self.notify.notify_waiters();
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis((500u64 << errors).min(15_000))).await;
                }
            }
        }
    }

    async fn fetch_piece(&self, client: &reqwest::Client, idx: usize) -> Result<()> {
        let start = idx as u64 * PIECE;
        let end = (start + PIECE).min(self.total) - 1;
        let mut req = client.get(&self.url).header("Range", format!("bytes={start}-{end}")).timeout(Duration::from_secs(60));
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await?;
        if resp.status().as_u16() != 206 {
            bail!("respuesta {}", resp.status());
        }
        let mut buf = Vec::with_capacity((end - start + 1) as usize);
        let mut s = resp.bytes_stream();
        while let Some(c) = s.next().await {
            if self.is_stopped() {
                bail!("cancelado");
            }
            buf.extend_from_slice(&c?);
        }
        if buf.len() as u64 != end - start + 1 {
            bail!("trozo incompleto: {} de {}", buf.len(), end - start + 1);
        }
        let path = self.file.clone();
        tokio::task::spawn_blocking(move || write_at(&path, start, &buf)).await??;
        Ok(())
    }

    /// Lee `[pos, pos+len)` esperando a que esté descargado. Prioriza esa zona.
    async fn read(&self, pos: u64, len: u64) -> Result<Bytes> {
        let idx = (pos / PIECE) as usize;
        loop {
            if self.is_stopped() {
                bail!("descarga cancelada");
            }
            let state = self.pieces.lock().unwrap().get(idx).copied();
            match state {
                Some(P::Done) => break,
                None => bail!("fuera del archivo"),
                _ => {}
            }
            if self.failed.load(Ordering::SeqCst) && state == Some(P::Missing) {
                // Sin trabajadores: el trozo se pide aquí mismo (con reintentos).
                self.pieces.lock().unwrap()[idx] = P::Busy;
                let client = self.client.clone();
                let mut last = None;
                for attempt in 0..4u64 {
                    match self.fetch_piece(&client, idx).await {
                        Ok(()) => {
                            last = None;
                            break;
                        }
                        Err(e) => {
                            last = Some(e);
                            tokio::time::sleep(Duration::from_millis(700 * (attempt + 1))).await;
                        }
                    }
                }
                let mut p = self.pieces.lock().unwrap();
                if let Some(e) = last {
                    p[idx] = P::Missing;
                    bail!("la descarga falló: {e:#}");
                }
                p[idx] = P::Done;
                drop(p);
                self.notify.notify_waiters();
                break;
            }
            let n = self.notify.notified();
            if self.pieces.lock().unwrap()[idx] == P::Done {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(500), n).await;
        }
        let path = self.file.clone();
        let len = len.min((idx as u64 + 1) * PIECE - pos).min(self.total - pos);
        let data = tokio::task::spawn_blocking(move || read_at(&path, pos, len as usize)).await??;
        Ok(Bytes::from(data))
    }

    /// Mueve la prioridad de descarga a `pos` (al empezar a servir un rango).
    pub fn seek(&self, pos: u64) {
        self.want.store(pos / PIECE, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Porcentaje del archivo ya descargado.
    pub fn percent(&self) -> f64 {
        let p = self.pieces.lock().unwrap();
        if p.is_empty() {
            return 100.0;
        }
        p.iter().filter(|x| **x == P::Done).count() as f64 * 100.0 / p.len() as f64
    }

    /// Bytes descargados de forma contigua desde `pos`.
    pub fn ready_from(&self, pos: u64) -> u64 {
        let p = self.pieces.lock().unwrap();
        let mut i = (pos / PIECE) as usize;
        while i < p.len() && p[i] == P::Done {
            i += 1;
        }
        (i as u64 * PIECE).min(self.total).saturating_sub(pos)
    }

    /// Cuerpo de la respuesta para el rango `[start, end]`.
    pub fn body(self: &Arc<Self>, start: u64, end: u64) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> + Send + 'static {
        self.seek(start);
        let rid = self.next_reader.fetch_add(1, Ordering::SeqCst);
        self.readers.lock().unwrap().insert(rid, (start / PIECE) as usize);
        self.notify.notify_waiters();
        let guard = Arc::new(ReaderGuard { d: self.clone(), id: rid });
        futures_util::stream::unfold((start, guard), move |(pos, guard)| async move {
            if pos > end {
                return None;
            }
            let d = guard.d.clone();
            // La prioridad de esta lectura sigue a su posición.
            if pos % PIECE == 0 {
                d.readers.lock().unwrap().insert(guard.id, (pos / PIECE) as usize);
                d.notify.notify_waiters();
            }
            match d.read(pos, (end - pos + 1).min(256 * 1024)).await {
                Ok(b) => {
                    let next = pos + b.len() as u64;
                    Some((Ok(b), (next, guard)))
                }
                Err(e) => Some((Err(std::io::Error::other(e.to_string())), (end + 1, guard))),
            }
        })
    }
}

/// Quita la lectura de la lista de prioridades cuando el reproductor la cierra.
struct ReaderGuard {
    d: Arc<Download>,
    id: u64,
}

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        self.d.readers.lock().unwrap().remove(&self.id);
    }
}

#[cfg(unix)]
fn write_at(path: &Path, off: u64, buf: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    std::fs::OpenOptions::new().write(true).open(path)?.write_all_at(buf, off)
}

#[cfg(windows)]
fn write_at(path: &Path, mut off: u64, mut buf: &[u8]) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let f = std::fs::OpenOptions::new().write(true).open(path)?;
    while !buf.is_empty() {
        let n = f.seek_write(buf, off)?;
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(path: &Path, off: u64, len: usize) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let mut v = vec![0u8; len];
    std::fs::File::open(path)?.read_exact_at(&mut v, off)?;
    Ok(v)
}

#[cfg(windows)]
fn read_at(path: &Path, mut off: u64, len: usize) -> std::io::Result<Vec<u8>> {
    use std::os::windows::fs::FileExt;
    let f = std::fs::File::open(path)?;
    let mut v = vec![0u8; len];
    let mut done = 0;
    while done < len {
        let n = f.seek_read(&mut v[done..], off)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        done += n;
        off += n as u64;
    }
    Ok(v)
}
