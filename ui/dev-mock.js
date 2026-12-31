// Backend simulado para probar la interfaz en un navegador normal (sin Tauri).
// En la app real `window.__TAURI__` ya existe y este fichero no hace nada.
(function () {
  if (window.__TAURI__) return;
  const COLORS = ['#7b2ff7', '#f107a3', '#0ea5e9', '#22c55e', '#f59e0b', '#ef4444', '#14b8a6', '#6366f1', '#e11d48', '#84cc16'];
  const NAMES = ['Dandadan', 'Frieren', 'Solo Leveling', 'One Piece', 'Kaiju No. 8', 'Spy x Family', 'Blue Lock', 'Jujutsu Kaisen', 'Oshi no Ko', 'Chainsaw Man',
    'Mushoku Tensei', 'Vinland Saga', 'Bocchi the Rock', 'Dr. Stone', 'Mob Psycho 100', 'Haikyuu', 'Made in Abyss', 'Re:Zero', 'Demon Slayer', 'Attack on Titan'];
  const poster = (t, i) => 'data:image/svg+xml,' + encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="400" height="600"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${COLORS[i % 10]}"/><stop offset="1" stop-color="#111"/></linearGradient></defs><rect width="400" height="600" fill="url(#g)"/><circle cx="300" cy="140" r="90" fill="rgba(255,255,255,.15)"/><text x="30" y="520" font-family="Arial" font-weight="bold" font-size="40" fill="#fff">${t}</text></svg>`);
  const slug = (t) => t.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
  const card = (t, i, extra = {}) => ({ slug: slug(t), title: t, image: poster(t, i), synopsis: `${t}: una historia llena de acción, amistad y giros inesperados. Sinopsis de ejemplo para ver cómo queda el texto en la portada y en la ficha.`, kind: 'Serie', status: i % 3 ? 'En emisión' : 'Finalizado', ...extra });
  const all = NAMES.map((n, i) => card(n, i));
  const store = JSON.parse(localStorage.getItem('ani-mock') || '{"list":[],"progress":{},"links":{}}');
  const persist = () => localStorage.setItem('ani-mock', JSON.stringify(store));
  let settings = { resolve_mode: 'auto', preferred_lang: 'JAP', autoplay_next: true, watched_threshold: 85, scraper_update_url: 'https://raw.githubusercontent.com/manoloGith/ani/HEAD/scraper/jkanime.json', scraper_auto_update: true, trakt: { client_id: 'demo', client_secret: 'demo', scrobble: true, sync_watched: true } };
  const delay = (v, ms = 150) => new Promise((r) => setTimeout(() => r(structuredClone(v)), ms));
  const cont = () => Object.values(store.progress).sort((a, b) => b.updated - a.updated).map((p) => {
    const e = p.episodes[p.last_episode];
    return e.watched ? { card: p.card, episode: p.last_episode + 1, position: 0, percent: 0 } : { card: p.card, episode: p.last_episode, position: e.position, percent: e.duration ? e.position / e.duration * 100 : 0 };
  });
  if (!Object.keys(store.progress).length) {
    store.progress['frieren'] = { card: all[1], last_episode: 7, episodes: { 7: { position: 600, duration: 1420, watched: false }, 6: { watched: true, position: 1400, duration: 1420 }, 5: { watched: true } }, updated: Date.now() };
    store.progress['solo-leveling'] = { card: all[2], last_episode: 3, episodes: { 3: { position: 1400, duration: 1420, watched: true } }, updated: Date.now() - 1000 };
    store.list = [all[0], all[5], all[9]];
  }
  const handlers = {
    app_info: () => ({ version: '0.1.0', platform: new URLSearchParams(location.search).get('platform') || 'windows', ytdlp_supported: true, scraper_version: 1, scraper_source: 'embebido', base_url: 'https://jkanime.net' }),
    filters: () => ({ tipo: [['', 'Todos'], ['animes', 'Series'], ['peliculas', 'Películas'], ['ovas', 'OVAs']], estado: [['', 'Todos'], ['emision', 'En emisión'], ['finalizados', 'Finalizados'], ['estrenos', 'Por estrenar']], genero: [['', 'Todos'], ['accion', 'Acción'], ['comedia', 'Comedia'], ['drama', 'Drama'], ['fantasia', 'Fantasía'], ['romance', 'Romance'], ['isekai', 'Isekai'], ['shounen', 'Shounen']], temporada: [['', 'Todas'], ['primavera', 'Primavera'], ['verano', 'Verano'], ['otoño', 'Otoño'], ['invierno', 'Invierno']], filtro: [['', 'Por fecha'], ['nombre', 'Por nombre'], ['popularidad', 'Por popularidad']], orden: [['', 'Descendente'], ['asc', 'Ascendente']] }),
    home: () => ({
      continue_watching: cont(), started: cont().slice(0, 1), my_list: store.list,
      latest: all.slice(0, 12).map((c, i) => ({ ...c, episode: 12 - (i % 5) })),
      featured: all.slice(8, 18), airing: all.slice(2, 14), popular: all.slice(5, 20).reverse(), upcoming: all.slice(12, 20).map((c) => ({ ...c, status: 'Por estrenar' })), errors: [],
    }),
    home_local: () => ({ continue_watching: cont(), started: cont().slice(0, 1), my_list: store.list }),
    update_check: () => ({ current: '0.2.0', available: true, version: '0.2.1-beta.1', prerelease: true, size: 41943040, notes: '- Botones de servidores en el reproductor\n- Scraper de VOE arreglado', asset_url: 'https://github.com/manoloGith/ani/releases/download/v0.2.1-beta.1/ani-androidtv.apk' }), update_install: () => 'Se ha abierto el instalador de Android.', trakt_sync_list: () => 0, started_remove: () => null, server_report: () => 'VOE', server_stats_reset: () => null, server_log: () => '2026-12-21 23:10:00 [FALLO] Mp4upload v3 · servidor «Mp4upload» · reproducir · frieren ep. 7\n    url: https://www.mp4upload.com/embed-x.html\n    error: formato no compatible', server_stats: () => ({ log_entries: 1, log_path: 'C:\\Ani\\datos\\registro\\fallos-servidores.log', servers: [{ name: 'VOE', ok: 12, fail: 1, limited: 0, score: 0.87, avg_ms: 2300, limited_now: false, last_error: '' }, { name: 'Desu', ok: 5, fail: 2, limited: 3, score: 0.66, avg_ms: 1800, limited_now: true, last_error: '429 Too Many Requests' }, { name: 'Mp4upload', ok: 0, fail: 4, limited: 0, score: 0.17, avg_ms: 0, limited_now: false, last_error: 'formato no compatible' }] }), hosts_list: () => ['jkanime','VOE','Streamwish','VidHide','Mp4upload','Streamtape','Doodstream','Mixdrop','Ok.ru','Mediafire'].map((name, i) => ({ name, version: i === 0 ? 2 : 1, updated: i === 0 })), trakt_sync_started: () => null,
    directory: ({ page }) => ({ items: all.map((c, i) => ({ ...c, slug: c.slug + (page > 1 ? '-' + page : ''), image: poster(c.title, i + page) })), has_next: page < 3 }),
    search: ({ query }) => ({ items: all.filter((c) => c.title.toLowerCase().includes(query.toLowerCase())), has_next: false }),
    anime: ({ slug: s }) => {
      const c = all.find((x) => x.slug === s) || card(s, 3);
      const n = s === 'one-piece' ? 1120 : 24;
      return { details: { ...c, banner: null, genres: ['Acción', 'Aventura', 'Fantasía'], aired: 'Oct 2024', studios: 'Studio Ejemplo', info: [], related: [], episodes: Array.from({ length: n }, (_, i) => ({ number: i + 1 })) }, progress: store.progress[s] || null, in_list: store.list.some((x) => x.slug === s), in_started: !!store.progress[s] && !store.list.some((x) => x.slug === s), trakt_link: store.links[s] || null };
    },
    episode: ({ slug: s, episode }) => ({ slug: s, episode, title: null, has_next: true, has_prev: episode > 1, servers: [{ name: 'Desu', lang: 'JAP', url: 'x' }, { name: 'StreamWish', lang: 'JAP', url: 'y' }, { name: 'Mega', lang: 'LAT', url: 'z' }] }),
    resolve: async ({ rd }) => {
      await new Promise((r) => setTimeout(r, 400));
      if (rd) throw 'streamwish.to no es compatible con Real-Debrid';
      return { url: 'test.mp4', path: '', kind: 'mp4', via: 'scraper VOE', original: 'test.mp4' };
    },
    rd_enabled: () => true,
    native_play: async () => { await new Promise((r) => setTimeout(r, 800)); return { action: 'back', position: 600, duration: 1420 }; },
    skip_segments: () => ({ intro: { start: 1, end: 6 }, recap: null, outro: null, imdb: 'tt0000001', season: 1, episode: 12 }),
    stream_status: () => ({ percent: 42, total_mb: 310, failed: false }),
    phone_setup_start: () => ({ url: 'http://192.168.1.34:51234/Xk3hR9aPq2LmZ7vB1cWd', qr_svg: handlers.trakt_device_start().qr_svg, saves: 0, lan: true }),
    phone_setup_poll: () => 0,
    phone_setup_stop: () => null,
    save_progress: ({ card: c, episode, position, duration }) => {
      const p = store.progress[c.slug] || (store.progress[c.slug] = { card: c, episodes: {} });
      p.last_episode = episode; p.updated = Date.now();
      const e = p.episodes[episode] || (p.episodes[episode] = {});
      const was = e.watched; Object.assign(e, { position, duration }); if (duration && position / duration > 0.85) e.watched = true;
      persist(); return !!e.watched && !was;
    },
    set_watched: ({ card: c, episodes, watched }) => {
      const p = store.progress[c.slug] || (store.progress[c.slug] = { card: c, episodes: {}, last_episode: 0 });
      episodes.forEach((n) => { p.episodes[n] = { ...(p.episodes[n] || {}), watched, position: watched ? 0 : 0 }; p.last_episode = Math.max(p.last_episode, n); });
      p.updated = Date.now(); persist(); return p;
    },
    toggle_my_list: ({ card: c }) => { const i = store.list.findIndex((x) => x.slug === c.slug); if (i >= 0) store.list.splice(i, 1); else store.list.unshift(c); persist(); return i < 0; },
    remove_progress: ({ slug: s }) => { delete store.progress[s]; persist(); },
    get_settings: () => settings,
    save_settings: ({ settings: s }) => { settings = s; },
    ytdlp_status: () => ({ supported: true, path: 'C:\\Users\\manolo\\AppData\\Roaming\\com.manolo.ani\\yt-dlp.exe', version: '2026.12.01', last_update: 0 }),
    ytdlp_install: () => '2026.12.01', ytdlp_update: () => 'yt-dlp is up to date',
    scraper_update: () => 'ya tienes la última versión (1)', scraper_reset: () => null,
    trakt_status: () => ({ configured: true, builtin: true, custom: false, connected: !!store.trakt, username: store.trakt ? 'manolo' : null }),
    trakt_device_start: () => ({ user_code: 'A1B2C3D4', verification_url: 'https://trakt.tv/activate', link: 'https://trakt.tv/activate/A1B2C3D4', qr_svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 29 29"><rect width="29" height="29" fill="#fff"/>' + Array.from({ length: 300 }, (_, i) => `<rect x="${(i * 7) % 25 + 2}" y="${Math.floor(i * 7 / 25) % 25 + 2}" width="1" height="1"/>`).join('') + '<rect x="2" y="2" width="7" height="7"/><rect x="20" y="2" width="7" height="7"/><rect x="2" y="20" width="7" height="7"/></svg>', expires_in: 600, interval: 5 }),
    trakt_device_poll: () => ({ status: 'pending' }),
    trakt_logout: () => { store.trakt = false; persist(); },
    trakt_search: ({ query }) => [{ kind: 'show', trakt_id: 1, slug: 'x', title: query, year: 2024 }, { kind: 'show', trakt_id: 2, slug: 'y', title: query + ' (2)', year: 2025 }, { kind: 'movie', trakt_id: 3, slug: 'z', title: query + ': La película', year: 2026 }],
    trakt_link: ({ slug: s, link }) => { if (link) store.links[s] = link; else delete store.links[s]; persist(); },
    trakt_sync_anime: () => null, trakt_scrobble: () => 'Dandadan T1E12',
    series: ({ slug: s, title }) => s === 'one-piece'
      ? { link: { kind: 'show', trakt_id: 37696, title: 'One Piece', year: 1999, season: 1, episode_offset: 0, absolute: true, auto: true }, absolute: true, current_season: 1, has_meta_source: true, seasons: Array.from({ length: 22 }, (_, i) => ({ number: i + 1, name: `Temporada ${i + 1}`, episode_count: 50, slug: 'one-piece' })) }
      : { link: { kind: 'show', trakt_id: 1, title, year: 2024, season: 1, episode_offset: 0, absolute: false, auto: true }, absolute: false, current_season: 1, has_meta_source: true, seasons: [{ number: 1, episode_count: 24, slug: s }, { number: 2, episode_count: 12, slug: s + '-2nd-season' }, { number: 3, episode_count: 12, slug: null }] },
    episodes_meta: ({ slug: s, season }) => {
      const per = s === 'one-piece' ? 50 : 24; const base = s === 'one-piece' ? (season - 1) * 50 : 0;
      const TITLES = ['El comienzo de la aventura', 'Un encuentro inesperado', 'La promesa bajo la lluvia', 'El torneo de los cien', 'Sombras en la ciudad', 'El precio del poder', 'Hermanos de sangre', 'La batalla final del puerto'];
      return Array.from({ length: per }, (_, i) => ({ jk: base + i + 1, season: season || 1, number: i + 1, title: TITLES[i % 8], overview: 'Nuestros protagonistas llegan a un nuevo lugar donde un enemigo misterioso les pone a prueba. Sinopsis de ejemplo para ver cómo se reparte el texto en dos o tres líneas dentro de la lista de episodios.', still: 'data:image/svg+xml,' + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="400" height="225"><rect width="400" height="225" fill="${COLORS[(i + (season || 1)) % 10]}"/><circle cx="${80 + i * 13 % 240}" cy="110" r="60" fill="rgba(255,255,255,.18)"/><text x="20" y="205" font-family="Arial" font-size="22" fill="#fff">T${season || 1} E${i + 1}</text></svg>`), runtime: 24, air_date: '2024-10-0' + (1 + i % 9) }));
    },
    rd_status: () => ({ enabled: false, connected: false }),
    rd_device_start: () => handlers.trakt_device_start(),
    rd_device_poll: () => ({ status: 'pending' }),
    rd_logout: () => null,
    trakt_calendar: () => [{ first_aired: new Date(Date.now() + 86400000).toISOString(), show_title: 'Frieren', show_trakt_id: 9, season: 2, number: 3, episode_title: 'x' }],
    trakt_trending: () => all.slice(0, 10).map((c, i) => ({ title: c.title, year: 2025, trakt_id: 100 + i, watchers: 50 - i })),
  };
  window.__TAURI__ = { core: { invoke: async (cmd, args) => { if (!handlers[cmd]) throw 'mock: ' + cmd; return delay(await handlers[cmd](args || {})); } } };
  window.__ANI_MOCK__ = true;
})();
