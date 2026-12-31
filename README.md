# Ani

App tipo Netflix para ver anime de [jkanime](https://jkanime.net), escrita en Rust con [Tauri 2](https://tauri.app). Funciona en **Windows** (ratón, teclado y pantalla táctil, pensada también para Surface) y en **Android TV** (todo se maneja con el mando).

## Qué hace

- **Inicio estilo Netflix:** Últimos episodios, Seguir viendo (episodios nuevos sin ver de las series de Mi lista), Has empezado (series empezadas que no están en Mi lista), Mi lista, En emisión, Populares, Próximos estrenos y, con Trakt, tu calendario y las tendencias.
- **Fichas con temporadas:** cada episodio con captura, título, duración, sinopsis y progreso. Las entradas de jkanime de una misma serie se agrupan como temporadas, y las series con numeración continua (One Piece…) se reparten en sus temporadas oficiales.
- **Reproductor propio:** HLS y MP4, salto de ±10 s, siguiente episodio automático, selector de servidores y reanudación donde lo dejaste.
- **Trakt.tv:** vinculación con un código y un QR desde el móvil (sin escribir claves en la tele), scrobble mientras ves, historial, sincronización de vistos y calendario. Todo se guarda solo: las series se vinculan automáticamente, «Mi lista» y «Has empezado» se sincronizan en los dos sentidos con dos listas privadas de Trakt del mismo nombre (además de guardarse en local), y el reproductor nativo de Android TV guarda el progreso cada 15 segundos aunque se cierre la app.
- **Configurar desde el móvil:** en Ajustes aparece un QR que abre una página en tu red local para escribir las claves desde el teléfono.
- **Saltar intro y resumen:** con los tiempos de [AniSkip](https://aniskip.com) (anime, por id de MyAnimeList buscado con el título original) y, si no tiene el episodio, de [IntroDB](https://introdb.app), aparece «Saltar intro» / «Saltar resumen» (o se salta solo, si lo activas), y en los créditos se ofrece el siguiente episodio.
- **Vistos:** en la ficha, cada episodio tiene su botón de visto/no visto y una línea roja con lo que llevas visto.
- **Real-Debrid (opcional):** si lo activas, se prueban primero todos los servidores a través de Real-Debrid y después sin él. El reproductor indica en todo momento qué está probando y guarda un registro de los intentos (botón *Registro*).
- **Scraper actualizable:** URLs, selectores y regex de jkanime están en [`scraper/jkanime.json`](scraper/jkanime.json). Si la web cambia, se edita ese fichero y la app descarga la nueva versión sin reinstalar.
- **Scrapers de servidores de vídeo:** cada servidor (jkanime Desu/Magi, VOE, Streamwish, VidHide, Mp4upload, Streamtape, Doodstream, Mixdrop, Ok.ru, Mediafire) tiene su propio archivo en [`scraper/hosts/`](scraper/hosts). Son listas de pasos (descargar, buscar con regex, decodificar base64/rot13/JSON, desempaquetar…) que la app descarga cuando sube la versión en `scraper/hosts/index.json`. La lista se ve en *Ajustes → Servidores de vídeo soportados*. Filemoon se salta siempre (no se puede reproducir).
- **Servidores que mejor funcionan primero:** cada intento se apunta (aciertos, fallos y tiempo hasta empezar, con más peso lo reciente). Dentro del idioma preferido se prueban antes los que mejor van; un servidor que avisa de un límite (visionados, ancho de banda, 429) no cuenta como peor, sólo pasa al final 3 horas. Los fallos se guardan en `datos/registro/fallos-servidores.log` para mejorar los scrapers, y se ven en *Ajustes → Qué servidores funcionan mejor*.
- **Actualización de la app:** al abrirla (como mucho cada 6 horas) mira las versiones publicadas en GitHub, también las beta si así se elige en Ajustes, y ofrece instalar la nueva. En Android TV abre el instalador del sistema (la primera vez pide permitir «Instalar apps desconocidas»); en Windows cambia `Ani.exe` y reinicia. Las etiquetas con guion (`v0.2.1-beta.1`) se publican como prelanzamiento. Cada versión debe subir el número en `Cargo.toml` y `src-tauri/tauri.conf.json`, y el APK se firma con la clave fija guardada en los secretos `ANDROID_KEYSTORE_B64` y `ANDROID_KEYSTORE_PASSWORD`.

## Instalación

Las compilaciones salen de GitHub Actions (pestaña **Actions → Compilar Ani → Artifacts**, o en **Releases** al crear una etiqueta `v*`):

- `ani-windows-portable`: carpeta `Ani` con `Ani.exe` y la carpeta `datos` (con los scrapers en `datos/scraper`). Es portable: no se instala, y los ajustes, el progreso, los scrapers y la caché se guardan en `datos`, junto al ejecutable. Necesita WebView2, que ya viene en Windows 10 y 11.
- `ani-androidtv`: `ani-androidtv.apk`. Se instala en la TV con *Downloader*, *Send Files to TV* o `adb install ani-androidtv.apk`.

> **Trakt integrado:** crea una app en <https://trakt.tv/oauth/applications/new> (Redirect URI `urn:ietf:wg:oauth:2.0:oob`) y guarda su Client ID como secreto `TRAKT_CLIENT_ID` del repositorio (y `TRAKT_CLIENT_SECRET` si Trakt te da uno). Las compilaciones lo llevarán dentro y nadie tendrá que escribir claves. Sin ese secreto, el Client ID se pone una vez con *Configurar desde el móvil*.

> Para poder actualizar el APK sin desinstalar, crea en el repositorio los secretos `ANDROID_KEYSTORE_B64` (keystore en base64) y `ANDROID_KEYSTORE_PASSWORD`. Sin ellos, cada compilación se firma con una clave temporal.

## Configuración (Ajustes)

| Opción | Para qué |
| --- | --- |
| **Trakt** | Pulsa *Vincular con Trakt*, escanea el QR con el móvil y aprueba. El Client ID propio queda en *Opciones avanzadas*. |
| **Configurar desde el móvil** | Abre un QR con una página local (válida 10 minutos) para escribir desde el teléfono las claves de TMDB, Real-Debrid y Trakt. |
| **Clave de TMDB** | Gratis en <https://www.themoviedb.org/settings/api>. Añade capturas y sinopsis en español a los episodios. |
| **Real-Debrid** | Vincúlalo por QR o pega tu token de <https://real-debrid.com/apitoken>. |

## Cómo se obtiene el vídeo

1. Si Real-Debrid está activado: todos los servidores a través de Real-Debrid («Abriendo con Real-Debrid: servidor …»). Los archivos que la WebView no reproduce (mkv…) se piden en HLS transcodificado.
2. Después, sin Real-Debrid, con los scrapers propios de cada servidor (`scraper/hosts/*.json`; Nozomi de jkanime tiene extractor propio). El servidor se reconoce por el dominio o, si es nuevo, por el nombre que le da jkanime. Cada enlace se comprueba (que sea un vídeo o una lista HLS) antes de usarlo.
3. Si el scraper falla, un extractor genérico busca m3u8/mp4 en la página y en sus scripts empaquetados.
4. Si todo falla, se muestra el reproductor web del servidor.

El vídeo y las imágenes pasan por la propia app (protocolo interno `stream:`), que añade las cabeceras que exige cada servidor. Si eso falla, se prueba un proxy local en `127.0.0.1`. En Android TV el orden es el inverso.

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
- `src-tauri`: la app (comandos que usa la interfaz).
- `ui`: la interfaz.
- `scraper/jkanime.json`: definición del scraper.
- `scraper/hosts/*.json`: scrapers de los servidores de vídeo (y `index.json` con sus versiones).
