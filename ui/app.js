// Ani — lógica de la interfaz.
// Funciona con mando (Android TV), teclado, ratón y pantalla táctil (Surface).

const invoke = (cmd, args = {}) => window.__TAURI__.core.invoke(cmd, args);
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];

const state = {
  info: null,
  settings: null,
  homeCache: null,
  homeAt: 0,
  filters: null,
  explore: { filters: {}, page: 1, items: [], hasNext: false },
  search: { query: '', items: [], page: 1, hasNext: false },
  focusMemory: {},
  animeCache: new Map(),
};

// ============================================================ utilidades DOM

function h(tag, attrs = {}, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'html') el.innerHTML = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'dataset') Object.assign(el.dataset, v);
    else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const k of kids.flat()) {
    if (k == null || k === false) continue;
    el.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
  return el;
}

function btn(label, onclick, cls = '', attrs = {}) {
  return h('button', { class: `btn focusable ${cls}`, onclick, type: 'button', ...attrs }, label);
}

let toastTimer;
function toast(msg, err = false) {
  const t = $('#toast');
  t.textContent = msg;
  t.classList.toggle('err', err);
  t.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove('show'), err ? 5000 : 2600);
}

function errMsg(e) {
  return typeof e === 'string' ? e : e?.message || JSON.stringify(e);
}

function fmtTime(s) {
  if (!isFinite(s) || s < 0) s = 0;
  s = Math.floor(s);
  const hh = Math.floor(s / 3600), mm = Math.floor((s % 3600) / 60), ss = s % 60;
  return (hh ? hh + ':' + String(mm).padStart(2, '0') : mm) + ':' + String(ss).padStart(2, '0');
}

/** Origen del protocolo interno `stream:` (http://stream.localhost en Windows/Android). */
let _streamBase;
function streamBase() {
  if (_streamBase !== undefined) return _streamBase;
  try {
    const c = window.__TAURI__?.core?.convertFileSrc;
    _streamBase = c ? c('', 'stream').replace(/\/$/, '') : null;
  } catch { _streamBase = null; }
  return _streamBase;
}

/** Imágenes remotas a través de la app (Referer correcto y caché en disco). */
function imgUrl(src) {
  if (!src || !/^https?:/i.test(src)) return src;
  const b = streamBase();
  return b ? `${b}/img?u=${encodeURIComponent(src)}` : src;
}

function img(src, alt) {
  const wrap = document.createDocumentFragment();
  if (!src) {
    wrap.append(h('div', { class: 'ph' }, alt || ''));
    return wrap;
  }
  const i = h('img', { src: imgUrl(src), alt: alt || '', referrerpolicy: 'no-referrer', decoding: 'async' });
  let retried = false;
  i.addEventListener('error', () => {
    // Si falla a través de la app, se intenta directa antes de rendirse.
    if (!retried && i.src !== src) { retried = true; i.src = src; return; }
    i.replaceWith(h('div', { class: 'ph' }, alt || ''));
  });
  wrap.append(i);
  return wrap;
}

// ============================================================ navegación espacial

const isTypingTarget = (el) => el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA');

function scopeRoot() {
  const modal = $('#modal-root .modal-back:last-child');
  if (modal) return modal;
  const player = $('#player');
  if (!player.hidden) {
    const next = $('#p-next-card');
    if (!next.hidden) return next;
    return player;
  }
  return document.body;
}

function visible(el) {
  if (el.disabled || el.closest('[hidden]')) return false;
  const r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0;
}

function candidates(root) {
  return $$('.focusable', root).filter(visible);
}

function focusEl(el, opts = {}) {
  if (!el) return;
  el.focus({ preventScroll: true });
  revealFocused(el, opts.instant);
}

function revealFocused(el, instant) {
  const behavior = instant ? 'auto' : 'smooth';
  const track = el.closest('.row-track');
  if (track) {
    const tr = track.getBoundingClientRect(), er = el.getBoundingClientRect();
    const pad = parseFloat(getComputedStyle(track).paddingLeft) || 0;
    if (er.left < tr.left + pad) track.scrollBy({ left: er.left - tr.left - pad, behavior });
    else if (er.right > tr.right - pad) track.scrollBy({ left: er.right - tr.right + pad, behavior });
  }
  if (el.closest('#topbar') || el.closest('#player') || el.closest('.modal')) {
    if (el.closest('.modal')) el.scrollIntoView({ block: 'nearest', behavior });
    return;
  }
  const r = el.getBoundingClientRect();
  const top = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--topbar-h')) || 70;
  const vh = window.innerHeight;
  const row = el.closest('.row') || el;
  const rr = row.getBoundingClientRect();
  if (rr.top < top + 10 || rr.bottom > vh - 10) {
    // Centra la fila (o el elemento) en pantalla.
    const target = (rr.height < vh * 0.8 ? rr : r);
    const delta = target.top + target.height / 2 - (top + (vh - top) / 2);
    window.scrollBy({ top: delta, behavior });
  }
}

function moveFocus(dir) {
  const root = scopeRoot();
  const list = candidates(root);
  const cur = document.activeElement;
  if (!cur || !root.contains(cur) || !cur.classList.contains('focusable') || !visible(cur)) {
    focusEl($('[data-autofocus]', root) && visible($('[data-autofocus]', root)) ? $('[data-autofocus]', root) : list[0]);
    return true;
  }
  const r = cur.getBoundingClientRect();
  const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
  let best = null, bestScore = Infinity;
  // La barra superior sólo se alcanza al subir cuando no queda nada encima.
  const inTop = !!cur.closest('#topbar');
  const pool = (dir === 'up' && !inTop) ? list.filter((c) => !c.closest('#topbar')) : list;
  for (const c of pool) {
    if (c === cur) continue;
    const q = c.getBoundingClientRect();
    const qx = q.left + q.width / 2, qy = q.top + q.height / 2;
    let primary, secondary;
    if (dir === 'right') {
      if (qx <= cx + 1 || q.left < r.left + 2) continue;
      if (!overlap(r.top, r.bottom, q.top, q.bottom)) continue;
      primary = Math.max(0, q.left - r.right);
      secondary = Math.abs(qy - cy);
    } else if (dir === 'left') {
      if (qx >= cx - 1 || q.right > r.right - 2) continue;
      if (!overlap(r.top, r.bottom, q.top, q.bottom)) continue;
      primary = Math.max(0, r.left - q.right);
      secondary = Math.abs(qy - cy);
    } else if (dir === 'down') {
      if (qy <= cy + 1 || q.top < r.top + 2) continue;
      primary = Math.max(0, q.top - r.bottom);
      secondary = overlap(r.left, r.right, q.left, q.right) ? 0 : Math.abs(qx - cx);
      // Penaliza elementos fuera de la vista horizontal (cartas desplazadas de otra fila).
      if (q.right < 0 || q.left > window.innerWidth) secondary += 5000;
    } else {
      if (qy >= cy - 1 || q.bottom > r.bottom - 2) continue;
      primary = Math.max(0, r.top - q.bottom);
      secondary = overlap(r.left, r.right, q.left, q.right) ? 0 : Math.abs(qx - cx);
      if (q.right < 0 || q.left > window.innerWidth) secondary += 5000;
    }
    const score = (dir === 'left' || dir === 'right') ? primary + secondary * 2 : primary * 1.2 + secondary;
    if (score < bestScore) { bestScore = score; best = c; }
  }
  if (!best) return false;
  // Al entrar en un grupo de temporadas/filtros, ve al seleccionado.
  if ((dir === 'up' || dir === 'down') && best.closest('.ranges') && !cur.closest('.ranges')) {
    const on = $('.chip.on', best.closest('.ranges'));
    if (on && visible(on)) best = on;
  }
  // Al entrar en otra fila, vuelve a la última carta enfocada en ella.
  if (dir === 'up' || dir === 'down') {
    const track = best.closest('.row-track');
    if (track && track !== cur.closest('.row-track') && track.dataset.last) {
      const mem = $(`[data-key="${CSS.escape(track.dataset.last)}"]`, track);
      if (mem && visible(mem)) {
        const mr = mem.getBoundingClientRect();
        if (mr.right > 0 && mr.left < window.innerWidth) best = mem;
      }
    }
  }
  focusEl(best);
  return true;
}

function overlap(a1, a2, b1, b2) {
  return Math.min(a2, b2) - Math.max(a1, b1) > 4;
}

document.addEventListener('focusin', (e) => {
  const el = e.target;
  const track = el.closest?.('.row-track');
  if (track && el.dataset.key) track.dataset.last = el.dataset.key;
  if (el.dataset?.key && !el.closest('.modal') && !el.closest('#player')) {
    state.focusMemory[location.hash || '#/'] = el.dataset.key;
  }
});

// Mando/teclado vs. puntero: el foco sólo se dibuja si se usa mando o teclado.
window.addEventListener('pointerdown', () => document.body.classList.remove('kbd'), true);

