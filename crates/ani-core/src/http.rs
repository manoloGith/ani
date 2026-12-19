use std::time::Duration;

pub type Client = reqwest::Client;

pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Cliente HTTP compartido con almacén de cookies (jkanime usa sesión + CSRF).
pub fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .cookie_store(true)
        .gzip(true)
        .brotli(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(40))
        .build()
        .expect("no se pudo crear el cliente HTTP")
}

/// Cliente sin timeout global, para streaming de vídeo a través del proxy.
pub fn build_stream_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        // Sin descompresión: los rangos de bytes deben llegar tal cual al reproductor.
        .no_gzip()
        .no_brotli()
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(90))
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("no se pudo crear el cliente HTTP de streaming")
}
