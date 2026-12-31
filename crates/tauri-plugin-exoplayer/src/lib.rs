//! Reproductor nativo de Android (ExoPlayer / Media3) para Ani.
//!
//! En Android TV el reproductor de la WebView se corta con vídeos grandes;
//! ExoPlayer gestiona su propio colchón, el mando y la decodificación por hardware.
//! En el resto de plataformas el plugin no hace nada.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::Runtime;
#[cfg(target_os = "android")]
use tauri::Manager;

#[derive(Debug, Clone, Serialize, Default)]
pub struct PlayArgs {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub title: String,
    pub subtitle: String,
    /// Segundos desde los que empezar.
    pub start: f64,
    /// "hls" o "mp4".
    pub kind: String,
    /// Intro y resumen (segundos) para el botón de saltar; fin < 0 = hasta el final.
    pub intro_start: f64,
    pub intro_end: f64,
    pub recap_start: f64,
    pub recap_end: f64,
    pub has_next: bool,
    pub has_prev: bool,
    /// Puerto y clave del servidor local al que el reproductor avisa del progreso.
    pub progress_port: u16,
    pub progress_token: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct PlayResult {
    /// "back", "ended", "next", "prev" o "error".
    pub action: String,
    pub position: f64,
    pub duration: f64,
    #[serde(default)]
    pub message: Option<String>,
}

#[cfg(target_os = "android")]
pub struct ExoPlayer<R: Runtime>(tauri::plugin::PluginHandle<R>);

#[cfg(target_os = "android")]
impl<R: Runtime> ExoPlayer<R> {
    /// Abre el reproductor y espera a que se cierre (bloquea: usar en un hilo aparte).
    pub fn play(&self, args: PlayArgs) -> Result<PlayResult, String> {
        self.0.run_mobile_plugin("play", args).map_err(|e| e.to_string())
    }

    /// Abre el instalador de Android con el APK descargado.
    pub fn install_apk(&self, path: &str) -> Result<(), String> {
        self.0.run_mobile_plugin::<serde_json::Value>("installApk", serde_json::json!({ "path": path })).map(|_| ()).map_err(|e| e.to_string())
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("exoplayer")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            {
                let h = _api.register_android_plugin("com.manolo.ani.exoplayer", "ExoPlayerPlugin")?;
                _app.manage(ExoPlayer(h));
            }
            Ok(())
        })
        .build()
}