const KEY_DIRS = { ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right' };

window.addEventListener('keydown', (e) => {
  document.body.classList.add('kbd');
  const key = e.key;
  const t = document.activeElement;

  if (player.active && player.handleKey(e)) {
    e.preventDefault();
    return;
  }

  if (key === 'Escape' || key === 'GoBack' || key === 'BrowserBack' || (key === 'Backspace' && !isTypingTarget(t))) {
    e.preventDefault();
    goBack();
    return;
  }

  const dir = KEY_DIRS[key];
  if (dir) {
    if (isTypingTarget(t) && (dir === 'left' || dir === 'right')) {
      const atStart = t.selectionStart === 0 && t.selectionEnd === 0;
      const atEnd = t.selectionStart === t.value.length;
      if ((dir === 'left' && !atStart) || (dir === 'right' && !atEnd)) return;
    }
    if (moveFocus(dir)) e.preventDefault();
    else if (dir === 'up' && !t?.closest('#topbar') && !$('.modal-back') && $('#player').hidden) {
      // Arriba del todo: sube a la barra de navegación.
      e.preventDefault();
      focusEl($('.nav-item.active') || $('.nav-item'));
    }
    return;
  }

  if (key === 'Enter' || e.keyCode === 23) {
    if (isTypingTarget(t)) return; // el input decide (buscar, etc.)
    if (t && t.classList.contains('focusable') && t !== document.body) {
      e.preventDefault();
      t.click();
    }
  }
});

// ============================================================ modales

function openModal(content, { onClose } = {}) {
  const back = h('div', { class: 'modal-back', onclick: (e) => { if (e.target === back) closeModal(); } });
  const box = h('div', { class: 'modal', role: 'dialog', 'aria-modal': 'true' }, content);
  back.append(box);
  back._onClose = onClose;
  back._prevFocus = document.activeElement;
  $('#modal-root').append(back);
  history.pushState({ modal: true }, '');
  requestAnimationFrame(() => {
    const first = $('[data-autofocus]', box) || candidates(box)[0];
    if (first) focusEl(first, { instant: true });
  });
  return back;
}

function closeModal(fromPop = false) {
  const back = $('#modal-root .modal-back:last-child');
  if (!back) return false;
  back.remove();
  back._onClose?.();
  if (back._prevFocus && document.contains(back._prevFocus)) back._prevFocus.focus({ preventScroll: true });
  if (!fromPop) history.back();
  return true;
}

window.addEventListener('popstate', () => {
  if ($('#modal-root .modal-back')) {
    closeModal(true);
  }
});

function pick(title, options, current) {
  return new Promise((resolve) => {
    let done = false;
    const grid = h('div', { class: 'options' },
      options.map(([v, label]) => btn(label, () => { done = true; resolve(v); closeModal(); }, v === current ? 'sel' : '', v === current ? { 'data-autofocus': true } : {})));
    openModal([h('h2', {}, title), grid], { onClose: () => { if (!done) resolve(null); } });
  });
}

function confirmBox(text, okLabel = 'Aceptar') {
  return new Promise((resolve) => {
    let done = false;
    openModal([
      h('h2', {}, text),
      h('div', { class: 'row-btns' },
        btn(okLabel, () => { done = true; resolve(true); closeModal(); }, 'primary', { 'data-autofocus': true }),
        btn('Cancelar', () => closeModal())),
    ], { onClose: () => { if (!done) resolve(false); } });
  });
}

function goBack() {
  if (closeModal()) return;
  if (!$('#player').hidden) { history.back(); return; }
  if ((location.hash || '#/') === '#/') return;
  history.back();
}

// ============================================================ router

const routes = [
  [/^#?\/?$/, renderHome],
  [/^#\/explorar$/, renderExplore],
  [/^#\/buscar(?:\?q=(.*))?$/, (m, t) => renderSearch(m[1] ? decodeURIComponent(m[1]) : '', t)],
  [/^#\/lista$/, renderMyList],
  [/^#\/ajustes$/, renderSettings],
  [/^#\/anime\/([^/?]+)$/, (m, t) => renderAnime(decodeURIComponent(m[1]), t)],
  [/^#\/ver\/([^/]+)\/(\d+)(?:\?t=([\d.]+))?$/, (m) => player.open(decodeURIComponent(m[1]), +m[2], +(m[3] || 0))],
];

let renderToken = 0;
async function router() {
  const hash = location.hash || '#/';
  if (!hash.startsWith('#/ver/') && player.active) player.close();
  for (const [re, fn] of routes) {
    const m = hash.match(re);
    if (m) {
      if (!hash.startsWith('#/ver/')) {
        $$('.nav-item').forEach((a) => a.classList.toggle('active', a.dataset.route === hash.split('?')[0] || (a.dataset.route === '#/' && hash === '#/')));
        if (hash.startsWith('#/anime/')) $$('.nav-item').forEach((a) => a.classList.remove('active'));
      }
      const token = ++renderToken;
      try {
        try {
          await fn(m, token);
        } catch (e) {
          // Un fallo pasajero de jkanime: se reintenta una vez antes de mostrar el error.
          if (token !== renderToken || !/^#\/(anime|explorar|buscar|$)/.test(hash.replace(/^#\/?$/, '#/'))) throw e;
          console.warn('reintento', e);
          await new Promise((ok) => setTimeout(ok, 1200));
          if (token !== renderToken) return;
          await fn(m, token);
        }
      } catch (e) {
        console.error(e);
        if (token === renderToken) setView(h('div', { class: 'page' }, h('div', { class: 'notice' }, 'Error: ' + errMsg(e)), btn('Reintentar', () => router(), 'primary focusable', { 'data-autofocus': true })));
      }
      return;
    }
  }
  location.hash = '#/';
}

function setView(...nodes) {
  const v = $('#view');
  v.replaceChildren(...nodes);
}

function restoreFocus(defaultEl) {
  const key = state.focusMemory[location.hash || '#/'];
  const el = key && $(`#view [data-key="${CSS.escape(key)}"]`);
  const target = el || defaultEl || $('#view [data-autofocus]') || candidates($('#view'))[0];
  if (target) {
    // Si se usa ratón/táctil no se roba el scroll.
    if (document.body.classList.contains('kbd') || isTV()) focusEl(target, { instant: true });
  }
}

function isTV() {
  return state.info?.platform === 'android';
}

window.addEventListener('scroll', () => $('#topbar').classList.toggle('solid', window.scrollY > 30), { passive: true });
window.addEventListener('hashchange', router);

// Al entrar en «Buscar» desde el menú la búsqueda empieza de cero (las
// recientes se conservan). Volver atrás desde una ficha mantiene los resultados.
document.addEventListener('click', (e) => {
  const nav = e.target.closest?.('.nav-item[data-route="#/buscar"]');
  if (!nav) return;
  state.search = { query: '', items: [], page: 1, hasNext: false };
  delete state.focusMemory['#/buscar'];
  if ((location.hash || '').startsWith('#/buscar')) { e.preventDefault(); history.replaceState(null, '', '#/buscar'); router(); }
}, true);

// ============================================================ tarjetas y filas

function cardEl(c, { rowId = 'g', wide = false, onclick, tag, progress } = {}) {
  const key = `${rowId}:${c.slug}:${c.episode ?? ''}`;
  const poster = h('div', { class: 'poster' }, img(c.image, c.title));
  if (tag) poster.append(h('span', { class: 'tag' }, tag));
  if (progress != null && progress > 0) poster.append(h('div', { class: 'pbar' }, h('i', { style: { width: Math.min(100, progress) + '%' } })));
  return h('a', {
    class: `card focusable${wide ? ' wide' : ''}`,
    href: onclick ? 'javascript:void 0' : `#/anime/${encodeURIComponent(c.slug)}`,
    tabindex: 0,
    dataset: { key },
    title: c.title,
    onclick: onclick ? (e) => { e.preventDefault(); onclick(); } : null,
  }, poster, h('div', { class: 'ctitle' }, c.title));
}

function rowEl(id, title, cards) {
  if (!cards.length) return null;
  const track = h('div', { class: 'row-track', id: `row-${id}` }, cards);
  const scroll = (d) => track.scrollBy({ left: d * track.clientWidth * 0.8, behavior: 'smooth' });
  return h('section', { class: 'row' },
    h('h2', {}, title),
    h('div', { class: 'row-wrap' },
      h('button', { class: 'row-arrow left', 'aria-label': 'Anterior', onclick: () => scroll(-1), tabindex: -1 }, '‹'),
      track,
      h('button', { class: 'row-arrow right', 'aria-label': 'Siguiente', onclick: () => scroll(1), tabindex: -1 }, '›')));
}

function skeletonRow(n = 8) {
  return h('section', { class: 'row skeleton' }, h('h2', {}, '\u00a0'),
    h('div', { class: 'row-track' }, Array.from({ length: n }, () => h('div', { class: 'card' }, h('div', { class: 'poster' })))));
}

// Ficha del anime (desde las filas de Inicio, sin reproducir nada).
function openDetail(slug) {
  location.hash = `#/anime/${encodeURIComponent(slug)}`;
}

function play(slug, ep, t = 0) {
  // Al salir del reproductor se vuelve a la ficha del anime, no a la pantalla
  // de origen: se intercala la ficha en el historial antes del reproductor.
  const detail = `#/anime/${encodeURIComponent(slug)}`;
  if (location.hash !== detail) history.pushState(null, '', detail);
  location.hash = `#/ver/${encodeURIComponent(slug)}/${ep}${t > 5 ? `?t=${Math.floor(t)}` : ''}`;
}

// ============================================================ Inicio

async function renderHome(_m, token) {
  const fresh = Date.now() - state.homeAt < 5 * 60 * 1000 && state.homeCache;
  if (!fresh) setView(h('div', { class: 'hero' }), skeletonRow(), skeletonRow());
  let data = fresh ? state.homeCache : null;
  if (!data) {
    data = await invoke('home');
    state.homeCache = data;
    state.homeAt = Date.now();
  } else {
    // Seguir viendo y Mi lista siempre al día.
    const live = await invoke('home_local').catch(() => null);
    if (live) Object.assign(data, live);
  }
  if (token !== renderToken) return;

  const heroSrc = data.latest[0] || data.featured[0] || data.airing[0] || data.popular[0];
  const parts = [];
  if (heroSrc) {
    const heroBtns = h('div', { class: 'row-btns' });
    if (heroSrc.episode) {
      heroBtns.append(btn(`▶ Ver episodio ${heroSrc.episode}`, () => play(heroSrc.slug, heroSrc.episode), 'primary', { 'data-autofocus': true, dataset: { key: 'hero:play' } }));
    }
    heroBtns.append(btn('ⓘ Más información', () => (location.hash = `#/anime/${encodeURIComponent(heroSrc.slug)}`), heroSrc.episode ? '' : 'primary', { dataset: { key: 'hero:info' }, ...(heroSrc.episode ? {} : { 'data-autofocus': true }) }));
    parts.push(h('section', { class: 'hero' },
      h('div', { class: 'hero-bg', style: { backgroundImage: heroSrc.image ? `url("${imgUrl(heroSrc.image)}")` : '' } }),
      h('div', { class: 'hero-inner' },
        heroSrc.episode ? h('span', { class: 'badge' }, 'NUEVO EPISODIO') : null,
        h('h1', {}, heroSrc.title),
        heroSrc.synopsis ? h('p', {}, heroSrc.synopsis) : null,
        heroBtns)));
  }
  if (data.errors?.length && !data.latest.length && !data.airing.length) {
    parts.push(h('div', { class: 'notice' }, 'No se pudo cargar jkanime: ', data.errors.join(' · ')));
  }
  const contCard = (rowId) => (c) => cardEl(c.card, { rowId, tag: `EP ${c.episode}`, progress: c.percent, onclick: () => play(c.card.slug, c.episode, c.position) });
  parts.push(
    rowEl('latest', 'Últimos episodios', data.latest.map((c) =>
      cardEl(c, { rowId: 'latest', tag: `EP ${c.episode}`, onclick: () => openDetail(c.slug, c.episode) }))),
    rowEl('continue', 'Seguir viendo', (data.continue_watching || []).map(contCard('continue'))),
    rowEl('started', 'Has empezado', (data.started || []).map((c) => cardEl(c.card, { rowId: 'started', tag: `EP ${c.episode}`, progress: c.percent, onclick: () => openDetail(c.card.slug, c.episode) }))),
    rowEl('airing', 'En emisión', data.airing.map((c) => cardEl(c, { rowId: 'airing' }))),
    rowEl('featured', 'Destacados', data.featured.map((c) => cardEl(c, { rowId: 'featured' }))),
    rowEl('popular', 'Populares', data.popular.map((c) => cardEl(c, { rowId: 'popular' }))),
  );
  const traktHolder = h('div');
  parts.push(traktHolder);
  setView(...parts.filter(Boolean));
  restoreFocus();
  loadTraktRows(traktHolder, token);
}

async function loadTraktRows(holder, token) {
  try {
    const st = await invoke('trakt_status');
    if (!st.configured) return;
    const rows = [];
    const trend = await invoke('trakt_trending').catch(() => []);
    if (trend.length) {
      rows.push(rowEl('trakt-trend', 'Tendencias de anime en Trakt', trend.map((t) =>
        cardEl({ slug: `trend-${t.trakt_id}`, title: t.title + (t.year ? ` (${t.year})` : ''), image: null }, { rowId: 'trakt-trend', onclick: () => (location.hash = `#/buscar?q=${encodeURIComponent(t.title)}`) }))));
    }
    if (token === renderToken) holder.replaceChildren(...rows.filter(Boolean));
  } catch (e) {
    console.warn('trakt rows', e);
  }
}

// ============================================================ Explorar

const FILTER_LABELS = { tipo: 'Tipo', estado: 'Estado', genero: 'Género', temporada: 'Temporada', fecha: 'Año', demografia: 'Demografía', categoria: 'Categoría', filtro: 'Ordenar', orden: 'Orden' };

async function renderExplore(_m, token) {
  if (!state.filters) state.filters = await invoke('filters');
  const f = state.filters;
  const year = new Date().getFullYear();
  f.fecha = f.fecha || [['', 'Todos'], ...Array.from({ length: year - 1980 }, (_, i) => [String(year - i), String(year - i)])];
  const ex = state.explore;
  const grid = h('div', { class: 'grid' });
  // «Cargar más» no se desactiva mientras carga: un botón desactivado pierde el foco.
  let loading = false;
  const more = btn('Cargar más', () => { if (!loading) load(ex.page + 1); }, '', { dataset: { key: 'explore:more' } });
  const chips = h('div', { class: 'chips' });

  const drawChips = () => {
    chips.replaceChildren(...Object.keys(FILTER_LABELS).filter((k) => f[k]).map((k) => {
      const cur = ex.filters[k] || '';
      const label = (f[k].find(([v]) => v === cur) || f[k][0])[1];
      return h('button', {
        class: `chip focusable${cur ? ' on' : ''}`, type: 'button', dataset: { key: `chip:${k}` },
        onclick: async () => {
          const v = await pick(FILTER_LABELS[k], f[k], cur);
          if (v == null) return;
          ex.filters[k] = v;
          drawChips();
          load(1);
          focusEl($(`[data-key="chip:${k}"]`));
        },
      }, FILTER_LABELS[k] + ': ', h('b', {}, label));
    }), btn('Limpiar', () => { ex.filters = {}; drawChips(); load(1); }, 'small', { dataset: { key: 'chip:clear' } }));
  };

  const draw = (from = 0) => {
    const cards = ex.items.slice(from).map((c) => cardEl(c, { rowId: 'explore' }));
    if (from) appendKeepingFocus(grid, cards, more, ex.hasNext);
    else grid.replaceChildren(...cards);
    if (!ex.items.length) grid.append(h('div', { class: 'empty' }, 'Sin resultados'));
    more.hidden = !ex.hasNext;
  };

  async function load(page) {
    loading = true;
    more.textContent = 'Cargando…';
    try {
      const r = await invoke('directory', { filters: ex.filters, page });
      const from = page === 1 ? 0 : ex.items.length;
      ex.items = page === 1 ? r.items : ex.items.concat(r.items);
      ex.page = page;
      ex.hasNext = r.has_next;
      draw(from);
    } catch (e) {
      toast(errMsg(e), true);
    } finally {
      loading = false;
      more.textContent = 'Cargar más';
    }
  }

  drawChips();
  setView(h('div', { class: 'page' }, h('h1', {}, 'Explorar'), chips, grid, h('div', { class: 'row-btns' }, more)));
  if (!ex.items.length) await load(1); else draw();
  if (token === renderToken) restoreFocus($('.chip'));
  // Carga automática al llegar al final (táctil/ratón).
  const io = new IntersectionObserver((ents) => { if (ents[0].isIntersecting && ex.hasNext && !loading) load(ex.page + 1); });
  io.observe(more);
}

// ============================================================ Buscar

/** Últimas 10 búsquedas (en este dispositivo). */
function searchHistory() {
  try { return JSON.parse(localStorage.getItem('ani-searches') || '[]'); } catch { return []; }
}

function rememberSearch(q) {
  q = (q || '').trim();
  if (q.length < 2) return;
  const list = searchHistory().filter((x) => x.toLowerCase() !== q.toLowerCase());
  list.unshift(q);
  localStorage.setItem('ani-searches', JSON.stringify(list.slice(0, 10)));
}

/**
 * Añade tarjetas a una rejilla sin perder el foco: si estaba en «Cargar más»
 * (que puede desaparecer), pasa a la primera tarjeta nueva.
 */
function appendKeepingFocus(grid, cards, more, hasNext) {
  const wasOnMore = document.activeElement === more;
  grid.append(...cards);
  if (wasOnMore && cards.length && (!hasNext || document.body.classList.contains('kbd'))) focusEl(cards[0]);
}

async function renderSearch(q, token) {
  const s = state.search;
  const input = h('input', { class: 'input focusable', type: 'search', placeholder: 'Buscar anime…', value: q || s.query, enterkeyhint: 'search', autocomplete: 'off', dataset: { key: 'search:input' } });
  const grid = h('div', { class: 'grid' });
  const more = btn('Cargar más', () => run(s.query, s.page + 1), '', { hidden: true, dataset: { key: 'search:more' } });
  let timer;

  const recent = h('div', { class: 'chips recent' });
  const drawRecent = () => {
    const typed = input.value.trim().toLowerCase();
    const list = searchHistory().filter((q) => q.toLowerCase() !== typed && (!typed || q.toLowerCase().includes(typed)));
    recent.replaceChildren(...(list.length ? [h('span', { class: 'muted' }, 'Recientes:')] : []), ...list.map((q, i) =>
      h('button', { class: 'chip focusable', type: 'button', dataset: { key: `recent:${i}` }, onclick: () => { input.value = q; rememberSearch(q); run(q).then(() => { if (s.items.length && document.body.classList.contains('kbd')) focusEl($('.grid .card')); }); drawRecent(); } }, q)));
  };
  const draw = (from = 0) => {
    const cards = s.items.slice(from).map((c) => {
      const el = cardEl(c, { rowId: 'search' });
      el.addEventListener('click', () => rememberSearch(s.query));
      return el;
    });
    if (from) appendKeepingFocus(grid, cards, more, s.hasNext);
    else grid.replaceChildren(...cards);
    if (s.query && !s.items.length) grid.append(h('div', { class: 'empty' }, 'Sin resultados'));
    more.hidden = !s.hasNext;
  };

  async function run(query, page = 1) {
    query = query.trim();
    s.query = query;
    if (!query) { s.items = []; draw(); return; }
    try {
      const r = await invoke('search', { query, page });
      if (query !== s.query) return;
      const from = page === 1 ? 0 : s.items.length;
      s.items = page === 1 ? r.items : s.items.concat(r.items);
      s.page = page;
      s.hasNext = r.has_next;
      draw(from);
    } catch (e) {
      toast(errMsg(e), true);
    }
  }

  input.addEventListener('input', () => { drawRecent(); clearTimeout(timer); timer = setTimeout(() => run(input.value), 600); });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.keyCode === 23) {
      e.preventDefault();
      clearTimeout(timer);
      rememberSearch(input.value);
      drawRecent();
      run(input.value).then(() => {
        // En TV, tras buscar se baja a los resultados.
        if (document.body.classList.contains('kbd') && s.items.length) focusEl($('.grid .card'));
      });
      input.blur();
    }
  });

  setView(h('div', { class: 'page' }, h('h1', {}, 'Buscar'),
    h('div', { class: 'searchbox' }, input, btn('Buscar', () => { rememberSearch(input.value); drawRecent(); run(input.value); }, 'primary', { dataset: { key: 'search:go' } })),
    recent,
    grid, h('div', { class: 'row-btns' }, more)));
  drawRecent();
  if (q && q !== s.query) await run(q); else draw();
  if (token !== renderToken) return;
  if (s.items.length) restoreFocus(); else focusEl(input, { instant: true });
}

// ============================================================ Mi lista

async function renderMyList() {
  const data = await invoke('home_local');
  // Aquí todo lleva a la ficha de la serie (con sus episodios), no a reproducir.
  const pending = new Map((data.continue_watching || []).map((c) => [c.card.slug, c]));
  const grid = h('div', { class: 'grid' }, data.my_list.map((c) => {
    const p = pending.get(c.slug);
    return cardEl(c, { rowId: 'list', tag: p ? `EP ${p.episode}` : undefined, progress: p?.percent });
  }));
  setView(
    h('div', { class: 'page' }, h('h1', {}, 'Mi lista'), data.my_list.length ? grid : h('div', { class: 'empty' }, 'Todavía no has añadido nada. Usa «+ Mi lista» en la ficha de un anime. Si tienes Trakt vinculado, también se guarda allí.')),
  );
  restoreFocus();
}

// ============================================================ Ficha

async function renderAnime(slug, token) {
  setView(h('div', { class: 'loading' }, h('div', { class: 'spinner' })));
  const view = await invoke('anime', { slug });
  if (token !== renderToken) return;
  state.animeCache.set(slug, view);
  const d = view.details;
  const card = { slug: d.slug, title: d.title, image: d.image, synopsis: d.synopsis, kind: d.kind, status: d.status };
  let progress = view.progress;
  let markMode = false;
  let range = 0;
  const RANGE = 100;
  // Metadatos (temporadas, títulos, sinopsis y capturas).
  let series = null;          // respuesta de `series`
  let season = null;          // temporada mostrada (numeración absoluta)
  const metaBySeason = new Map(); // temporada -> Map(jk -> meta)
  const jkEp = new Map(d.episodes.map((e) => [e.number, e]));

  const epsBox = h('div', { class: 'eplist' });
  const seasonsBox = h('div', { class: 'ranges' });
  const playBtn = btn('', () => {}, 'primary', { 'data-autofocus': true, dataset: { key: 'detail:play' } });

  const nextToWatch = () => {
    const eps = d.episodes.map((e) => e.number);
    if (!eps.length) return null;
    if (progress?.last_episode) {
      const last = progress.episodes[progress.last_episode];
      if (last && !last.watched) return { ep: progress.last_episode, t: last.position };
      const nxt = eps.find((n) => n > progress.last_episode);
      if (nxt) return { ep: nxt, t: 0 };
    }
    return { ep: eps[0], t: 0 };
  };

  const metaFor = (n) => {
    for (const m of metaBySeason.values()) if (m.has(n)) return m.get(n);
    return null;
  };

  const drawPlay = () => {
    const n = nextToWatch();
    if (!n) { playBtn.textContent = 'Sin episodios'; playBtn.disabled = true; return; }
    playBtn.disabled = false;
    const m = metaFor(n.ep);
    const label = m && series?.seasons?.length > 1 ? `T${m.season}:E${m.number}` : `episodio ${n.ep}`;
    playBtn.textContent = n.t > 5 ? `▶ Continuar ${label} (${fmtTime(n.t)})` : `▶ Ver ${label}`;
    playBtn.onclick = () => play(slug, n.ep, n.t);
  };

  // Episodios visibles: por temporada (si hay metadatos absolutos) o por bloques de 100.
  const visibleEpisodes = () => {
    if (series?.absolute && season != null && metaBySeason.has(season)) {
      const nums = [...metaBySeason.get(season).keys()].filter((n) => jkEp.has(n)).sort((a, b) => a - b);
      return nums.map((n) => jkEp.get(n));
    }
    if (series?.absolute) return d.episodes.slice(range * RANGE, (range + 1) * RANGE);
    return d.episodes.length > RANGE ? d.episodes.slice(range * RANGE, (range + 1) * RANGE) : d.episodes;
  };

  const drawSeasons = () => {
    const chips = [];
    const ss = series?.seasons || [];
    if (ss.length > 1 || (series?.absolute && ss.length)) {
      for (const s of ss) {
        const isCur = series.absolute ? s.number === season : s.number === series.current_season;
        const label = `Temporada ${s.number}`;
        chips.push(h('button', {
          class: `chip focusable${isCur ? ' on' : ''}`, type: 'button', dataset: { key: `season:${s.number}` },
          disabled: !s.slug ? true : null,
          title: s.name || label,
          onclick: () => {
            if (s.slug && s.slug !== slug) location.hash = `#/anime/${encodeURIComponent(s.slug)}`;
            else if (series.absolute) { selectSeason(s.number).then(() => focusEl($(`[data-key="season:${s.number}"]`))); }
            else if (s.slug && s.slug !== slug) location.hash = `#/anime/${encodeURIComponent(s.slug)}`;
          },
        }, label, s.slug ? null : h('small', { class: 'muted' }, ' · no disponible')));
      }
    } else if (d.episodes.length > RANGE) {
      const n = Math.ceil(d.episodes.length / RANGE);
      for (let i = 0; i < n; i++) {
        const a = d.episodes[i * RANGE].number, b = d.episodes[Math.min(d.episodes.length, (i + 1) * RANGE) - 1].number;
        chips.push(h('button', { class: `chip focusable${i === range ? ' on' : ''}`, type: 'button', dataset: { key: `range:${i}` }, onclick: () => { range = i; drawEps(); drawSeasons(); focusEl($(`[data-key="range:${i}"]`)); } }, `${a}–${b}`));
      }
    }
    seasonsBox.replaceChildren(...chips);
  };

  const drawEps = () => {
    const cur = nextToWatch()?.ep;
    const list = visibleEpisodes();
    epsBox.replaceChildren(...list.map((e) => {
      const p = progress?.episodes?.[e.number];
      const pct = p && p.duration ? (p.position / p.duration) * 100 : 0;
      const m = metaFor(e.number);
      const thumb = m?.still || e.image || d.banner || d.image;
      const title = m?.title || e.title || `Episodio ${e.number}`;
      const bits = [];
      if (m && series?.seasons?.length) bits.push(`T${m.season} · E${m.number}`);
      else bits.push(`Episodio ${e.number}`);
      if (m?.runtime) bits.push(`${m.runtime} min`);
      const date = m?.air_date || e.date;
      if (date) bits.push(new Date(String(date).slice(0, 10)).toLocaleDateString('es-ES', { day: 'numeric', month: 'short', year: 'numeric' }));
      const thumbEl = h('div', { class: `thumb${m?.still || e.image ? '' : ' poster-fallback'}` }, img(thumb, ''));
      if (p?.watched) thumbEl.append(h('span', { class: 'seen' }, '✓ Visto'));
      // Línea roja con lo visto del episodio (completa si está visto).
      const shown = p?.watched ? 100 : pct;
      if (shown > 0) thumbEl.append(h('div', { class: 'pbar' }, h('i', { style: { width: Math.min(100, shown) + '%' } })));
      thumbEl.append(h('span', { class: 'playico' }, '▶'));
      const row = h('button', {
        class: `eprow focusable${p?.watched ? ' watched' : ''}${e.number === cur ? ' current' : ''}`, type: 'button', dataset: { key: `ep:${e.number}` },
        onclick: async () => {
          if (markMode) {
            await toggleWatched([e.number], !p?.watched);
            focusEl($(`[data-key="ep:${e.number}"]`));
          } else {
            play(slug, e.number, p && !p.watched ? p.position : 0);
          }
        },
      }, h('span', { class: 'epnum' }, String(m?.number ?? e.number)), thumbEl,
      h('div', { class: 'epinfo' },
        h('div', { class: 'eptitle' }, title),
        h('div', { class: 'epmeta' }, bits.join(' · ') + (pct > 0 && !p?.watched ? ` · visto ${Math.round(pct)} %` : '')),
        m?.overview ? h('div', { class: 'epover' }, m.overview) : null));
      const check = h('button', {
        class: `epcheck focusable${p?.watched ? ' on' : ''}`, type: 'button',
        title: p?.watched ? 'Desmarcar como visto' : 'Marcar como visto',
        'aria-label': p?.watched ? 'Desmarcar como visto' : 'Marcar como visto',
        dataset: { key: `epchk:${e.number}` },
        onclick: async () => {
          await toggleWatched([e.number], !p?.watched);
          focusEl($(`[data-key="epchk:${e.number}"]`));
        },
      }, h('span', { class: 'ico' }, p?.watched ? '✓' : ''), h('span', { class: 'lbl' }, p?.watched ? 'Visto' : 'Marcar visto'));
      return h('div', { class: 'eprow-wrap' }, row, check);
    }));
    if (!d.episodes.length) epsBox.append(h('div', { class: 'empty' }, d.status === 'Por estrenar' ? 'Aún no se ha estrenado.' : 'No hay episodios disponibles.'));
  };

  async function toggleWatched(numbers, watched) {
    try {
      const p = await invoke('set_watched', { card, episodes: numbers, watched });
      if (p) progress = p;
    } catch (e) {
      toast(errMsg(e), true);
      const v = await invoke('anime', { slug }).catch(() => null);
      if (v) progress = v.progress;
    }
    drawEps();
    drawPlay();
  }

  async function loadMeta(s) {
    if (metaBySeason.has(s)) return;
    try {
      const list = await invoke('episodes_meta', { slug, season: s });
      metaBySeason.set(s, new Map(list.map((m) => [m.jk, m])));
    } catch (e) {
      console.warn('metadatos', e);
      metaBySeason.set(s, new Map());
    }
  }

  async function selectSeason(s) {
    season = s;
    await loadMeta(s);
    if (token !== renderToken) return;
    drawSeasons();
    drawEps();
  }

  const listBtn = btn(view.in_list ? '✓ En mi lista' : '+ Mi lista', async () => {
    const on = await invoke('toggle_my_list', { card });
    listBtn.textContent = on ? '✓ En mi lista' : '+ Mi lista';
    state.homeAt = 0;
    toast(on ? 'Añadido a Mi lista' : 'Quitado de Mi lista');
  }, '', { dataset: { key: 'detail:list' } });
  const startedBtn = view.in_started ? btn('✕ Quitar de Has empezado', async () => {
    if (!(await confirmBox(`¿Quitar «${d.title}» de Has empezado? Lo que has visto se conserva.`, 'Quitar'))) return;
    await invoke('started_remove', { slug });
    state.homeAt = 0;
    startedBtn.remove();
    focusEl(listBtn);
    toast('Quitado de Has empezado');
  }, '', { dataset: { key: 'detail:started' } }) : null;

  const traktLine = h('div', { class: 'trakt-line' });
  const drawTrakt = (link) => {
    traktLine.textContent = link
      ? `${link.trakt_id ? 'Trakt' : 'TMDB'}: ${link.title}${link.year ? ` (${link.year})` : ''}${link.kind === 'show' ? (link.absolute ? ' · numeración continua' : ` · temporada ${link.season}${link.episode_offset ? ` · desfase ${link.episode_offset > 0 ? '+' : ''}${link.episode_offset}` : ''}`) : ' · película'}${link.auto ? ' (automático)' : ''}`
      : 'Sin vincular con Trakt';
  };
  drawTrakt(view.trakt_link);
  const traktBtn = btn('Trakt', () => openTraktLink(d, view.trakt_link, (l) => { view.trakt_link = l; drawTrakt(l); router(); }), '', { dataset: { key: 'detail:trakt' } });

  const markBtn = btn('Marcar vistos', () => {
    markMode = !markMode;
    document.body.classList.toggle('mark-mode', markMode);
    markBtn.textContent = markMode ? '✓ Terminar de marcar' : 'Marcar vistos';
    markBtn.classList.toggle('accent', markMode);
    toast(markMode ? 'Pulsa un episodio para marcarlo como visto o no visto' : 'Modo marcar desactivado');
  }, 'small', { dataset: { key: 'detail:mark' } });
  const markAllBtn = btn('Todo visto', async () => {
    const eps = visibleEpisodes().map((e) => e.number);
    if (await confirmBox(`¿Marcar ${eps.length} episodios como vistos?`, 'Marcar')) toggleWatched(eps, true);
  }, 'small', { dataset: { key: 'detail:markall' } });

  const syn = h('p', { class: 'synopsis clamp' }, d.synopsis || '');
  const synBtn = d.synopsis && d.synopsis.length > 280 ? btn('Leer más', () => { syn.classList.toggle('clamp'); synBtn.textContent = syn.classList.contains('clamp') ? 'Leer más' : 'Leer menos'; }, 'small', { dataset: { key: 'detail:syn' } }) : null;

  const meta = h('div', { class: 'meta' },
    d.kind ? h('span', {}, d.kind) : null,
    d.status ? h('span', { class: d.status === 'En emisión' ? 'live' : '' }, d.status) : null,
    d.aired ? h('span', {}, d.aired) : null,
    d.episodes.length ? h('span', {}, `${d.episodes.length} episodios`) : null,
    d.studios ? h('span', {}, d.studios) : null);

  // Abre el bloque del episodio actual.
  const curEp = nextToWatch()?.ep;
  if (curEp && d.episodes.length > RANGE) {
    const idx = d.episodes.findIndex((e) => e.number === curEp);
    if (idx >= 0) range = Math.floor(idx / RANGE);
  }
  drawPlay();
  drawSeasons();
  drawEps();
  document.body.classList.remove('mark-mode');

  setView(h('div', { class: 'detail' },
    h('div', { class: 'detail-bg', style: { backgroundImage: d.banner || d.image ? `url("${imgUrl(d.banner || d.image)}")` : '' } }),
    h('div', { class: 'detail-inner' },
      !isTV() ? btn('‹ Volver', () => (history.length > 1 ? history.back() : (location.hash = '#/')), 'back-btn', { dataset: { key: 'detail:back' } }) : null,
      h('div', { class: 'detail-poster', style: { backgroundImage: d.image ? `url("${imgUrl(d.image)}")` : '' } }),
      h('div', {},
        h('h1', {}, d.title), meta,
        d.genres.length ? h('div', { class: 'genres' }, d.genres.map((g) => h('span', {}, g))) : null,
        syn,
        h('div', { class: 'row-btns' }, playBtn, listBtn, startedBtn, traktBtn, synBtn),
        traktLine),
      h('div', { class: 'ep-head' }, h('h2', {}, 'Episodios'), h('div', { class: 'row-btns' }, markBtn, markAllBtn)),
      seasonsBox,
      epsBox)));
  restoreFocus(playBtn);

  // Metadatos en segundo plano: no bloquean la ficha.
  (async () => {
    try {
      series = await invoke('series', { slug, title: d.title, kind: d.kind, related: d.related, episodeCount: d.episodes.length });
    } catch (e) {
      console.warn('series', e);
      return;
    }
    if (token !== renderToken) return;
    if (series.link) { view.trakt_link = series.link; drawTrakt(series.link); }
    if (!series.link) { drawSeasons(); return; }
    const focusedKey = document.activeElement?.dataset?.key;
    if (series.absolute) {
      // Temporada del episodio actual: se cargan temporadas hasta encontrarlo.
      const want = curEp || 1;
      let chosen = series.seasons.find((s) => s.slug === slug)?.number;
      for (const s of series.seasons.filter((x) => x.slug === slug)) {
        await loadMeta(s.number);
        if (metaBySeason.get(s.number).has(want)) { chosen = s.number; break; }
      }
      if (chosen != null) await selectSeason(chosen);
    } else {
      await loadMeta(series.current_season);
      drawSeasons();
      drawEps();
    }
    drawPlay();
    if (focusedKey) { const el = $(`[data-key="${CSS.escape(focusedKey)}"]`); if (el && document.activeElement === document.body) focusEl(el, { instant: true }); }
    syncTrakt();
  })();

  async function syncTrakt() {
    // Sin vínculo manual también: la app busca la serie en Trakt sola.
    if (view.trakt_link && !view.trakt_link.trakt_id && !view.trakt_link.auto) return;
    try {
      const p = await invoke('trakt_sync_anime', { card });
      if (p) { progress = p; drawEps(); drawPlay(); }
    } catch (e) {
      console.warn('trakt sync', e);
    }
  }
}

// ============================================================ Trakt: vincular anime

function openTraktLink(d, current, onSaved) {
  const input = h('input', { class: 'input small focusable', value: current?.title || d.title, enterkeyhint: 'search' });
  const results = h('div', { class: 'list' });
  const doSearch = async () => {
    results.replaceChildren(h('div', { class: 'muted' }, 'Buscando…'));
    try {
      const items = await invoke('trakt_search', { query: input.value });
      results.replaceChildren(...items.map((it) => btn(`${it.kind === 'movie' ? '🎬' : '📺'} ${it.title}${it.year ? ` (${it.year})` : ''}`, () => step2(it))));
      if (!items.length) results.append(h('div', { class: 'muted' }, 'Sin resultados en Trakt'));
      else if (document.body.classList.contains('kbd')) focusEl($('.btn', results));
    } catch (e) {
      results.replaceChildren(h('div', { class: 'notice' }, errMsg(e)));
    }
  };
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); doSearch(); } });

  const step2 = (it) => {
    let season = current?.trakt_id === it.trakt_id ? current.season : guessSeason(d.title);
    let offset = current?.trakt_id === it.trakt_id ? current.episode_offset : 0;
    let absolute = current?.trakt_id === it.trakt_id ? !!current.absolute : d.episodes.length > 30 && season === 1;
    const absBtn = btn(absolute ? 'Sí' : 'No', () => { absolute = !absolute; absBtn.textContent = absolute ? 'Sí' : 'No'; absBtn.classList.toggle('on', absolute); }, `toggle${absolute ? ' on' : ''}`);
    const sv = h('span', { class: 'val' }, season), ov = h('span', { class: 'val' }, offset);
    const stepper = (get, set, el, min) => h('span', { class: 'stepper' },
      btn('−', () => { set(Math.max(min, get() - 1)); el.textContent = get(); }, 'small'), el,
      btn('+', () => { set(get() + 1); el.textContent = get(); }, 'small'));
    const box = $('.modal', $('#modal-root .modal-back:last-child'));
    box.replaceChildren(
      h('h2', {}, `${it.title}${it.year ? ` (${it.year})` : ''}`),
      it.kind === 'show' ? h('div', {},
        h('div', { class: 'field' }, h('span', { class: 'lbl' }, 'Temporada en Trakt'), stepper(() => season, (v) => (season = v), sv, 0)),
        h('div', { class: 'field' }, h('span', { class: 'lbl' }, 'Desfase de episodios'), stepper(() => offset, (v) => (offset = v), ov, -2000)),
        h('div', { class: 'field' }, h('span', { class: 'lbl' }, 'Numeración continua'), absBtn, h('div', { class: 'hint' }, 'Actívalo si jkanime numera todos los episodios seguidos (One Piece, Naruto…) y Trakt los divide en temporadas.')),
        h('p', { class: 'muted' }, 'Episodio en Trakt = episodio de jkanime + desfase. Útil cuando jkanime numera seguido varias temporadas.')) : h('p', { class: 'muted' }, 'Se registrará como película.'),
      h('div', { class: 'row-btns' },
        btn('Guardar', async () => {
          const link = { kind: it.kind, trakt_id: it.trakt_id, trakt_slug: it.slug, title: it.title, year: it.year, season, episode_offset: offset, tmdb: it.tmdb ?? null, absolute, auto: false };
          await invoke('trakt_link', { slug: d.slug, link });
          closeModal();
          toast('Vinculado con Trakt');
          onSaved(link);
        }, 'primary', { 'data-autofocus': true }),
        btn('Volver', () => { closeModal(); openTraktLink(d, current, onSaved); })));
    focusEl($('[data-autofocus]', box));
  };

  openModal([
    h('h2', {}, 'Vincular con Trakt'),
    h('div', { class: 'searchbox' }, input, btn('Buscar', doSearch, 'primary', { 'data-autofocus': true })),
    results,
    h('div', { class: 'row-btns' },
      current ? btn('Desvincular', async () => { await invoke('trakt_link', { slug: d.slug, link: null }); closeModal(); toast('Desvinculado'); onSaved(null); }) : null,
      btn('Cerrar', () => closeModal())),
  ]);
  doSearch();
}

function guessSeason(title) {
  const m = title.match(/(?:season|temporada)\s*(\d+)|(\d+)(?:nd|rd|th|st)\s*season|\s(\d+)$/i);
  return m ? +(m[1] || m[2] || m[3]) : 1;
}

// ============================================================ Ajustes

async function renderSettings(_m, token) {
  const [s, info, tk] = await Promise.all([invoke('get_settings'), invoke('app_info'), invoke('trakt_status')]);
  if (token !== renderToken) return;
  state.settings = s;
  const save = async (msg = 'Guardado') => {
    try { await invoke('save_settings', { settings: s }); toast(msg); } catch (e) { toast(errMsg(e), true); }
  };
  const toggle = (obj, key, label, hint) => {
    const b = btn(obj[key] ? 'Sí' : 'No', () => { obj[key] = !obj[key]; b.textContent = obj[key] ? 'Sí' : 'No'; b.classList.toggle('on', obj[key]); save(); }, `toggle${obj[key] ? ' on' : ''}`, { dataset: { key: `set:${key}` } });
    return field(label, b, hint);
  };
  const text = (obj, key, label, hint, type = 'text', after) => {
    const i = h('input', { class: 'input small focusable', type, value: obj[key] ?? '', autocomplete: 'off', spellcheck: 'false', dataset: { key: `set:${key}` } });
    const commit = async () => {
      const v = i.value.trim();
      if (v === (obj[key] ?? '')) return;
      obj[key] = v;
      await save();
      after?.();
    };
    i.addEventListener('change', commit);
    i.addEventListener('blur', commit);
    i.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); i.blur(); } });
    return field(label, i, hint);
  };
  const choice = (obj, key, label, options, hint) => {
    const cur = () => (options.find(([v]) => v === obj[key]) || options[0])[1];
    const b = btn(cur(), async () => { const v = await pick(label, options, obj[key]); if (v != null) { obj[key] = v; b.textContent = cur(); save(); } }, '', { dataset: { key: `set:${key}` } });
    return field(label, b, hint);
  };
  const field = (label, control, hint) => h('div', { class: 'field' }, h('span', { class: 'lbl' }, label), control, hint ? h('div', { class: 'hint' }, hint) : null);

  // --- Trakt
  const traktBox = h('div');
  const drawTrakt = (st) => {
    traktBox.replaceChildren(...[
      field('Estado', h('span', {}, st.connected ? `Conectado${st.username ? ` como ${st.username}` : ''}` : st.configured ? 'Sin conectar: pulsa «Vincular con Trakt», escanea el QR con el móvil y aprueba' : 'Falta el Client ID de Trakt')),
      !st.configured ? h('p', { class: 'muted' }, 'Esta versión no trae Client ID de Trakt integrado. Pulsa «Configurar desde el móvil», crea una app en Trakt desde el teléfono y pega su Client ID. Sólo hace falta una vez.') : null,
      h('div', { class: 'row-btns', style: { margin: '10px 0' } },
        st.connected
          ? btn('Desvincular cuenta', async () => { if (await confirmBox('¿Desvincular la cuenta de Trakt?', 'Desvincular')) { await invoke('trakt_logout'); drawTrakt(await invoke('trakt_status')); } }, '', { dataset: { key: 'trakt:logout' } })
          : st.configured
            ? btn('Vincular con Trakt', () => traktConnect(async () => drawTrakt(await invoke('trakt_status'))), 'accent', { dataset: { key: 'trakt:connect' } })
            : btn('Configurar desde el móvil', () => phoneSetup(), 'accent', { dataset: { key: 'trakt:phone' } })),
    ].filter(Boolean));
  };
  drawTrakt(tk);

  // --- Real-Debrid
  const rdBox = h('div', {}, h('p', { class: 'muted' }, 'Comprobando…'));
  const drawRd = (r) => {
    const estado = r.connected
      ? 'Conectado como ' + r.username + (r.premium ? ' · premium' : ' · sin premium (no funcionará)') + (r.expiration ? ' · hasta ' + new Date(r.expiration).toLocaleDateString('es-ES') : '')
      : (r.error ? 'Error: ' + r.error : 'Sin vincular');
    rdBox.replaceChildren(
      field('Estado', h('span', {}, estado)),
      h('div', { class: 'row-btns', style: { margin: '10px 0' } },
        r.connected
          ? btn('Desvincular Real-Debrid', async () => { if (await confirmBox('¿Desvincular Real-Debrid?', 'Desvincular')) { await invoke('rd_logout'); router(); } }, '', { dataset: { key: 'rd:logout' } })
          : btn('Vincular Real-Debrid (código QR)', () => rdConnect(() => router()), 'accent', { dataset: { key: 'rd:connect' } })),
    );
  };
  invoke('rd_status').then(drawRd).catch((e) => drawRd({ connected: false, error: errMsg(e) }));

  const scraperInfo = h('span', {}, `versión ${info.scraper_version} (${info.scraper_source})`);
  // Servidores de vídeo con scraper propio (sólo para consultar).
  const hostsBox = h('div', { class: 'chips hosts' });
  const drawHosts = () => invoke('hosts_list').then((list) => hostsBox.replaceChildren(...list.map((x) =>
    h('span', { class: 'chip', title: x.updated ? 'Actualizado desde el repositorio' : 'Incluido en la app' }, x.name, ' ', h('b', {}, `v${x.version}${x.updated ? ' ↑' : ''}`))))).catch(() => {});
  drawHosts();
  // Cómo le va a cada servidor (orden de prueba y registro de fallos).
  const statsBox = h('div', { class: 'srv-stats' }, h('p', { class: 'muted' }, 'Cargando…'));
  const drawStats = () => invoke('server_stats').then((st) => {
    const rows = st.servers.map((x) => h('div', { class: 'srv-row focusable', tabindex: 0, title: x.last_error || '' },
      h('span', { class: 'srv-name' }, x.name),
      h('span', { class: 'srv-bar' }, h('i', { style: { width: `${Math.round(x.score * 100)}%` } })),
      h('span', { class: 'srv-num' }, `${Math.round(x.score * 100)} %`),
      h('span', { class: 'muted' }, `${x.ok} bien · ${x.fail} ${x.fail === 1 ? 'fallo' : 'fallos'}${x.limited ? ` · ${x.limited} ${x.limited === 1 ? 'límite' : 'límites'}` : ''}${x.avg_ms > 0 ? ` · ${(x.avg_ms / 1000).toFixed(1)} s` : ''}`),
      x.limited_now ? h('span', { class: 'badge' }, 'límite') : null));
    statsBox.replaceChildren(
      rows.length ? h('div', {}, ...rows) : h('p', { class: 'muted' }, 'Aún no hay datos: se irán guardando al ver episodios.'),
      h('p', { class: 'muted' }, `Registro de fallos (${st.log_entries} ${st.log_entries === 1 ? 'entrada' : 'entradas'}): ${st.log_path}`),
      h('div', { class: 'row-btns', style: { margin: '10px 0' } },
        btn('Ver registro de fallos', async () => {
          const t = await invoke('server_log');
          const lines = t ? t.split('\n') : ['Sin fallos registrados.'];
          openModal([h('h2', {}, 'Fallos de servidores'), h('ol', { class: 'log-list' }, lines.map((l) => h('li', { class: `focusable${l.includes('[FALLO]') ? ' err' : ''}`, tabindex: 0 }, l))), h('div', { class: 'row-btns' }, btn('Cerrar', () => closeModal(), 'primary', { 'data-autofocus': true }))]);
        }, '', { dataset: { key: 'srv:log' } }),
        btn('Borrar estadísticas', async () => { if (await confirmBox('¿Borrar las estadísticas y el registro de fallos de los servidores?', 'Borrar')) { await invoke('server_stats_reset'); drawStats(); } }, '', { dataset: { key: 'srv:reset' } })));
  }).catch((e) => statsBox.replaceChildren(h('p', { class: 'muted' }, errMsg(e))));
  drawStats();

  setView(h('div', { class: 'page settings' },
    h('h1', {}, 'Ajustes'),
    h('section', { class: 'section' }, h('h2', {}, 'Configurar desde el móvil'),
      h('p', { class: 'muted' }, 'Escanea un QR con el teléfono y escribe ahí las claves (TMDB, Real-Debrid, Trakt) en vez de con el mando. El móvil tiene que estar en la misma red wifi.'),
      h('div', { class: 'row-btns', style: { margin: '10px 0' } }, btn('Abrir configuración en el móvil', () => phoneSetup(), 'accent', { dataset: { key: 'set:phone' } }))),
    h('section', { class: 'section' }, h('h2', {}, 'Reproducción'),
      choice(s, 'preferred_lang', 'Idioma preferido', [['JAP', 'Japonés subtitulado'], ['LAT', 'Español latino']]),
      choice(s, 'resolve_mode', 'Cómo obtener el vídeo', [['auto', 'Scrapers propios (recomendado)'], ['embed', 'Reproductor web del servidor']],
        'Scrapers propios: cada servidor tiene el suyo (ver «Servidores de vídeo soportados»).'),
      toggle(s, 'autoplay_next', 'Reproducir el siguiente episodio automáticamente'),
      info.platform === 'android' ? toggle(s, 'native_player', 'Reproductor nativo (ExoPlayer)', 'Recomendado en Android TV: va más fluido y gestiona él mismo el colchón. Si un vídeo falla, se prueba el reproductor integrado.') : null,
      toggle(s, 'skip_intro', 'Botón «Saltar intro» y «Saltar resumen»', 'Tiempos de AniSkip (específica de anime, por MyAnimeList) y, si no tiene el episodio, de IntroDB. En los créditos aparece el siguiente episodio.'),
      toggle(s, 'skip_intro_auto', 'Saltar la intro y el resumen automáticamente'),
      choice(s, 'watched_threshold', 'Marcar como visto al llegar al', [[70, '70 %'], [80, '80 %'], [85, '85 %'], [90, '90 %'], [95, '95 %']])),
    h('section', { class: 'section' }, h('h2', {}, 'Real-Debrid (opcional)'),
      h('p', { class: 'muted' }, 'Si está activo y vinculado, el reproductor prueba primero todos los servidores a través de Real-Debrid (verás «Abriendo con Real-Debrid: servidor …»). Si ninguno funciona, vuelve a probarlos sin Real-Debrid.'),
      toggle(s, 'realdebrid_enabled', 'Usar Real-Debrid para reproducir'),
      toggle(s, 'realdebrid_prefer_hls', 'Versión ligera (HLS de Real-Debrid)', 'Real-Debrid convierte el vídeo a H.264. Actívalo si el vídeo se corta aunque la barra gris vaya muy por delante: el original puede ser demasiado pesado de decodificar (H.265, 10 bits).'),
      rdBox,
      text(s, 'realdebrid_token', 'Token de API (alternativa al QR)', 'Lo tienes en real-debrid.com/apitoken.', 'password')),
    h('section', { class: 'section' }, h('h2', {}, 'Trakt.tv'),
      h('p', { class: 'muted' }, 'Pulsa «Vincular con Trakt», escanea el QR con el móvil y aprueba. No hay que escribir nada en la tele.'),
      traktBox,
      toggle(s.trakt, 'scrobble', 'Scrobble (enviar lo que estás viendo)'),
      toggle(s.trakt, 'sync_watched', 'Traer episodios vistos desde Trakt'),
      (() => {
        const adv = h('div', { hidden: !tk.custom },
          text(s.trakt, 'client_id', 'Client ID propio', 'Sólo si quieres usar tu propia app de Trakt en vez de la integrada. Se guarda al salir del campo.', 'text', async () => drawTrakt(await invoke('trakt_status'))),
          text(s.trakt, 'client_secret', 'Client Secret (opcional)', 'Ponlo si tu app de Trakt lo muestra.', 'password', async () => drawTrakt(await invoke('trakt_status'))));
        const b = btn(tk.custom ? 'Ocultar opciones avanzadas' : 'Opciones avanzadas', () => { adv.hidden = !adv.hidden; b.textContent = adv.hidden ? 'Opciones avanzadas' : 'Ocultar opciones avanzadas'; }, '', { dataset: { key: 'trakt:adv' } });
        return h('div', {}, h('div', { class: 'row-btns', style: { margin: '10px 0' } }, b), adv);
      })()),
    h('section', { class: 'section' }, h('h2', {}, 'Fichas de episodios (TMDB)'),
      h('p', { class: 'muted' }, 'Con una clave gratuita de themoviedb.org (Ajustes → API) cada episodio muestra su captura y la sinopsis en español. Sin ella se usan los títulos y sinopsis de Trakt.'),
      text(s, 'tmdb_api_key', 'Clave API o token de TMDB', null, 'password')),
    h('section', { class: 'section' }, h('h2', {}, 'Scraper de jkanime'),
      field('Definición', scraperInfo),
      toggle(s, 'scraper_auto_update', 'Buscar actualizaciones del scraper', 'Si jkanime cambia, basta con actualizar scraper/jkanime.json en el repositorio.'),
      text(s, 'scraper_update_url', 'URL de actualización', null, 'url'),
      h('div', { class: 'row-btns', style: { margin: '10px 0' } },
        btn('Buscar actualización', async () => { try { toast(await invoke('scraper_update')); const i = await invoke('app_info'); scraperInfo.textContent = `versión ${i.scraper_version} (${i.scraper_source})`; state.homeAt = 0; drawHosts(); } catch (e) { toast(errMsg(e), true); } }, '', { dataset: { key: 'scr:update' } }),
        btn('Restaurar el de fábrica', async () => { await invoke('scraper_reset'); const i = await invoke('app_info'); scraperInfo.textContent = `versión ${i.scraper_version} (${i.scraper_source})`; drawHosts(); toast('Restaurado'); }, '', { dataset: { key: 'scr:reset' } }))),
    h('section', { class: 'section' }, h('h2', {}, 'Servidores de vídeo soportados'),
      h('p', { class: 'muted' }, 'Cada servidor tiene su propio scraper y se actualiza junto con el de jkanime. Los demás se intentan con un extractor genérico.'),
      info.data_dir ? h('p', { class: 'muted' }, `Archivos editables: ${info.data_dir}${info.data_dir.includes('\\') ? '\\' : '/'}scraper (jkanime.json y hosts${info.data_dir.includes('\\') ? '\\' : '/'}*.json). Si los editas, se usan en lugar de los incluidos.`) : null,
      hostsBox),
    h('section', { class: 'section' }, h('h2', {}, 'Qué servidores funcionan mejor'),
      h('p', { class: 'muted' }, 'La app apunta cada intento y prueba primero, dentro de tu idioma, los servidores que mejor han funcionado. Si uno avisa de un límite (de visionados o de ancho de banda) no se considera peor: sólo pasa al final durante 3 horas. Los fallos se guardan en un registro para mejorar los scrapers.'),
      statsBox),
    (info.platform === 'android' || info.platform === 'windows') ? h('section', { class: 'section' }, h('h2', {}, 'Actualizaciones de la app'),
      h('p', { class: 'muted' }, `Versión instalada: ${info.version}. Las versiones nuevas se buscan en el repositorio de GitHub.`),
      toggle(s, 'app_auto_update', 'Avisar de versiones nuevas', 'Al abrir la app, como mucho una vez cada 6 horas.'),
      toggle(s, 'app_update_betas', 'Incluir versiones beta', 'Las beta llegan antes, pero pueden tener fallos.'),
      h('div', { class: 'row-btns', style: { margin: '10px 0' } }, btn('Buscar actualización', () => checkAppUpdate(true), '', { dataset: { key: 'upd:check' } }))) : null,
    h('section', { class: 'section' }, h('h2', {}, 'Acerca de'),
      h('p', { class: 'muted' }, `Ani ${info.version} · ${info.platform} · fuente: ${info.base_url}`),
      info.data_dir ? h('p', { class: 'muted' }, `Datos guardados en: ${info.data_dir}`) : null)));
  restoreFocus();
}

