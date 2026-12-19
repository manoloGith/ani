# Ani

App tipo Netflix para ver anime de [jkanime](https://jkanime.net), escrita en Rust con [Tauri 2](https://tauri.app). Funciona en **Windows** (ratón, teclado y pantalla táctil, pensada también para Surface) y en **Android TV** (todo se maneja con el mando).

## Qué hace

- **Inicio estilo Netflix:** Seguir viendo, Últimos episodios, Mi lista, En emisión, Populares, Próximos estrenos y, con Trakt, tu calendario y las tendencias.
- **Fichas con temporadas:** cada episodio con captura, título, duración, sinopsis y progreso. Las entradas de jkanime de una misma serie se agrupan como temporadas, y las series con numeración continua (One Piece…) se reparten en sus temporadas oficiales.
- **Reproductor propio:** HLS y MP4, salto de ±10 s, siguiente episodio automático, selector de servidores y reanudación donde lo dejaste.
- **Trakt.tv:** vinculación con QR desde el móvil, scrobble mientras ves, historial, sincronización de vistos y calendario.
- **yt-dlp:** se instala y se actualiza solo (una vez al día) en Windows.
- **Real-Debrid (opcional):** si lo activas, se intenta primero con los servidores compatibles.
- **Scraper actualizable:** URLs, selectores y regex de jkanime están en [`scraper/jkanime.json`](scraper/jkanime.json). Si la web cambia, se edita ese fichero y la app descarga la nueva versión sin reinstalar.

## Instalación

Las compilaciones salen de GitHub Actions (pestaña **Actions → Compilar Ani → Artifacts**, o en **Releases** al crear una etiqueta `v*`):

- `ani-windows`: instalador `Ani_x.y.z_x64-setup.exe` y `ani-resolver.exe`.
- `ani-androidtv`: `ani-androidtv.apk`. Se instala en la TV con *Downloader*, *Send Files to TV* o `adb install ani-androidtv.apk`.

> Para poder actualizar el APK sin desinstalar, crea en el repositorio los secretos `ANDROID_KEYSTORE_B64` (keystore en base64) y `ANDROID_KEYSTORE_PASSWORD`. Sin ellos, cada compilación se firma con una clave temporal.

## Configuración (Ajustes)

| Opción | Para qué |
| --- | --- |
| **Trakt Client ID / Secret** | Crea una app en <https://trakt.tv/oauth/applications> (Redirect URI `urn:ietf:wg:oauth:2.0:oob`), copia las dos claves y pulsa *Vincular con Trakt*: escanea el QR con el móvil. |
| **Clave de TMDB** | Gratis en <https://www.themoviedb.org/settings/api>. Añade capturas y sinopsis en español a los episodios. |
| **Real-Debrid** | Vincúlalo por QR o pega tu token de <https://real-debrid.com/apitoken>. |
| **Resolutor remoto** | En Android TV no se puede ejecutar yt-dlp. Arranca `ani-resolver.exe` en tu PC (`ani-resolver --port 7878 --token SECRETO`) y pon `http://IP-DEL-PC:7878` en la TV. |

## Cómo se obtiene el vídeo

1. Real-Debrid, si está activado y el servidor es compatible.
2. Reproductores propios de jkanime: extractores internos.
3. Resto de servidores: yt-dlp (Windows) o el resolutor remoto (Android TV), y después extractores internos (StreamWish, Filemoon, Voe, Ok.ru, Mp4Upload…).
4. Si todo falla, se muestra el reproductor web del servidor.

El vídeo pasa por un pequeño proxy local (`127.0.0.1`) que añade las cabeceras que exige cada servidor.

## Desarrollo

```bash
npm ci
npx tauri dev                 # Windows / Linux
npx tauri android init        # una vez
python3 scripts/android_tv.py # adapta el manifiesto a Android TV
npx tauri android build --apk
cargo test -p ani-core
```

La interfaz (`ui/`) es HTML/JS sin compilación. Para probarla en un navegador normal, sirve la carpeta `ui/`: `dev-mock.js` simula el backend con datos de ejemplo (añade `?platform=android` para el modo TV).

Estructura:

- `crates/ani-core`: scraper, resolución de vídeo, proxy, Trakt, TMDB, Real-Debrid y almacenamiento.
- `crates/ani-resolver`: servidor HTTP con yt-dlp para Android TV.
- `src-tauri`: la app (comandos que usa la interfaz).
- `ui`: la interfaz.
- `scraper/jkanime.json`: definición del scraper.