// ============================================================ Actualizar la app

/** Busca una versión nueva en GitHub y la ofrece. `manual`: avisa también si no hay. */
async function checkAppUpdate(manual = false) {
  let u;
  try {
    u = await invoke('update_check');
  } catch (e) {
    if (manual) toast(`No se pudo comprobar: ${errMsg(e)}`, true);
    return;
  }
  if (!u.available) {
    if (manual) toast(`Tienes la última versión (${u.current}).`);
    return;
  }
  const mb = u.size ? ` · ${(u.size / 1048576).toFixed(0)} MB` : '';
  const notes = (u.notes || '').split('\n').map((l) => l.trim()).filter(Boolean).slice(0, 12);
  const status = h('p', { class: 'muted' });
  const go = btn('Actualizar ahora', async () => {
    go.disabled = true;
    status.textContent = 'Descargando…';
    try {
      const msg = await invoke('update_install', { url: u.asset_url });
      status.textContent = msg;
    } catch (e) {
      status.textContent = errMsg(e);
      go.disabled = false;
    }
  }, 'primary', { 'data-autofocus': true });
  openModal([
    h('h2', {}, `Nueva versión ${u.version}${u.prerelease ? ' (beta)' : ''}`),
    h('p', { class: 'muted' }, `Tienes la ${u.current}${mb}.${state.info?.platform === 'android' ? ' Se abrirá el instalador de Android: confirma «Actualizar».' : ' La app se cerrará y se abrirá la versión nueva.'}`),
    notes.length ? h('ul', { class: 'log-list' }, notes.map((l) => h('li', { class: 'focusable', tabindex: 0 }, l.replace(/^[-*]\s*/, '')))) : null,
    status,
    h('div', { class: 'row-btns' }, go, btn('Más tarde', () => closeModal())),
  ]);
}

// ============================================================ Configurar desde el móvil

async function phoneSetup() {
  let r;
  try {
    r = await invoke('phone_setup_start');
  } catch (e) {
    toast(errMsg(e), true);
    return;
  }
  let stopped = false;
  let saves = r.saves;
  let changed = false;
  const status = h('p', { class: 'muted' }, 'Esperando a que guardes desde el móvil…');
  openModal([
    h('h2', {}, 'Configurar desde el móvil'),
    h('div', { class: 'qr-wrap' }, h('div', { html: r.qr_svg }), h('div', {},
      h('p', {}, '1. Conecta el móvil a la misma wifi.'),
      h('p', {}, '2. Escanea el QR y rellena lo que quieras.'),
      h('p', {}, '3. Pulsa «Guardar en la app».'),
      h('p', { class: 'muted' }, 'O abre en el navegador del móvil:'),
      h('div', { class: 'code small' }, r.url),
      !r.lan ? h('p', { class: 'muted' }, 'Aviso: no se ha detectado la red local.') : null,
      h('p', { class: 'muted' }, 'El enlace caduca en 10 minutos.'),
      status)),
    h('div', { class: 'row-btns', style: { marginTop: '16px' } }, btn('Hecho', () => closeModal(), 'primary', { 'data-autofocus': true })),
  ], {
    onClose: () => {
      stopped = true;
      invoke('phone_setup_stop').catch(() => {});
      if (changed && (location.hash || '').startsWith('#/ajustes')) router();
    },
  });
  const tick = async () => {
    if (stopped) return;
    try {
      const n = await invoke('phone_setup_poll');
      if (n > saves) {
        saves = n;
        changed = true;
        status.textContent = '¡Guardado! Puedes seguir cambiando cosas o pulsar «Hecho».';
        toast('Ajustes guardados desde el móvil');
      }
    } catch { /* sigue */ }
    setTimeout(tick, 2000);
  };
  setTimeout(tick, 2000);
}

// ============================================================ Trakt: vincular cuenta (QR)

function traktConnect(onDone) {
  return qrConnect({
    title: 'Vincular con Trakt',
    start: 'trakt_device_start',
    poll: 'trakt_device_poll',
    steps: ['1. Escanea el código QR con el móvil.', '2. Inicia sesión en Trakt y pulsa «Yes».'],
    done: (r) => '¡Trakt vinculado' + (r.username ? ' como ' + r.username : '') + '!',
    onDone,
  });
}

function rdConnect(onDone) {
  return qrConnect({
    title: 'Vincular Real-Debrid',
    start: 'rd_device_start',
    poll: 'rd_device_poll',
    steps: ['1. Escanea el código QR con el móvil.', '2. Inicia sesión en Real-Debrid y autoriza la app.'],
    done: (r) => '¡Real-Debrid vinculado' + (r.username ? ' como ' + r.username : '') + '!',
    onDone,
  });
}

/** Vinculación por código de dispositivo con QR (pensado para la TV). */
async function qrConnect({ title, start, poll, steps, done, onDone }) {
  let dc;
  try {
    dc = await invoke(start);
  } catch (e) {
    toast(errMsg(e), true);
    return;
  }
  let stopped = false;
  const status = h('p', { class: 'muted' }, 'Esperando a que apruebes en el móvil…');
  openModal([
    h('h2', {}, title),
    h('div', { class: 'qr-wrap' }, h('div', { html: dc.qr_svg }), h('div', {},
      ...steps.map((t) => h('p', {}, t)),
      h('p', { class: 'muted' }, 'O entra en ' + dc.verification_url + ' y escribe:'),
      h('div', { class: 'code' }, dc.user_code),
      status)),
    h('div', { class: 'row-btns', style: { marginTop: '16px' } }, btn('Cancelar', () => closeModal(), '', { 'data-autofocus': true })),
  ], { onClose: () => { stopped = true; } });

  let interval = (dc.interval || 5) * 1000;
  const deadline = Date.now() + dc.expires_in * 1000;
  const tick = async () => {
    if (stopped) return;
    if (Date.now() > deadline) { status.textContent = 'El código ha caducado. Cierra y vuelve a intentarlo.'; return; }
    try {
      const r = await invoke(poll);
      if (r.status === 'done') {
        stopped = true;
        closeModal();
        toast(done(r));
        onDone?.();
        return;
      }
      if (r.status === 'slow_down') interval += 1000;
      if (r.status === 'denied') { status.textContent = 'Has rechazado el acceso.'; return; }
      if (r.status === 'expired') { status.textContent = 'El código ha caducado.'; return; }
    } catch (e) {
      status.textContent = errMsg(e);
    }
    setTimeout(tick, interval);
  };
  setTimeout(tick, interval);
}

// ============================================================ Reproductor

const player = {
  active: false,
  slug: null,
  ep: 0,
  card: null,
  servers: [],
  serverIdx: 0,
  hls: null,
  info: null,
  idleTimer: null,
  saveTimer: null,
  startAt: 0,
  scrobbled: false,
  nextTimer: null,
  session: 0,
  logLines: [],

  el: () => $('#player'),
  video: () => $('#video'),

  async open(slug, ep, t) {
    if (this.active && this.slug === slug && this.ep === ep) return;
    // stop() cambia de sesión: la nueva se toma después, si no el episodio
    // siguiente se quedaba en «Conectando con los servidores…» sin avanzar.
    if (this.active) await this.stop(false);
    const session = ++this.session;
    this.active = true;
    this.slug = slug;
    this.ep = ep;
    this.startAt = t || 0;
    this.scrobbled = false;
    const p = this.el();
    p.hidden = false;
    p.classList.remove('embed-mode', 'idle');
    $('#topbar').hidden = true;
    $('#view').hidden = true;
    $('#p-next-card').hidden = true;
    $('#p-skip').hidden = true;
    this.skip = null;
    this.skipDone = {};
    this.skipShown = null;
    this.nextShown = false;
    $('#p-full').hidden = state.info?.platform === 'android';

    const cached = state.animeCache.get(slug)?.details;
    this.card = cached ? { slug, title: cached.title, image: cached.image, kind: cached.kind, status: cached.status } : { slug, title: slug.replace(/-/g, ' ') };
    $('#p-title').textContent = this.card.title;
    $('#p-sub').textContent = `Episodio ${ep}`;
    this.logLines = [];
    this.started = false;
    this.stalls = 0;
    this.statTick = 0;
    $('#player-log').replaceChildren();
    this.log(`Episodio ${ep} de ${this.card.title}`);
    this.status('Buscando servidores…');
    this.showUI();
    focusEl($('#p-play'), { instant: true });

    try {
      this.info = await invoke('episode', { slug, episode: ep });
      if (session !== this.session) return;
      if (!cached && this.info.title) {
        this.card.title = this.info.title.replace(/\s*[-–]?\s*episodio\s*\d+.*$/i, '').trim() || this.card.title;
        $('#p-title').textContent = this.card.title;
      }
      this.skipPromise = this.loadSkip(slug, ep, session);
      // Filemoon no se puede reproducir: ni se lista ni se prueba.
      this.servers = this.info.servers.filter((x) => !/filemoon|moonplayer|bysekoze/i.test(`${x.name} ${x.url}`));
      this.log(`${this.servers.length} servidor(es): ${this.servers.map((x) => x.name).join(', ')}`);
      $('#p-next').disabled = !this.info.has_next;
      $('#p-prev').disabled = !this.info.has_prev;
      await this.tryServers(0, session);
    } catch (e) {
      if (session === this.session) this.status('No se pudo cargar el episodio: ' + errMsg(e), true);
    }
  },

  /** Registro visible de cada intento (pantalla de carga y botón «Registro»). */
  log(msg, cls = '') {
    const t = new Date().toLocaleTimeString('es-ES', { hour: '2-digit', minute: '2-digit', second: '2-digit' });
    this.logLines.push({ t, msg, cls });
    const ol = $('#player-log');
    ol.append(h('li', { class: cls }, msg));
    while (ol.children.length > 8) ol.firstChild.remove();
    console.info('[reproductor]', msg);
  },

  showLog(onClose) {
    const lines = this.logLines.length ? this.logLines : [{ t: '', msg: 'Todavía no hay intentos.', cls: '' }];
    const close = () => { closeModal(); if (onClose) onClose(); };
    openModal([
      h('h2', {}, 'Registro de reproducción'),
      // Cada línea es enfocable para poder recorrer el registro con el mando (arriba/abajo).
      h('ol', { class: 'logbox' }, lines.map((l) => h('li', { class: `${l.cls} focusable`, tabindex: 0 }, `${l.t}  ${l.msg}`))),
      h('div', { class: 'row-btns' },
        btn(onClose ? 'Seguir viendo' : 'Cerrar', close, 'primary', { 'data-autofocus': true }),
        onClose ? btn('Servidores', () => { closeModal(); this.openServers(onClose); }) : null),
    ]);
  },

  /**
   * Fase 1: si Real-Debrid está activo, todos los servidores por Real-Debrid.
   * Fase 2: todos los servidores sin Real-Debrid (scrapers propios).
   * Los que sólo ofrecen su reproductor web (embed) quedan para el final.
   */
  async tryServers(from, session, single = false) {
    const embeds = [];
    const list = (single ? [this.servers[from]] : this.servers.slice(from)).filter(Boolean);
    const label = (s) => `${s.name}${s.lang ? ` (${s.lang})` : ''}`;
    if (!list.length) {
      this.log('Este episodio no tiene servidores.', 'err');
    }
    let rd = false;
    try { rd = await invoke('rd_enabled'); } catch { rd = false; }
    if (session !== this.session) return;

    if (rd) {
      this.log(`Real-Debrid activo: probando ${list.length} servidor(es) por Real-Debrid.`, 'rd');
      const unsupported = [];
      for (const s of list) {
        if (session !== this.session) return;
        this.status(`Abriendo con Real-Debrid: servidor ${label(s)}…`);
        try {
          const r = await invoke('resolve', { url: s.url, slug: this.slug, episode: this.ep, rd: true });
          if (session !== this.session) return;
          this.log(`Real-Debrid · ${label(s)}: enlace obtenido (${r.kind}).`, 'rd');
          if (await this.load(r, session, `Real-Debrid · ${label(s)}`)) { this.serverIdx = this.servers.indexOf(s); this.via = r.via; return; }
        } catch (e) {
          // Los servidores que Real-Debrid no admite (p. ej. los de jkanime) se resumen en una línea.
          const m = errMsg(e);
          if (/no es compatible|no lo admite/i.test(m)) unsupported.push(s.name);
          else this.log(`Real-Debrid · ${label(s)}: ${m}`, 'err');
        }
      }
      if (unsupported.length) this.log(`Real-Debrid no admite: ${[...new Set(unsupported)].join(', ')}.`, 'rd');
      if (session !== this.session) return;
      this.log('Real-Debrid no pudo con ningún servidor; ahora sin Real-Debrid.', 'rd');
    }

    // Cada intento se apunta: así se prueban antes los servidores que mejor
    // funcionan y los fallos quedan en el registro para mejorar los scrapers.
    const report = (s, ok, stage, mark, t0) => {
      const error = ok ? null : this.logLines.slice(mark).filter((l) => l.cls === 'err').map((l) => l.msg).join(' | ');
      invoke('server_report', { name: s.name, url: s.url, ok, error, stage, slug: this.slug, episode: this.ep, ms: Date.now() - t0 }).catch(() => {});
    };
    for (const s of list) {
      if (session !== this.session) return;
      this.status(`Abriendo servidor ${label(s)}…`);
      const mark = this.logLines.length;
      const t0 = Date.now();
      try {
        const r = await invoke('resolve', { url: s.url, slug: this.slug, episode: this.ep, rd: false, server: s.name });
        if (session !== this.session) return;
        if (r.kind === 'embed') {
          this.log(`${label(s)}: sólo reproductor web. ${r.via.replace(/^embed\s*/, '')}`, 'err');
          report(s, false, 'resolver', mark, t0);
          embeds.push([this.servers.indexOf(s), r]);
          continue;
        }
        this.log(`${label(s)}: enlace obtenido vía ${r.via} (${r.kind}).`);
        if (await this.load(r, session, label(s))) { report(s, true, 'reproducir', mark, t0); this.serverIdx = this.servers.indexOf(s); this.via = r.via; return; }
        if (session !== this.session) return;
        report(s, false, `reproducir (${r.via})`, mark, t0);
      } catch (e) {
        this.log(`${label(s)}: ${errMsg(e)}`, 'err');
        if (session === this.session) report(s, false, 'resolver', mark, t0);
      }
    }
    if (session !== this.session) return;
    if (embeds.length) {
      const [i, r] = embeds[0];
      this.serverIdx = i;
      this.log(`Se abre el reproductor web de ${label(this.servers[i])}.`);
      this.loadEmbed(r);
      return;
    }
    this.status('Ningún servidor ha funcionado. Mira «Registro» o prueba otro en «Servidores».', true);
  },

  /** Android TV: reproduce con ExoPlayer. Devuelve true si se ha visto (o se ha salido). */
  async playNative(r, session, name) {
    // Los tiempos de IntroDB se pasan al abrir: se esperan un momento.
    if (this.skipPromise) await Promise.race([this.skipPromise, new Promise((ok) => setTimeout(ok, 3000))]);
    const sk = this.skip || {};
    const args = {
      url: r.original, headers: r.headers || {}, kind: r.kind,
      title: this.card.title, subtitle: `Episodio ${this.ep} · ${name}`,
      start: this.startAt || 0,
      intro_start: sk.intro ? sk.intro.start : -1, intro_end: sk.intro ? sk.intro.end : -1,
      recap_start: sk.recap ? sk.recap.start : -1, recap_end: sk.recap ? sk.recap.end : -1,
      has_next: !!this.info?.has_next && state.settings?.autoplay_next !== false, has_prev: !!this.info?.has_prev,
      // Para que el reproductor guarde el progreso (y Trakt) por su cuenta.
      card: this.card, episode: this.ep,
    };
    this.log(`Abriendo ${name} en el reproductor nativo (ExoPlayer)…`);
    this.status(`Reproduciendo ${name}…`);
    invoke('trakt_scrobble', { slug: this.slug, episode: this.ep, action: 'start', progress: 0, card: this.card }).catch(() => {});
    let res;
    try {
      res = await invoke('native_play', { args });
    } catch (e) {
      this.log(`Reproductor nativo: ${errMsg(e)}`, 'err');
      return false;
    }
    if (session !== this.session) return true;
    if (res.action === 'error') {
      this.log(`Reproductor nativo: ${res.message || 'error'}`, 'err');
      if (!res.position) return false;
    }
    this.startAt = 0;
    if (res.duration > 0 && res.position > 3) {
      let became = false;
      try {
        became = await invoke('save_progress', { card: this.card, episode: this.ep, position: res.position, duration: res.duration });
      } catch (e) { console.warn(e); }
      state.homeAt = 0;
      const pr = res.action === 'ended' ? 100 : (res.position / res.duration) * 100;
      // Si ya pasó del 80 % mientras se veía, el reproductor lo marcó en Trakt
      // por su cuenta; aquí sólo se cierra el «viendo ahora» sin repetirlo.
      const doneBefore = pr >= 80 && !became;
      if (doneBefore) this.log('Trakt: guardado como visto durante la reproducción.', 'ok');
      else invoke('trakt_scrobble', { slug: this.slug, episode: this.ep, action: 'stop', progress: pr, card: this.card })
        .then((w) => { if (w) this.log(`Trakt: ${pr >= 80 ? 'marcado como visto' : 'detenido'} · ${w}`, 'ok'); })
        .catch((e) => this.log(`Trakt: ${errMsg(e)}`, 'err'));
    }
    invoke('trakt_sync_started').catch(() => {});
    this.log(`Reproductor nativo cerrado (${res.action}) en ${fmtTime(res.position)}.`, 'ok');
    // Botones «Servidores» y «Registro» del reproductor nativo: se muestran
    // aquí y se sigue por donde iba.
    if (res.action === 'servers' || res.action === 'log') {
      this.startAt = res.position || 0;
      this.status(`En pausa en ${fmtTime(res.position || 0)} · ${name}`);
      const resume = () => { if (session === this.session) this.playNative(r, session, name); };
      if (res.action === 'servers') this.openServers(resume);
      else this.showLog(resume);
      return true;
    }
    const go = res.action === 'next' || (res.action === 'ended' && this.info?.has_next && state.settings?.autoplay_next);
    if (go) { this.goEpisode(1); return true; }
    if (res.action === 'prev') { this.goEpisode(-1); return true; }
    // Atrás: se sale también del reproductor de la app (vuelve a la ficha).
    history.back();
    return true;
  },

  /** Prueba el stream por el protocolo interno y, si falla, por el servidor local. */
  async load(r, session, name) {
    if (state.info?.platform === 'android' && state.settings?.native_player !== false && r.kind !== 'embed') {
      if (await this.playNative(r, session, name)) return true;
      this.log('Se prueba con el reproductor integrado.');
    }
    const base = streamBase();
    const internal = r.path && base ? base + r.path : null;
    const cands = [];
    // Primero el servidor local (transmite de forma continua y fuera del hilo de la
    // interfaz); el protocolo interno queda de reserva si el puerto local falla.
    cands.push(['servidor local', r.url]);
    if (internal) cands.push(['protocolo interno', internal]);
    for (const [how, url] of cands) {
      if (session !== this.session) return false;
      const res = await this.loadUrl({ ...r, url }, session);
      if (res === true) {
        this.how = how;
        this.log(`Reproduciendo ${name} vía ${r.via} (${how}).`, 'ok');
        $('#p-sub').textContent = `Episodio ${this.ep} · ${name} · ${r.via}`;
        return true;
      }
      this.log(`${name}: no se pudo reproducir por ${how}: ${res}`, 'err');
    }
    return false;
  },

  /** Si el vídeo MP4 da error a mitad, se recarga en el mismo punto (hasta 4 veces). */
  watchMp4(v, url, session) {
    let tries = 0;
    const onErr = () => {
      if (session !== this.session || !v.duration) return v.removeEventListener('error', onErr);
      if (++tries > 4) { this.log('El vídeo sigue fallando: prueba otro servidor.', 'err'); this.status('Error de reproducción, cambia de servidor', true); return; }
      const at = v.currentTime;
      this.log(`Error a mitad del vídeo, reanudando en ${fmtTime(at)} (intento ${tries})…`, 'err');
      setTimeout(() => {
        if (session !== this.session) return;
        v.src = url;
        v.load();
        v.addEventListener('loadedmetadata', () => { v.currentTime = at; v.play().catch(() => {}); }, { once: true });
      }, 1000 * tries);
    };
    v.addEventListener('error', onErr);
  },

  loadUrl(r, session) {
    return new Promise((resolve) => {
      const v = this.video();
      this.destroyMedia();
      $('#embed').hidden = true;
      this.el().classList.remove('embed-mode');
      v.hidden = false;
      let settled = false;
      const done = (ok) => { if (settled) return; settled = true; clearTimeout(to); v.removeEventListener('loadedmetadata', onMeta); v.removeEventListener('error', onErr); resolve(ok); };
      const onMeta = () => {
        if (session !== this.session) return done('cancelado');
        if (this.startAt > 5 && v.duration && this.startAt < v.duration - 10) v.currentTime = this.startAt;
        this.startAt = 0;
        v.play().catch(() => {});
        this.status(null);
        done(true);
        if (r.kind !== 'hls') this.watchMp4(v, r.url, session);
      };
      const mediaErr = () => {
        const e = v.error;
        if (!e) return 'error del reproductor';
        const names = { 1: 'cancelado', 2: 'error de red', 3: 'no se pudo decodificar', 4: 'formato no compatible' };
        return `${names[e.code] || 'error ' + e.code}${e.message ? ' (' + e.message + ')' : ''}`;
      };
      const onErr = () => done(mediaErr());
      const to = setTimeout(() => done('tiempo de espera agotado (25 s)'), 25000);
      v.addEventListener('loadedmetadata', onMeta);
      v.addEventListener('error', onErr);
      if (r.kind === 'hls' && window.Hls && Hls.isSupported()) {
        const hls = new Hls({
          enableWorker: true,
          // Colchón amplio para que la reproducción no se corte con redes irregulares.
          // En la tele la memoria para vídeo es menor: un colchón demasiado grande provoca cortes.
          ...(state.info?.platform === 'android'
            ? { maxBufferLength: 45, maxMaxBufferLength: 90, maxBufferSize: 50 * 1000 * 1000, backBufferLength: 20 }
            : { maxBufferLength: 120, maxMaxBufferLength: 600, maxBufferSize: 200 * 1000 * 1000, backBufferLength: 90 }),
          startFragPrefetch: true, fragLoadingMaxRetry: 6, manifestLoadingMaxRetry: 4, levelLoadingMaxRetry: 4,
        });
        this.hls = hls;
        hls.on(Hls.Events.ERROR, (_e, data) => {
          if (!data.fatal) return;
          const why = `HLS ${data.details || data.type}${data.response?.code ? ' ' + data.response.code : ''}`;
          if (!v.duration) done(why);
          else { this.log(`Error durante la reproducción: ${why}`, 'err'); this.status('Error de reproducción, cambia de servidor', true); }
        });
        hls.loadSource(r.url);
        hls.attachMedia(v);
      } else {
        v.src = r.url;
        v.load();
      }
    });
  },

  loadEmbed(r) {
    this.destroyMedia();
    this.video().hidden = true;
    const f = $('#embed');
    f.hidden = false;
    f.src = r.url;
    this.el().classList.add('embed-mode');
    this.status(null);
    toast('Este servidor sólo ofrece su propio reproductor web.');
    // Se cuenta el progreso como "abierto" para Seguir viendo.
    invoke('save_progress', { card: this.card, episode: this.ep, position: 1, duration: 0 }).catch(() => {});
    focusEl($('#p-servers'));
  },

  destroyMedia() {
    const v = this.video();
    if (this.hls) { this.hls.destroy(); this.hls = null; }
    v.pause();
    v.removeAttribute('src');
    v.load();
    $('#embed').src = 'about:blank';
  },

  /** Diagnóstico periódico en el registro: colchón, cortes y fotogramas perdidos. */
  stats() {
    const v = this.video();
    if (!this.started || v.paused) return;
    this.statTick = (this.statTick || 0) + 1;
    if (this.statTick % 3 !== 1) return; // cada ~30 s
    let ahead = 0;
    for (let i = 0; i < v.buffered.length; i++) if (v.buffered.start(i) <= v.currentTime && v.buffered.end(i) >= v.currentTime) ahead = v.buffered.end(i) - v.currentTime;
    const q = v.getVideoPlaybackQuality ? v.getVideoPlaybackQuality() : null;
    const drop = q && q.totalVideoFrames ? ` · fotogramas perdidos ${q.droppedVideoFrames}/${q.totalVideoFrames} (${Math.round((q.droppedVideoFrames / q.totalVideoFrames) * 100)} %)` : '';
    invoke('stream_status').catch(() => null).then((st) => {
      const dl = st?.error ? ` · sin descarga anticipada: ${st.error}` : st ? ` · descargado ${Math.round(st.percent)} % de ${st.total_mb} MB${st.failed ? ' (falló)' : ''}` : ' · sin descarga anticipada';
      this.log(`Estado: ${v.videoWidth}x${v.videoHeight} · colchón ${Math.round(ahead)} s · esperas ${this.stalls || 0}${drop}${dl} · ${this.how || ''}`);
    });
  },

  buffering(on) {
    const box = $('#player-loading');
    box.hidden = !on;
    box.classList.toggle('quiet', on);
    $('.spinner', box).hidden = false;
    $('#player-status').textContent = '';
  },

  status(msg, err = false) {
    const box = $('#player-loading');
    box.classList.remove('quiet');
    box.hidden = !msg;
    if (msg && err) this.log(msg, 'err');
    $('.spinner', box).hidden = !!err;
    $('#player-status').textContent = msg || '';
  },

  async saveProgress() {
    const v = this.video();
    if (!this.active || !v.duration || !isFinite(v.duration) || v.currentTime < 3) return;
    try {
      const became = await invoke('save_progress', { card: this.card, episode: this.ep, position: v.currentTime, duration: v.duration });
      if (became) state.homeAt = 0;
    } catch (e) {
      console.warn(e);
    }
  },

  scrobble(action) {
    const v = this.video();
    if (!v.duration) return;
    const pr = (v.currentTime / v.duration) * 100;
    const names = { start: 'viendo ahora', pause: 'en pausa', stop: pr >= 80 ? 'marcado como visto' : 'detenido' };
    invoke('trakt_scrobble', { slug: this.slug, episode: this.ep, action, progress: pr, card: this.card })
      .then((what) => { if (what) this.log(`Trakt: ${names[action] || action} · ${what}`, 'ok'); })
      .catch((e) => {
        this.log(`Trakt: ${errMsg(e)}`, 'err');
        if (action === 'start') toast('Trakt: ' + errMsg(e), true);
      });
  },

  async stop(navigate = true) {
    await this.saveProgress();
    if (this.scrobbled) this.scrobble('stop');
    invoke('trakt_sync_started').catch(() => {});
    clearInterval(this.saveTimer);
    clearTimeout(this.nextTimer);
    this.destroyMedia();
    this.active = false;
    this.session++;
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    if (navigate) history.back();
  },

  close() {
    if (!this.active) return;
    this.stop(false);
    this.active = false;
    const p = this.el();
    p.hidden = true;
    $('#topbar').hidden = false;
    $('#view').hidden = false;
    state.homeAt = Math.min(state.homeAt, Date.now() - 4 * 60 * 1000); // refresca "Seguir viendo"
  },

  goEpisode(delta) {
    const n = this.ep + delta;
    if (n < 1) return;
    this.saveProgress();
    location.replace(`#/ver/${encodeURIComponent(this.slug)}/${n}`);
  },

  showUI() {
    const p = this.el();
    p.classList.remove('idle');
    clearTimeout(this.idleTimer);
    this.idleTimer = setTimeout(() => {
      const v = this.video();
      if (!v.paused && !$('.modal-back') && $('#p-next-card').hidden && !p.classList.contains('embed-mode')) p.classList.add('idle');
    }, 3500);
  },

  togglePlay() {
    const v = this.video();
    if (v.paused) v.play().catch(() => {}); else v.pause();
  },

  seek(d) {
    const v = this.video();
    if (!v.duration) return;
    v.currentTime = Math.max(0, Math.min(v.duration - 1, v.currentTime + d));
    const f = h('div', { class: 'seek-flash', style: d < 0 ? { left: '12%' } : { right: '12%' } }, d < 0 ? `« ${-d}s` : `${d}s »`);
    this.el().append(f);
    setTimeout(() => f.remove(), 650);
    this.updateTime();
  },

  updateTime() {
    const v = this.video();
    const d = v.duration || 0, c = v.currentTime || 0;
    const pct = d ? (c / d) * 100 : 0;
    $('#p-fill').style.width = pct + '%';
    $('#p-knob').style.left = pct + '%';
    if (v.buffered.length && d) $('#p-buffer').style.width = (v.buffered.end(v.buffered.length - 1) / d) * 100 + '%';
    $('#p-time').textContent = `${fmtTime(c)} / ${fmtTime(d)}`;
    $('#p-progress').setAttribute('aria-valuenow', Math.round(pct));
  },

  openServers(onClose) {
    const list = h('div', { class: 'list' }, this.servers.map((s, i) =>
      btn(`${i === this.serverIdx ? '▶ ' : ''}${s.name}${s.lang ? ` · ${s.lang}` : ''}`, () => {
        closeModal();
        this.startAt = this.video().currentTime || this.startAt;
        this.tryServers(i, ++this.session, true);
      }, i === this.serverIdx ? 'sel' : '', i === this.serverIdx ? { 'data-autofocus': true } : {})));
    openModal([h('h2', {}, 'Servidores'), list, h('div', { class: 'row-btns' }, btn(onClose ? 'Seguir viendo' : 'Cerrar', () => { closeModal(); if (onClose) onClose(); }))]);
  },

  /** Intro, resumen y créditos (AniSkip o IntroDB). */
  async loadSkip(slug, ep, session) {
    try {
      const r = await invoke('skip_segments', { slug, episode: ep });
      if (session !== this.session || !r) return;
      if (r.error) { this.log(`Saltar intro: ${r.error}`); return; }
      const fmt = (sg) => `${fmtTime(sg.start)}–${sg.end > 0 ? fmtTime(sg.end) : 'final'}`;
      const parts = [['intro', 'intro'], ['recap', 'resumen'], ['outro', 'créditos']].filter(([k]) => r[k]).map(([k, n]) => `${n} ${fmt(r[k])}`);
      const where = r.source === 'AniSkip' ? `AniSkip (ep. ${r.episode})` : `IntroDB (T${r.season ?? '-'}E${r.episode ?? '-'})`;
      this.log(parts.length ? `${where}: ${parts.join(' · ')}` : `Saltar intro: AniSkip: ${r.aniskip || 'sin datos'} · IntroDB: sin tiempos para T${r.season ?? '-'}E${r.episode ?? '-'}`);
      this.skip = r;
    } catch (e) {
      if (session === this.session) this.log(`Saltar intro: ${errMsg(e)}`, 'err');
    }
  },

  /** Muestra «Saltar intro/resumen» (o salta solo) y adelanta el siguiente episodio en los créditos. */
  checkSkip() {
    const v = this.video();
    const sk = this.skip;
    const btnEl = $('#p-skip');
    if (!sk || !v.duration) return;
    const t = v.currentTime;
    let active = null;
    for (const [k, label] of [['recap', 'Saltar resumen'], ['intro', 'Saltar intro']]) {
      const sg = sk[k];
      if (!sg) continue;
      const end = sg.end > 0 ? sg.end : v.duration;
      if (t >= sg.start && t < end - 1) { active = [k, label, end]; break; }
    }
    if (active) {
      const [k, label, end] = active;
      if (state.settings?.skip_intro_auto && !this.skipDone[k]) {
        this.skipDone[k] = true;
        v.currentTime = end;
        toast(k === 'intro' ? 'Intro saltada' : 'Resumen saltado');
        btnEl.hidden = true;
        return;
      }
      btnEl.textContent = label;
      btnEl.onclick = () => { this.skipDone[k] = true; v.currentTime = end; btnEl.hidden = true; this.skipShown = null; focusEl($('#p-play')); };
      if (btnEl.hidden) btnEl.hidden = false;
      if (this.skipShown !== k) { this.skipShown = k; focusEl(btnEl); }
    } else if (!btnEl.hidden) {
      if (document.activeElement === btnEl) focusEl($('#p-play'));
      btnEl.hidden = true;
      this.skipShown = null;
    }
    const out = sk.outro;
    if (out && out.start > 60 && t >= out.start && v.duration - t > 5) this.showNextCard();
  },

  showNextCard() {
    if (!this.info?.has_next || !state.settings?.autoplay_next) return;
    const card = $('#p-next-card');
    if (!card.hidden || this.nextShown) return;
    this.nextShown = true;
    $('#p-skip').hidden = true;
    card.hidden = false;
    this.el().classList.remove('idle');
    let n = 10;
    $('#p-next-count').textContent = n;
    focusEl($('#p-next-now'));
    const step = () => {
      n--;
      $('#p-next-count').textContent = n;
      if (n <= 0) { card.hidden = true; this.goEpisode(1); return; }
      this.nextTimer = setTimeout(step, 1000);
    };
    this.nextTimer = setTimeout(step, 1000);
  },

  /** Teclas dentro del reproductor. Devuelve true si se ha gestionado. */
  handleKey(e) {
    if ($('.modal-back')) return false;
    const key = e.key;
    const media = { MediaPlayPause: () => this.togglePlay(), MediaPlay: () => this.video().play(), MediaPause: () => this.video().pause(), MediaFastForward: () => this.seek(30), MediaRewind: () => this.seek(-30), MediaTrackNext: () => this.goEpisode(1), MediaTrackPrevious: () => this.goEpisode(-1), ' ': () => this.togglePlay() };
    if (media[key]) { media[key](); this.showUI(); return true; }
    if (key === 'Escape' || key === 'GoBack' || key === 'BrowserBack' || key === 'Backspace') {
      if (!$('#p-next-card').hidden) { clearTimeout(this.nextTimer); $('#p-next-card').hidden = true; return true; }
      history.back();
      return true;
    }
    const p = this.el();
    const idle = p.classList.contains('idle');
    this.showUI();
    if (idle && !p.classList.contains('embed-mode')) {
      // Controles ocultos: izquierda/derecha = saltar, OK = pausa, arriba/abajo = mostrar.
      if (key === 'ArrowLeft') { this.seek(-10); return true; }
      if (key === 'ArrowRight') { this.seek(10); return true; }
      if (key === 'Enter' || e.keyCode === 23) { this.togglePlay(); return true; }
      if (key === 'ArrowUp' || key === 'ArrowDown') { focusEl($('#p-play')); return true; }
    }
    if (document.activeElement === $('#p-progress')) {
      if (key === 'ArrowLeft') { this.seek(-10); return true; }
      if (key === 'ArrowRight') { this.seek(10); return true; }
      if (key === 'Enter') { this.togglePlay(); return true; }
    }
    return false;
  },

  init() {
    const v = this.video();
    const p = this.el();
    v.addEventListener('timeupdate', () => {
      this.updateTime();
      this.checkSkip();
      if (v.duration && v.duration - v.currentTime < 25 && v.duration > 120) this.showNextCard();
    });
    v.addEventListener('progress', () => this.updateTime());
    v.addEventListener('play', () => {
      $('#p-play').textContent = '❚❚';
      this.showUI();
      this.scrobble('start');
      this.scrobbled = true;
      clearInterval(this.saveTimer);
      this.saveTimer = setInterval(() => { this.saveProgress(); this.stats(); }, 10000);
    });
    v.addEventListener('pause', () => {
      $('#p-play').textContent = '▶';
      this.showUI();
      this.saveProgress();
      // Trakt rechaza «pausa» pasado el 80 % (progress_too_high).
      if (!v.ended && v.duration && v.currentTime / v.duration < 0.8) this.scrobble('pause');
    });
    v.addEventListener('ended', () => {
      this.saveProgress();
      this.scrobble('stop');
      this.scrobbled = false;
      this.showNextCard();
    });
    // Con el vídeo ya empezado, al recargar sólo se ve el círculo, sin textos.
    v.addEventListener('waiting', () => {
      if (this.started) { this.stalls = (this.stalls || 0) + 1; this.buffering(true); } else this.status('Cargando…');
    });
    v.addEventListener('playing', () => { this.started = true; this.status(null); });

    $('#p-back').onclick = () => history.back();
    $('#p-log').onclick = () => this.showLog(null);
    $('#p-play').onclick = () => this.togglePlay();
    $('#p-rew').onclick = () => this.seek(-10);
    $('#p-fwd').onclick = () => this.seek(10);
    $('#p-next').onclick = () => this.goEpisode(1);
    $('#p-prev').onclick = () => this.goEpisode(-1);
    $('#p-servers').onclick = () => this.openServers(null);
    $('#p-full').onclick = () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen()).catch(() => {});
    $('#p-next-now').onclick = () => { clearTimeout(this.nextTimer); $('#p-next-card').hidden = true; this.goEpisode(1); };
    $('#p-next-cancel').onclick = () => { clearTimeout(this.nextTimer); $('#p-next-card').hidden = true; focusEl($('#p-play')); };

    // Táctil y ratón: toque = mostrar/ocultar controles; doble toque a los lados = ±10 s.
    let lastTap = 0, tapTimer = null;
    const surface = $('#player-ui');
    surface.addEventListener('pointerup', (e) => {
      if (e.target.closest('button, .p-progress')) return;
      const now = Date.now();
      const x = e.clientX / window.innerWidth;
      if (now - lastTap < 320) {
        clearTimeout(tapTimer);
        if (x < 0.35) this.seek(-10);
        else if (x > 0.65) this.seek(10);
        else this.togglePlay();
        lastTap = 0;
        return;
      }
      lastTap = now;
      tapTimer = setTimeout(() => {
        if (p.classList.contains('idle')) this.showUI();
        else if (e.pointerType === 'mouse') this.togglePlay();
        else { p.classList.add('idle'); }
      }, 330);
    });
    p.addEventListener('pointermove', (e) => { if (e.pointerType === 'mouse') this.showUI(); });
    // Con los controles ocultos, tocar donde hay un botón invisible (o la barra)
    // sólo los muestra: no pulsa nada que no se ve.
    let swallow = false;
    const hiddenCtl = (e) => p.classList.contains('idle') && !p.classList.contains('embed-mode') && e.target.closest?.('button, .p-progress, input, select, a');
    p.addEventListener('pointerdown', (e) => { if (hiddenCtl(e)) { swallow = true; e.preventDefault(); e.stopPropagation(); } }, true);
    p.addEventListener('pointerup', (e) => { if (swallow) { e.preventDefault(); e.stopPropagation(); this.showUI(); } }, true);
    p.addEventListener('click', (e) => { if (swallow) { swallow = false; e.preventDefault(); e.stopPropagation(); } }, true);

    // Barra de progreso arrastrable.
    const bar = $('#p-progress');
    const seekTo = (e) => {
      const r = bar.getBoundingClientRect();
      const x = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
      if (v.duration) v.currentTime = x * v.duration;
      this.updateTime();
    };
    bar.addEventListener('pointerdown', (e) => {
      bar.setPointerCapture(e.pointerId);
      seekTo(e);
      const mv = (ev) => { seekTo(ev); this.showUI(); };
      const up = () => { bar.removeEventListener('pointermove', mv); bar.removeEventListener('pointerup', up); };
      bar.addEventListener('pointermove', mv);
      bar.addEventListener('pointerup', up);
    });

    window.addEventListener('beforeunload', () => this.saveProgress());
    document.addEventListener('visibilitychange', () => { if (document.hidden && this.active) { this.saveProgress(); } });
  },
};

// ============================================================ arranque

async function boot() {
  try {
    state.info = await invoke('app_info');
    if (state.info.from_temp) setTimeout(() => toast('Estás abriendo Ani desde dentro del .zip. Descomprímelo en una carpeta para que sea portable; mientras tanto se guarda en tu usuario.', true), 1500);
    state.settings = await invoke('get_settings');
  } catch (e) {
    console.error(e);
  }
  document.body.classList.toggle('tv', isTV());
  if (isTV()) document.body.classList.add('kbd');
  player.init();
  await router();
  // Mi lista se sincroniza con la watchlist de Trakt en segundo plano.
  // Las listas se sincronizan con Trakt al abrir, al volver a la app (Android TV
  // la deja en segundo plano días enteros) y cada 15 minutos.
  let lastSync = 0;
  const syncLists = () => {
    if (Date.now() - lastSync < 60 * 1000) return;
    lastSync = Date.now();
    invoke('trakt_sync_list').then((n) => {
      if (n > 0) {
        state.homeAt = 0;
        toast(`Listas sincronizadas con Trakt (${n} cambios)`);
        const hsh = location.hash || '#/';
        if ((hsh === '#/' || hsh.startsWith('#/lista')) && !$('.modal-back')) router();
      }
    }).catch((e) => console.warn('trakt sync', e));
  };
  syncLists();
  // Versión nueva de la app (como mucho cada 6 horas).
  if (state.settings?.app_auto_update !== false && (state.info?.platform === 'android' || state.info?.platform === 'windows')) {
    const last = +(localStorage.getItem('ani.updateCheck') || 0);
    if (Date.now() - last > 6 * 3600 * 1000) {
      localStorage.setItem('ani.updateCheck', String(Date.now()));
      setTimeout(() => { if (!location.hash.startsWith('#/ver/') && !$('.modal-back')) checkAppUpdate(false); }, 4000);
    }
  }
  document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible' && !location.hash.startsWith('#/ver/')) syncLists(); });
  setInterval(() => { if (!location.hash.startsWith('#/ver/')) syncLists(); }, 15 * 60 * 1000);
}

boot();
