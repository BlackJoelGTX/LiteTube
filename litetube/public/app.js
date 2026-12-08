'use strict';

(function () {
  const $ = (selector) => document.querySelector(selector);
  const view = $('#view');
  const appBody = $('.app-body');
  const searchInput = $('#searchInput');
  const toastEl = $('#toast');
  const dialog = $('#settingsDialog');
  const U = window.LitePlayerUtils;
  const SYNC = window.Sync || null;

  const DEFAULTS = {
    maxQuality: 1080,
    liteMode: false,
    autoplay: false,
    volume: 0.8,
    keyboardShortcuts: true,
    showChannelAvatar: true,
    density: 'normal',
    fontScale: 1,
    cornerRadius: 10,
    reduceMotion: false,
    autoSync: true,
    theme: { base: '#0E0E11', accent: '#FF5A4F' }
  };
  const POPULAR = ['lofi hip hop', 'documentales', 'programación', 'música clásica', 'cocina rápida'];

  const state = {
    settings: loadSettings(),
    player: null,
    info: null,
    related: [],
    toastTimer: null,
    suggestTimer: null,
    renderToken: 0
  };

  function loadSettings() {
    try {
      return Object.assign({}, DEFAULTS, JSON.parse(localStorage.getItem('ylt.settings') || '{}'));
    } catch {
      return Object.assign({}, DEFAULTS);
    }
  }

  function saveSettings() {
    localStorage.setItem('ylt.settings', JSON.stringify(state.settings));
    if (SYNC && state.settings.autoSync !== false) SYNC.changed();
  }

  /* Tema de colores ------------------------------------------------------- */
  function luminance(hex) {
    const m = /^#?([a-f\d]{2})([a-f\d]{2})([a-f\d]{2})$/i.exec(String(hex || ''));
    if (!m) return 0;
    const ch = [1, 2, 3].map((i) => {
      const c = parseInt(m[i], 16) / 255;
      return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
    });
    return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
  }

  function applyTheme() {
    const theme = Object.assign({}, DEFAULTS.theme, state.settings.theme || {});
    const root = document.documentElement;
    root.style.setProperty('--graphite', theme.base);
    root.style.setProperty('--coral', theme.accent);
    root.style.setProperty('--tint', luminance(theme.base) > 0.45 ? 'black' : 'white');
    root.dataset.density = state.settings.density || 'normal';
    root.dataset.motion = state.settings.reduceMotion ? 'reduced' : 'normal';
    root.dataset.avatars = state.settings.showChannelAvatar === false ? 'off' : 'on';
    root.style.setProperty('--ui-scale', String(Number(state.settings.fontScale) || 1));
    root.style.setProperty('--card-radius', `${Number(state.settings.cornerRadius) || 0}px`);
    const base = $('#colorBase');
    const accent = $('#colorAccent');
    if (base) base.value = theme.base;
    if (accent) accent.value = theme.accent;
    for (const preset of document.querySelectorAll('.theme-preset')) {
      const active = preset.dataset.base.toLowerCase() === String(theme.base).toLowerCase() &&
                     preset.dataset.accent.toLowerCase() === String(theme.accent).toLowerCase();
      preset.classList.toggle('active', active);
    }
  }

  function esc(value) {
    return String(value == null ? '' : value).replace(/[&<>"']/g, (c) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
    }[c]));
  }

  function toast(message) {
    toastEl.textContent = message;
    toastEl.classList.add('show');
    clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(() => toastEl.classList.remove('show'), 2600);
  }

  async function api(path) {
    const response = await fetch(path);
    let data = {};
    try { data = await response.json(); } catch { /* cuerpo vacío */ }
    if (!response.ok) throw new Error(data.error || `Error ${response.status}`);
    return data;
  }

  function fmtCount(n) {
    n = Number(n) || 0;
    if (n >= 1e6) return `${(n / 1e6).toFixed(1).replace(/\.0$/, '')} M`;
    if (n >= 1e3) return `${Math.round(n / 1e3)} mil`;
    return String(n);
  }

  function fmtViews(n) {
    return `${fmtCount(n)} visualizaciones`;
  }

  function fmtDuration(seconds) {
    seconds = Number(seconds) || 0;
    const h = Math.floor(seconds / 3600);
    const m = Math.floor((seconds % 3600) / 60);
    const s = String(Math.floor(seconds % 60)).padStart(2, '0');
    return h ? `${h}:${String(m).padStart(2, '0')}:${s}` : `${m}:${s}`;
  }

  function fmtDate(raw) {
    if (raw == null || raw === -1 || raw === '') return '';
    let d;
    if (typeof raw === 'number' || /^\d{13}$/.test(String(raw))) {
      // epoch en milisegundos (campo `uploaded` de Piped)
      d = new Date(Number(raw));
    } else if (/^\d{10}$/.test(String(raw))) {
      // epoch en segundos
      d = new Date(Number(raw) * 1000);
    } else if (/^\d{8}$/.test(String(raw))) {
      // YYYYMMDD (campo `upload_date` de yt-dlp)
      d = new Date(`${raw.slice(0, 4)}-${raw.slice(4, 6)}-${raw.slice(6, 8)}`);
    } else {
      d = new Date(raw);
    }
    return isNaN(d.getTime()) ? '' : d.toLocaleDateString('es', { day: 'numeric', month: 'short', year: 'numeric' });
  }

  function thumbnail(item) {
    const url = item.thumbnail || '';
    if (!state.settings.liteMode) return url;
    return url.replace(/hq720|hqdefault|maxresdefault/, 'mqdefault');
  }

  function loading(message) {
    view.innerHTML = `<p class="subtle">${esc(message)}</p>`;
  }

  function errorView(err, retryHash) {
    view.innerHTML = `
      <div class="error-box">
        <h2 class="section-title">No se pudo cargar</h2>
        <p>${esc(err.message || err)}</p>
        <p class="subtle">Comprueba que yt-dlp esté actualizado y que haya conexión a internet.</p>
        ${retryHash ? `<button class="primary-btn" data-retry="${esc(retryHash)}">Reintentar</button>` : ''}
      </div>`;
  }

  /* Tarjetas ------------------------------------------------------------- */
  function cardHtml(v) {
    const href = `#/watch?v=${encodeURIComponent(v.id)}`;
    const badge = v.live
      ? '<span class="duration live-badge">EN VIVO</span>'
      : Number(v.duration) > 0 ? `<span class="duration">${fmtDuration(v.duration)}</span>` : '';
    const channel = v.channel || '';
    const initial = esc(channel.slice(0, 1) || 'L');
    const stats = `${fmtViews(v.views)}${v.published ? ` · ${fmtDate(v.published)}` : ''}`;
    const channelHref = v.channelId
      ? `#/channel?id=${encodeURIComponent(v.channelId)}`
      : `#/results?q=${encodeURIComponent(channel)}`;
    const channelEl = `<a class="card-channel" href="${channelHref}">${esc(channel)}</a>`;
    return `
      <article class="card">
        <a class="card-thumb" href="${href}">
          <img src="${esc(thumbnail(v))}" loading="lazy" decoding="async" alt="">
          ${badge}
        </a>
        <div class="card-body">
          <span class="card-avatar" aria-hidden="true">${initial}</span>
          <div class="card-text">
            <a class="card-title" href="${href}">${esc(v.title)}</a>
            ${channelEl}
            <div class="card-stats">${esc(stats)}</div>
          </div>
        </div>
      </article>`;
  }

  function gridHtml(items) {
    if (!items || !items.length) return '<div class="empty">Sin resultados.</div>';
    return `<div class="grid">${items.map(cardHtml).join('')}</div>`;
  }

  /* Vistas ---------------------------------------------------------------- */
  async function renderHome(token) {
    view.innerHTML = `
      <h1 class="section-title">En tendencia</h1>
      <div class="chips">${POPULAR.map((q) => `<a class="chip" href="#/results?q=${encodeURIComponent(q)}">${esc(q)}</a>`).join('')}</div>
      <div id="feed">${loading('Cargando vídeos…')}</div>`;
    try {
      const data = await api('/api/trending?region=US');
      if (token !== state.renderToken) return;
      $('#feed').innerHTML = gridHtml(data.items);
    } catch (err) {
      if (token === state.renderToken) $('#feed').innerHTML = `<div class="error-box">${esc(err.message)}</div>`;
    }
  }

  async function renderSearch(params, token) {
    const q = params.get('q') || '';
    if (!q) return renderHome(token);
    searchInput.value = q;
    view.innerHTML = `<h1 class="section-title">Resultados para “${esc(q)}”</h1><div id="feed">${loading('Buscando…')}</div>`;
    try {
      const data = await api(`/api/search?q=${encodeURIComponent(q)}&limit=24`);
      if (token !== state.renderToken) return;
      $('#feed').innerHTML = gridHtml(data.items);
    } catch (err) {
      if (token === state.renderToken) errorView(err, `#/results?q=${encodeURIComponent(q)}`);
    }
  }

  // Listas no se muestran: yt-dlp devuelve IDs de playlist que no son vídeos
  // reproducibles por el reproductor local.
  const CHANNEL_TABS = [
    ['videos', 'Vídeos'], ['streams', 'Directos'], ['shorts', 'Shorts']
  ];

  async function renderChannel(params, token) {
    const id = params.get('id') || '';
    const tab = params.get('tab') || 'videos';
    view.innerHTML = `<div id="channelRoot">${loading('Cargando canal…')}</div>`;
    try {
      const data = await api(`/api/channel?id=${encodeURIComponent(id)}&tab=${encodeURIComponent(tab)}`);
      if (token !== state.renderToken) return;
      const c = data.channel || {};
      const name = c.name || 'Canal';
      const tabs = CHANNEL_TABS.map(([key, label]) => {
        const href = `#/channel?id=${encodeURIComponent(id)}&tab=${key}`;
        return `<a class="channel-tab ${key === tab ? 'active' : ''}" href="${href}">${esc(label)}</a>`;
      }).join('');
      $('#channelRoot').innerHTML = `
        <div class="channel-header">
          ${c.banner ? `<img class="channel-banner" src="${esc(c.banner)}" alt="">` : '<div class="channel-banner"></div>'}
          <div class="channel-head-row">
            ${c.avatar
              ? `<img class="channel-avatar-img" src="${esc(c.avatar)}" alt="">`
              : `<span class="channel-avatar-img channel-avatar-fallback">${esc(name.slice(0, 1))}</span>`}
            <div class="channel-head-meta">
              <h1 class="section-title">${esc(name)}${c.verified ? ' <span class="verified" title="Verificado">✓</span>' : ''}</h1>
              <div class="channel-subs">${c.subscribers ? `${fmtCount(c.subscribers)} suscriptores` : 'Canal de YouTube'}</div>
              ${c.description ? `<div class="channel-desc">${esc(c.description.slice(0, 180))}</div>` : ''}
            </div>
          </div>
          <nav class="channel-tabs">${tabs}</nav>
        </div>
        <div id="feed">${gridHtml(data.items)}</div>`;
    } catch (err) {
      if (token === state.renderToken) errorView(err, `#/channel?id=${encodeURIComponent(id)}`);
    }
  }

  async function renderLive(params, token) {
    const q = params.get('q') || '';
    view.innerHTML = `
      <h1 class="section-title">Directos</h1>
      <form class="live-search" id="liveSearchForm">
        <input id="liveQuery" type="search" value="${esc(q)}" placeholder="Buscar canales o directos…" aria-label="Buscar directos">
        <button class="chip" type="submit">Buscar</button>
      </form>
      <p class="hint live-hint">Los directos se emiten en HLS. Se muestran solo emisiones en curso.</p>
      <div id="feed">${loading('Buscando directos…')}</div>`;
    $('#liveSearchForm').addEventListener('submit', (event) => {
      event.preventDefault();
      const value = $('#liveQuery').value.trim();
      location.hash = `#/live${value ? `?q=${encodeURIComponent(value)}` : ''}`;
    });
    try {
      const data = await api(`/api/live${q ? `?q=${encodeURIComponent(q)}` : ''}`);
      if (token !== state.renderToken) return;
      $('#feed').innerHTML = gridHtml(data.items) ||
        '<div class="empty">No hay directos en este momento. Prueba con otra búsqueda.</div>';
    } catch (err) {
      if (token === state.renderToken) {
        $('#feed').innerHTML = `<div class="error-box">${esc(err.message)}</div>`;
      }
    }
  }

  function readList(key) {
    try { return JSON.parse(localStorage.getItem(key) || '[]'); } catch { return []; }
  }

  function readSaved() { return readList('ylt.saved'); }
  function readHistory() { return readList('ylt.history'); }
  function readSubscriptions() { return readList('ylt.subscriptions'); }

  function isSaved(id) { return readSaved().some((v) => v.id === id); }

  function toggleSaved(video) {
    const items = readSaved();
    const index = items.findIndex((v) => v.id === video.id);
    if (index >= 0) {
      items.splice(index, 1);
      toast('Eliminado de guardados');
    } else {
      items.unshift({
        id: video.id, title: video.title, channel: video.channel,
        thumbnail: `https://i.ytimg.com/vi/${video.id}/hqdefault.jpg`,
        duration: video.duration, updatedAt: new Date().toISOString()
      });
      toast('Guardado para ver después');
    }
    localStorage.setItem('ylt.saved', JSON.stringify(items.slice(0, 100)));
    if (SYNC) SYNC.changed();
    const button = $('#saveBtn');
    if (button) button.textContent = isSaved(video.id) ? '✓ Guardado' : '+ Guardar';
  }

  function recordHistory(info) {
    if (!info || !info.id) return;
    try {
      const now = new Date().toISOString();
      const item = {
        id: info.id, title: info.title, channel: info.channel,
        thumbnail: `https://i.ytimg.com/vi/${info.id}/hqdefault.jpg`,
        duration: info.duration, updatedAt: now
      };
      const next = [item, ...readHistory().filter((v) => v.id !== info.id)].slice(0, 200);
      localStorage.setItem('ylt.history', JSON.stringify(next));
      if (SYNC) SYNC.changed();
    } catch { /* el historial es opcional */ }
  }

  function renderSaved() {
    const items = readSaved();
    view.innerHTML = `
      <h1 class="section-title">Guardados</h1>
      ${items.length ? gridHtml(items) : '<div class="empty">Aún no has guardado vídeos.</div>'}`;
  }

  function renderHistory() {
    const items = readHistory();
    view.innerHTML = `
      <h1 class="section-title">Historial</h1>
      ${items.length ? gridHtml(items) : '<div class="empty">Aún no has visto vídeos en este equipo.</div>'}`;
  }

  function renderSubscriptions() {
    const items = readSubscriptions();
    const cards = items.map((c) => `
      <a class="channel-card" href="#/channel?id=${encodeURIComponent(c.id)}">
        ${c.thumbnail ? `<img src="${esc(c.thumbnail)}" alt="" loading="lazy">`
          : `<span class="channel-card-fallback">${esc((c.title || 'C').slice(0, 1))}</span>`}
        <span class="channel-card-name">${esc(c.title || c.id)}</span>
      </a>`).join('');
    view.innerHTML = `
      <h1 class="section-title">Suscripciones</h1>
      ${items.length ? `<div class="channel-grid">${cards}</div>` : `<div class="empty">Aún no has importado tus suscripciones.
        Inicia sesión con Google y pulsa «Importar suscripciones» en Ajustes.</div>`}`;
  }

  async function renderWatch(params, token) {
    const id = params.get('v') || '';
    view.innerHTML = `<div id="watchRoot">${loading('Cargando vídeo…')}</div>`;
    let info;
    try {
      info = await api(`/api/video?id=${encodeURIComponent(id)}`);
    } catch (err) {
      if (token === state.renderToken) errorView(err, `#/watch?v=${encodeURIComponent(id)}`);
      return;
    }
    if (token !== state.renderToken) return;

    const qualities = U.availableQualities(info.formats || []);
    const audioTracks = info.audioTracks || [];
    const channelHref = info.channelId
      ? `#/channel?id=${encodeURIComponent(info.channelId)}`
      : `#/results?q=${encodeURIComponent(info.channel || '')}`;
    const maxQ = Number(state.settings.maxQuality) || 1080;
    const defaultValue = qualities.some((q) => q.height === maxQ) ? maxQ : (qualities[0]?.height || 720);

    $('#watchRoot').innerHTML = `
      <div class="watch">
        <div class="player-col">
          <div class="player-shell paused" id="shell">
            <video id="video" playsinline></video>
            <div class="load-status" id="loadStatus"></div>
            <div class="player-controls">
              <div class="progress" id="progress"><div class="progress-bar" id="progressBar"></div></div>
              <div class="ctrl-row">
                <button class="ctrl-btn" id="playBtn" title="Reproducir (espacio)">▶</button>
                <button class="ctrl-btn" id="backBtn" title="Retroceder 10 s">↶</button>
                <button class="ctrl-btn" id="fwdBtn" title="Avanzar 10 s">↷</button>
                <span class="time" id="time">0:00 / ${fmtDuration(info.duration)}</span>
                <span class="spacer"></span>
                <input id="volume" type="range" min="0" max="1" step="0.05" value="0.8" aria-label="Volumen" style="width:70px">
                <select class="quality" id="quality" aria-label="Calidad">
                  ${qualities.map((q) => `<option value="${q.height}" ${q.height === defaultValue ? 'selected' : ''}>${q.height}p · ${q.codec}</option>`).join('')}
                </select>
                ${audioTracks.length ? `
                <select class="quality" id="audioTrack" aria-label="Pista de audio" title="Pista de audio">
                  ${audioTracks.map((t) => `<option value="${esc(t.id)}" title="${esc(t.label)}">🎧 ${esc(t.label)}</option>`).join('')}
                </select>` : ''}
                <button class="ctrl-btn" id="fsBtn" title="Pantalla completa (f)">⛶</button>
              </div>
            </div>
          </div>

          <div class="video-info">
            <h1 class="video-title">${esc(info.title)}</h1>
            <div class="channel-row">
              <span class="channel-avatar" aria-hidden="true">${esc((info.channel || 'L').slice(0, 1))}</span>
              <span class="channel-meta">
                <a class="channel-name" href="${channelHref}">${esc(info.channel)}</a>
                <span class="video-stats">${fmtViews(info.views)} · ${fmtDate(info.published)}</span>
              </span>
              <a class="subscribe-btn" href="${channelHref}">Ver canal</a>
            </div>
            <div class="pill-row">
              <button class="pill" type="button" id="likeBtn">♡ Me gusta</button>
              <button class="pill" type="button" id="copyBtn">↗ Compartir</button>
              <button class="pill" type="button" id="saveBtn">${isSaved(id) ? '✓ Guardado' : '+ Guardar'}</button>
              ${info.live ? '' : `
              <button class="pill" type="button" id="downloadVideo" title="Elegir calidad y formato del vídeo">↓ Vídeo</button>
              <button class="pill" type="button" id="downloadAudio" title="Elegir calidad y formato del audio">↓ Audio</button>`}
            </div>
            <details class="desc">
              <summary>Descripción</summary>
              <p>${esc(info.description || 'Sin descripción.')}</p>
            </details>
          </div>
        </div>
        <aside class="related-col">
          <h2 class="section-title">Siguientes</h2>
          <div class="related-list" id="related"><span class="subtle">Cargando…</span></div>
        </aside>
      </div>`;

    state.info = info;
    recordHistory(info);
    wirePlayer(info, defaultValue);
    $('#saveBtn').addEventListener('click', () => toggleSaved(info));
    $('#likeBtn').addEventListener('click', (event) => {
      const liked = event.currentTarget.classList.toggle('liked');
      event.currentTarget.textContent = liked ? '♥ Me gusta' : '♡ Me gusta';
    });
    $('#copyBtn').addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(`https://www.youtube.com/watch?v=${info.id}`);
        toast('Enlace copiado');
      } catch { toast('No se pudo copiar'); }
    });
    $('#downloadVideo')?.addEventListener('click', () => openDownloadDialog('video'));
    $('#downloadAudio')?.addEventListener('click', () => openDownloadDialog('audio'));

    // Relacionados: búsqueda ligera por el título del canal.
    try {
      const data = await api(`/api/search?q=${encodeURIComponent(info.channel || info.title)}&limit=12`);
      if (token !== state.renderToken) return;
      state.related = data.items.filter((v) => v.id !== info.id).slice(0, 10);
      $('#related').innerHTML = state.related.map((v) => `
        <article class="related-item" data-id="${esc(v.id)}">
          <a class="card-thumb" href="#/watch?v=${encodeURIComponent(v.id)}">
            <img src="${esc(thumbnail(v))}" loading="lazy" decoding="async" alt="">
            ${Number(v.duration) > 0 ? `<span class="duration">${fmtDuration(v.duration)}</span>` : ''}
          </a>
          <div class="card-text">
            <a class="card-title" href="#/watch?v=${encodeURIComponent(v.id)}">${esc(v.title)}</a>
            <a class="card-channel" href="#/channel?id=${encodeURIComponent(v.channelId || '')}">${esc(v.channel)}</a>
            <div class="card-stats">${esc(fmtViews(v.views))}</div>
          </div>
        </article>`).join('') || '<span class="subtle">Sin sugerencias.</span>';
    } catch {
      if (token === state.renderToken) $('#related').innerHTML = '<span class="subtle">Sin sugerencias.</span>';
    }
  }

  /* Reproductor ----------------------------------------------------------- */
  function wirePlayer(info, initialQuality) {
    const video = $('#video');
    const shell = $('#shell');
    const playBtn = $('#playBtn');
    const progress = $('#progress');
    const progressBar = $('#progressBar');
    const timeLabel = $('#time');
    const status = $('#loadStatus');
    const quality = $('#quality');
    const audioTrack = $('#audioTrack');
    const volume = $('#volume');
    let selectedAudio = audioTrack ? audioTrack.value : '';

    function updateDownloads() {
      // El diálogo de descarga toma la calidad y la pista de audio seleccionadas aquí.
      state.downloadContext = {
        id: info.id,
        quality: quality.value,
        audio: selectedAudio,
        formats: info.formats || []
      };
    }

    const player = new window.LitePlayer(video, {
      status: (text) => { status.textContent = text || ''; },
      codec: (codec) => {
        if (codec !== 'H.264' && codec !== 'HLS / directo') {
          toast('AVISO: códec alternativo; puede consumir mucha CPU');
        }
      }
    });
    state.player = player;
    const initialVolume = Number(state.settings.volume);
    if (isFinite(initialVolume)) volume.value = String(initialVolume);
    player.setVolume(Number(volume.value));

    async function start() {
      try {
        await player.load(info, Number(quality.value), selectedAudio);
        if (state.player !== player) return; // la vista cambió mientras cargaba
        await player.play();
      } catch (err) {
        if (state.player !== player) return;
        status.textContent = '';
        toast(err.message || 'No se pudo reproducir');
      }
    }

    playBtn.addEventListener('click', () => {
      if (!video.src) return start();
      player.toggle();
    });
    video.addEventListener('click', () => {
      if (!video.src) return start();
      player.toggle();
    });
    video.addEventListener('play', () => {
      playBtn.textContent = '❚❚';
      shell.classList.remove('paused');
    });
    video.addEventListener('pause', () => {
      playBtn.textContent = '▶';
      shell.classList.add('paused');
    });
    video.addEventListener('ended', () => {
      if (state.settings.autoplay && state.related.length) {
        location.hash = `#/watch?v=${encodeURIComponent(state.related[0].id)}`;
      }
    });
    video.addEventListener('error', () => toast('Error al decodificar este formato'));

    function updateTime() {
      const duration = video.duration || info.duration || 0;
      timeLabel.textContent = `${U.fmtTime(video.currentTime)} / ${U.fmtTime(duration)}`;
      progressBar.style.width = duration ? `${(video.currentTime / duration) * 100}%` : '0%';
    }
    video.addEventListener('timeupdate', updateTime);
    video.addEventListener('loadedmetadata', updateTime);

    progress.addEventListener('click', (event) => {
      const rect = progress.getBoundingClientRect();
      const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
      if (isFinite(video.duration) && video.duration > 0) player.seekTo(ratio * video.duration);
    });

    $('#backBtn').addEventListener('click', () => player.seekBy(-10));
    $('#fwdBtn').addEventListener('click', () => player.seekBy(10));
    volume.addEventListener('input', () => player.setVolume(Number(volume.value)));
    quality.addEventListener('change', () => {
      updateDownloads();
      start();
      toast(`Calidad: ${quality.value}p`);
    });
    audioTrack?.addEventListener('change', async () => {
      selectedAudio = audioTrack.value;
      updateDownloads();
      const ok = await player.setAudioTrack(selectedAudio);
      toast(ok ? `Audio: ${audioTrack.selectedOptions[0].textContent.replace(/^🎧\s*/, '')}`
               : 'Audio: cargando de nuevo…');
      if (!ok) start();
    });
    $('#fsBtn').addEventListener('click', () => {
      if (document.fullscreenElement) document.exitFullscreen();
      else shell.requestFullscreen?.();
    });

    updateDownloads();
    start();
  }

  /* Enrutado -------------------------------------------------------------- */
  function parseHash() {
    const raw = location.hash.replace(/^#\/?/, '');
    const [path, query = ''] = raw.split('?');
    return { path: path || '', params: new URLSearchParams(query) };
  }

  function render() {
    const token = ++state.renderToken;
    if (state.player) { state.player.destroy(); state.player = null; }
    const { path, params } = parseHash();
    const route = path || 'home';
    view.dataset.route = route;
    appBody.classList.remove('nav-open');
    for (const item of document.querySelectorAll('.nav-item[data-route]')) {
      item.classList.toggle('active', item.dataset.route === route);
    }
    window.scrollTo(0, 0);
    switch (path) {
      case 'watch': return renderWatch(params, token);
      case 'results': return renderSearch(params, token);
      case 'saved': return renderSaved();
      case 'history': return renderHistory();
      case 'subscriptions': return renderSubscriptions();
      case 'channel': return renderChannel(params, token);
      case 'live': return renderLive(params, token);
      default: return renderHome(token);
    }
  }

  /* Ajustes y eventos globales -------------------------------------------- */
  function applySettingsToUi() {
    const s = state.settings;
    $('#maxQuality').value = String(s.maxQuality);
    $('#liteMode').checked = Boolean(s.liteMode);
    $('#autoplay').checked = Boolean(s.autoplay);
    $('#keyboardShortcuts').checked = s.keyboardShortcuts !== false;
    $('#showChannelAvatar').checked = s.showChannelAvatar !== false;
    $('#autoSync').checked = s.autoSync !== false;
    $('#reduceMotion').checked = Boolean(s.reduceMotion);
    $('#cardDensity').value = s.density || 'normal';
    $('#fontScale').value = String(s.fontScale || 1);
    const volume = Number(s.volume) || 0;
    $('#initialVolume').value = String(volume);
    $('#volumeLabel').textContent = `${Math.round(volume * 100)}%`;
    const radius = Number(s.cornerRadius) || 0;
    $('#cornerRadius').value = String(radius);
    $('#radiusLabel').textContent = `${radius} px`;
  }

  /* Cuenta Google / sincronización ---------------------------------------- */
  const CLIENT_ID_RE = /^\d{10,}-[\w-]+\.apps\.googleusercontent\.com$/;
  const CONNECT_SEEN_KEY = 'ylt.googleSetupSeen';
  const REDIRECT_URI = 'http://127.0.0.1:8788/callback';

  function validClientId(value) {
    return CLIENT_ID_RE.test(String(value || '').trim());
  }

  function wizardMessage(text, kind = '') {
    const el = $('#wizardMessage');
    if (!el) return;
    el.textContent = text || '';
    el.className = `wizard-message${kind ? ` ${kind}` : ''}`;
  }

  function openConnectDialog() {
    if (!SYNC || !SYNC.isDesktop) {
      toast('Abre LiteTube como aplicación de escritorio para conectar tu cuenta');
      return;
    }
    const input = $('#wizardClientId');
    input.value = SYNC.getClientId();
    input.disabled = false;
    $('#wizardClientSecret').value = SYNC.getClientSecret();
    const button = $('#wizardConnect');
    button.disabled = false;
    button.textContent = 'Conectar con Google';
    wizardMessage(validClientId(input.value)
      ? 'Tus credenciales están guardadas. Pulsa «Conectar» y sigue las instrucciones de Google.'
      : '');
    if (!$('#connectDialog').open) $('#connectDialog').showModal();
    setTimeout(() => input.focus(), 30);
  }

  function dismissConnectDialog() {
    try { localStorage.setItem(CONNECT_SEEN_KEY, '1'); } catch { /* modo privado */ }
    $('#connectDialog').close();
  }

  function paintAccountChip(status) {
    const slot = $('#accountAvatar');
    if (status && status.signedIn) {
      slot.innerHTML = status.picture
        ? `<img src="${esc(status.picture)}" alt="">`
        : esc((status.name || status.email || 'G').slice(0, 1).toUpperCase());
      $('#accountLabel').textContent = status.email ? status.email.split('@')[0] : 'Cuenta';
    } else if (status && status.desktop === false) {
      $('#accountLabel').textContent = 'Conectar';
    }
  }

  function renderDiagnostics(status) {
    const el = $('#syncDiagnostics');
    if (!el) return;
    const clientId = (SYNC && SYNC.getClientId()) || '';
    const validId = /^\d{10,}-[\w-]+\.apps\.googleusercontent\.com$/.test(clientId.trim());
    const desktop = Boolean(SYNC && SYNC.isDesktop);
    const hasSecret = Boolean(SYNC && SYNC.getClientSecret());
    const signed = Boolean(status && status.signedIn);
    const row = (ok, label, detail) => `
      <div class="diag-row ${ok ? 'ok' : 'bad'}">
        <span class="diag-mark">${ok ? '✓' : '!'}</span>
        <span><b>${esc(label)}</b><small>${esc(detail)}</small></span>
      </div>`;
    el.innerHTML =
      row(desktop, 'Aplicación de escritorio',
        desktop ? 'Puente seguro disponible' : 'Abre la app de escritorio, no el navegador') +
      row(validId, 'Client ID',
        validId ? 'Listo para conectar' : 'Pulsa «Conectar» y sigue el asistente') +
      row(hasSecret, 'Client Secret',
        hasSecret ? 'Disponible' : 'Falta · Google lo exige al conectar') +
      row(signed, 'Cuenta de YouTube',
        signed ? (status.email || 'Conectada') : 'Sin conectar') +
      row(Boolean(status && status.driveConnected), 'Sincronización con Drive',
        status && status.driveConnected ? 'Activa' : 'Pulsa «Activar sincronización»');
  }

  async function refreshAccountUi() {
    const statusEl = $('#googleStatus');
    const connectBtn = $('#googleSignInBtn');
    const connectTitle = $('#connectTitle');
    const connectSub = $('#connectSub');
    const signOutBtn = $('#googleSignOutBtn');
    const importBtn = $('#importSubsBtn');
    const driveBtn = $('#enableDriveBtn');
    const clientInput = $('#googleClientId');
    const accountRow = $('#googleAccount');

    const desktopOnly = () => {
      connectTitle.textContent = 'Solo en la app de escritorio';
      connectSub.textContent = 'Ejecuta «npm run desktop» para conectar tu cuenta';
      connectBtn.textContent = 'No disponible';
      statusEl.textContent = 'La sincronización no está disponible en el navegador.';
      connectBtn.disabled = true;
      signOutBtn.disabled = true;
      importBtn.disabled = true;
      driveBtn.hidden = true;
      clientInput.disabled = true;
      paintAccountChip(null);
      renderDiagnostics(null);
    };

    if (!SYNC) return desktopOnly();
    clientInput.value = SYNC.getClientId();
    $('#googleClientSecret').value = SYNC.getClientSecret();
    try {
      const status = await SYNC.status();
      if (!status.desktop) return desktopOnly();
      paintAccountChip(status);
      renderDiagnostics(status);
      if (status.signedIn) {
        const sync = Boolean(status.driveConnected);
        connectTitle.textContent = 'Conectado con Google';
        connectSub.textContent = sync
          ? 'Tus datos se sincronizan con tu Drive'
          : 'Cuenta lista · activa la sincronización si quieres guardar tus datos en Drive';
        connectBtn.textContent = 'Cambiar cuenta';
        statusEl.textContent = sync
          ? 'Cuenta conectada · sincronización activa'
          : 'Cuenta conectada · sincronización desactivada';
        driveBtn.hidden = sync;
        signOutBtn.hidden = false;
        accountRow.hidden = false;
        $('#googleAvatar').src = status.picture || '';
        $('#googleAvatar').hidden = !status.picture;
        $('#googleName').textContent = status.name || status.email || 'Cuenta Google';
        $('#googleEmail').textContent = status.email || '';
      } else {
        connectTitle.textContent = 'Conectar con Google';
        connectSub.textContent = 'Guardados, historial y suscripciones en tu Drive';
        connectBtn.textContent = validClientId(SYNC.getClientId()) ? 'Conectar' : 'Configurar';
        statusEl.textContent = validClientId(SYNC.getClientId())
          ? 'Client ID guardado · un clic para entrar'
          : 'Los datos se guardan solo en este equipo';
        driveBtn.hidden = true;
        signOutBtn.hidden = true;
        accountRow.hidden = true;
      }
    } catch (err) {
      statusEl.textContent = `No se pudo comprobar la sesión: ${err.message || err}`;
    }
  }

  $('#googleSignInBtn').addEventListener('click', async () => {
    if (!SYNC || !SYNC.isDesktop) return;
    const signedIn = await SYNC.status().catch(() => ({ signedIn: false }));
    if (signedIn.signedIn) return openConnectDialog();
    const typed = ($('#googleClientId').value || '').trim();
    const typedSecret = ($('#googleClientSecret').value || '').trim();
    if (typed && !validClientId(typed)) return openConnectDialog();
    if (!validClientId(typed) && !validClientId(SYNC.getClientId())) return openConnectDialog();
    if (!typedSecret && !SYNC.getClientSecret()) return openConnectDialog();

    const btn = $('#googleSignInBtn');
    btn.disabled = true;
    btn.textContent = 'Abriendo Google…';
    try {
      const result = await SYNC.signIn(typed || undefined, typedSecret || undefined);
      state.settings = loadSettings();
      applySettingsToUi();
      toast(result && result.email ? `Conectado como ${result.email}` : 'Cuenta conectada');
      render();
      await refreshAccountUi();
    } catch (err) {
      toast(err.message || 'No se pudo iniciar sesión');
    } finally {
      btn.disabled = false;
      refreshAccountUi();
    }
  });

  $('#googleSignOutBtn').addEventListener('click', async () => {
    if (!SYNC) return;
    try {
      await SYNC.signOut();
      toast('Cuenta desconectada');
    } catch (err) {
      toast(err.message || 'No se pudo cerrar la sesión');
    }
    refreshAccountUi();
  });

  $('#enableDriveBtn').addEventListener('click', async () => {
    if (!SYNC || !SYNC.isDesktop) return;
    const btn = $('#enableDriveBtn');
    btn.disabled = true;
    btn.textContent = 'Abriendo Google…';
    try {
      const result = await SYNC.connectDrive();
      toast(result && result.driveConnected
        ? 'Sincronización activada'
        : 'Google no completó la autorización de Drive');
    } catch (err) {
      toast(err.message || 'No se pudo activar la sincronización');
    } finally {
      btn.disabled = false;
      btn.textContent = 'Activar sincronización';
      refreshAccountUi();
    }
  });

  $('#importSubsBtn').addEventListener('click', async () => {
    if (!SYNC) return;
    const btn = $('#importSubsBtn');
    btn.disabled = true;
    try {
      const count = await SYNC.importSubscriptions();
      toast(`${count} suscripciones importadas`);
      if ($('#view').dataset.route === 'subscriptions') render();
    } catch (err) {
      toast(err.message || 'No se pudieron importar las suscripciones');
    } finally {
      btn.disabled = false;
    }
  });

  /* Descargas -------------------------------------------------------------- */
  const DOWNLOAD_PREFS_KEY = 'ylt.download';

  function downloadPrefs() {
    try { return JSON.parse(localStorage.getItem(DOWNLOAD_PREFS_KEY)) || {}; } catch { return {}; }
  }

  function saveDownloadPrefs(extra) {
    try {
      localStorage.setItem(DOWNLOAD_PREFS_KEY, JSON.stringify(Object.assign(downloadPrefs(), extra)));
    } catch { /* modo privado */ }
  }

  function safeBaseName(value) {
    return String(value || 'descarga')
      .replace(/[\\/:*?"<>|\r\n]/g, '_')
      .replace(/\.(mp4|m4a|webm)$/i, '')
      .replace(/-\d+p$/i, '')
      .trim()
      .slice(0, 70) || 'descarga';
  }

  let downloadMode = 'video';
  let downloadBase = 'descarga';
  let activeDownloadName = '';

  function refreshDownloadName() {
    const format = $('#downloadFormat').value;
    const quality = $('#downloadQuality').value;
    const ext = format === 'webm' ? '.webm' : (downloadMode === 'audio' ? '.m4a' : '.mp4');
    const suffix = downloadMode === 'video' && quality ? `-${quality}p` : '';
    $('#downloadFilename').value = `${downloadBase}${suffix}${ext}`;
  }

  function audioBitrateOptions(formats) {
    return [...new Set((formats || [])
      .filter((f) => /^https$/i.test(f.protocol) && f.vcodec === 'none' && f.acodec && f.acodec !== 'none' && f.bitrate > 0)
      .map((f) => Math.round(f.bitrate)))].sort((a, b) => b - a).slice(0, 4);
  }

  function hasWebmVideo(formats, height) {
    return (formats || []).some((f) => /^https$/i.test(f.protocol) && f.family === 'webm' &&
      f.vcodec !== 'none' && f.acodec && f.acodec !== 'none' && f.height > 0 && f.height <= height);
  }

  function hasWebmAudio(formats) {
    return (formats || []).some((f) => /^https$/i.test(f.protocol) && f.vcodec === 'none' &&
      (f.family === 'webm' || /opus|vorbis/i.test(f.acodec || '')));
  }

  function downloadMessage(text, kind = '') {
    const el = $('#downloadMessage');
    if (!el) return;
    el.textContent = text || '';
    el.className = `wizard-message${kind ? ` ${kind}` : ''}`;
  }

  async function openDownloadDialog(mode) {
    const ctx = state.downloadContext;
    if (!ctx || !$('#downloadDialog')) {
      toast('Abre un vídeo antes de descargar');
      return;
    }
    downloadMode = mode;
    const formats = ctx.formats || [];
    const prefs = downloadPrefs();
    const dialogEl = $('#downloadDialog');

    $('#downloadTitle').textContent = mode === 'video' ? 'Descargar vídeo' : 'Descargar audio';
    $('#downloadVideoName').textContent = state.info?.title || ctx.id;
    $('#downloadQualityField').hidden = mode !== 'video';
    $('#downloadBitrateField').hidden = mode !== 'audio';
    $('#downloadProgress').hidden = true;
    $('#downloadProgressBar').style.width = '0%';
    downloadMessage('');

    const qualitySelect = $('#downloadQuality');
    const formatSelect = $('#downloadFormat');
    const bitrateSelect = $('#downloadBitrate');

    if (mode === 'video') {
      const heights = (window.LitePlayerUtils?.availableQualities(formats) || []).map((q) => q.height);
      const list = heights.length ? heights : [Number(ctx.quality) || 1080];
      qualitySelect.innerHTML = list.map((h) => `<option value="${h}">${h}p${h <= 480 ? ' · más ligero' : ''}</option>`).join('');
      const wanted = Number(prefs.videoQuality) || Number(ctx.quality) || 1080;
      qualitySelect.value = String(list.includes(wanted) ? wanted : list[0]);

      const webm = hasWebmVideo(formats, Number(qualitySelect.value));
      formatSelect.innerHTML =
        '<option value="mp4">MP4 · vídeo + audio (H.264/AAC)</option>' +
        '<option value="mp4-silent">MP4 · solo vídeo (más ligero)</option>' +
        (webm ? '<option value="webm">WebM · vídeo + audio</option>' : '');
      formatSelect.value = prefs.videoFormat === 'webm' && !webm ? 'mp4'
        : (prefs.videoFormat || 'mp4');
    } else {
      const rates = audioBitrateOptions(formats);
      bitrateSelect.innerHTML = rates.length
        ? rates.map((r, i) => `<option value="${r}">${i === 0 ? 'Mejor' : i === 1 ? 'Alta' : 'Estándar'} · ${r} kbps</option>`).join('')
        : '<option value="">Mejor disponible</option>';
      const wantedRate = Number(prefs.audioBitrate) || rates[0] || '';
      bitrateSelect.value = String(rates.includes(wantedRate) ? wantedRate : (rates[0] || ''));

      const webmAudio = hasWebmAudio(formats);
      formatSelect.innerHTML =
        '<option value="mp4">M4A · AAC (copia directa)</option>' +
        (webmAudio ? '<option value="webm">WebM · Opus/Vorbis</option>' : '');
      formatSelect.value = prefs.audioFormat === 'webm' && !webmAudio ? 'mp4'
        : (prefs.audioFormat || 'mp4');
    }

    downloadBase = safeBaseName(state.info?.title || ctx.id);
    refreshDownloadName();

    const bridge = window.desktopDownload;
    $('#downloadChooseFolder').disabled = !bridge;
    let folder = prefs.folder || '';
    if (!folder && bridge) {
      try { folder = await bridge.defaultDirectory(); } catch { /* ignorar */ }
    }
    $('#downloadFolder').value = folder || (bridge ? '' : 'La elige el navegador');
    $('#downloadFolder').title = $('#downloadFolder').value;

    if (!dialogEl.open) dialogEl.showModal();
  }

  $('#downloadClose').addEventListener('click', () => $('#downloadDialog').close());
  $('#downloadCancel').addEventListener('click', () => $('#downloadDialog').close());
  $('#downloadQuality').addEventListener('change', () => {
    refreshDownloadName();
    const formats = state.downloadContext?.formats;
    const webm = hasWebmVideo(formats, Number($('#downloadQuality').value));
    const select = $('#downloadFormat');
    const option = [...select.options].find((o) => o.value === 'webm');
    if (option) option.disabled = !webm;
    if (select.value === 'webm' && !webm) select.value = 'mp4';
  });
  $('#downloadFormat').addEventListener('change', refreshDownloadName);
  $('#downloadFilename').addEventListener('input', (event) => {
    downloadBase = safeBaseName(event.target.value);
  });
  $('#downloadChooseFolder').addEventListener('click', async () => {
    const bridge = window.desktopDownload;
    if (!bridge) return;
    const folder = await bridge.chooseDirectory();
    if (folder) {
      $('#downloadFolder').value = folder;
      $('#downloadFolder').title = folder;
      saveDownloadPrefs({ folder });
    }
  });
  $('#downloadStart').addEventListener('click', async () => {
    const ctx = state.downloadContext;
    if (!ctx) return;
    const btn = $('#downloadStart');
    const filename = $('#downloadFilename').value.trim() || 'descarga.mp4';
    const format = $('#downloadFormat').value;
    const folder = $('#downloadFolder').value.trim();
    const payload = {
      id: ctx.id,
      type: downloadMode,
      format: format === 'webm' ? 'webm' : 'mp4',
      name: filename,
      audio: ctx.audio || '',
      quality: downloadMode === 'video' ? $('#downloadQuality').value : '',
      bitrate: downloadMode === 'audio' ? $('#downloadBitrate').value : '',
      noaudio: format === 'mp4-silent'
    };

    if (downloadMode === 'video') {
      saveDownloadPrefs({
        videoQuality: payload.quality,
        videoFormat: format,
        baseName: downloadBase
      });
    } else {
      saveDownloadPrefs({
        audioBitrate: payload.bitrate,
        audioFormat: format,
        baseName: downloadBase
      });
    }

    activeDownloadName = filename;
    const bridge = window.desktopDownload;

    // Escritorio: el backend Rust escribe el archivo directamente en la
    // carpeta elegida y avisa del progreso por SSE. Sin gestor de descargas
    // del navegador, sin archivos temporales y sin duplicados.
    if (bridge && typeof bridge.startDownload === 'function' && folder && !folder.startsWith('La elige')) {
      $('#downloadProgress').hidden = false;
      $('#downloadProgressBar').style.width = '0%';
      downloadMessage('Descarga iniciada…', 'ok');
      btn.disabled = true;
      try {
        const started = await bridge.startDownload(Object.assign({}, payload, { directory: folder }));
        // El backend puede ajustar el nombre (sanitizado o calidad real); los
        // eventos SSE usan ese nombre, no el del cuadro de texto.
        if (started && started.filename) activeDownloadName = started.filename;
      } catch (err) {
        btn.disabled = false;
        downloadMessage(err.message || 'No se pudo iniciar la descarga', 'error');
      }
      return;
    }

    // Navegador: descarga nativa del navegador a su carpeta por defecto.
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(payload)) {
      if (value !== '' && value !== false) params.set(key, String(value));
    }
    $('#downloadProgress').hidden = true;
    downloadMessage('El navegador guardará el archivo.', 'ok');
    const link = document.createElement('a');
    link.href = `/api/download?${params.toString()}`;
    link.download = filename;
    document.body.appendChild(link);
    link.click();
    link.remove();
    toast('Descarga iniciada');
    $('#downloadDialog').close();
  });

  if (window.desktopDownload) {
    window.desktopDownload.onProgress((data) => {
      if (!$('#downloadDialog').open || data.filename !== activeDownloadName) return;
      const mb = (Number(data.received) / 1048576).toFixed(1);
      const total = Number(data.total) > 0 ? (Number(data.total) / 1048576).toFixed(1) : '?';
      const pct = Number(data.total) > 0
        ? Math.min(100, Math.round(Number(data.received) / Number(data.total) * 100))
        : Math.min(95, Number(data.received) / (50 * 1048576) * 100);
      $('#downloadProgressBar').style.width = `${pct}%`;
      downloadMessage(`Descargando ${mb} MB de ${total} MB…`);
    });
    window.desktopDownload.onDone((data) => {
      if (data.filename !== activeDownloadName) return;
      const btn = $('#downloadStart');
      if (btn) btn.disabled = false;
      if (data.state === 'completed') {
        downloadMessage(`Guardado en: ${data.path}`, 'ok');
        toast('Descarga completada');
        setTimeout(() => { if ($('#downloadDialog').open) $('#downloadDialog').close(); }, 1500);
      } else if (data.state !== 'cancelled') {
        downloadMessage(`Descarga interrumpida (${data.state})`, 'error');
      }
    });
  }

  /* Asistente de conexión: un solo botón cuando el Client ID ya está guardado. */
  $('#connectClose').addEventListener('click', dismissConnectDialog);
  $('#wizardLater').addEventListener('click', dismissConnectDialog);
  $('#connectDialog').addEventListener('cancel', (event) => {
    event.preventDefault();
    dismissConnectDialog();
  });
  $('#wizardCopyUri').addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(REDIRECT_URI);
      wizardMessage('URI copiada. Pégala en Google Cloud.', 'ok');
    } catch {
      wizardMessage(`Copia esta URI: ${REDIRECT_URI}`);
    }
  });
  $('#wizardClientId').addEventListener('input', (event) => {
    const value = event.target.value.trim();
    const wasValid = validClientId(SYNC?.getClientId());
    if (value) SYNC?.setClientId(value);
    const isValid = validClientId(value);
    wizardMessage(isValid ? 'Client ID con el formato correcto.' : '', isValid ? 'ok' : '');
    if (isValid !== wasValid) refreshAccountUi();
  });
  $('#wizardClientSecret').addEventListener('input', (event) => {
    SYNC?.setClientSecret(event.target.value);
    $('#googleClientSecret').value = event.target.value.trim();
  });
  $('#googleClientSecret').addEventListener('input', (event) => {
    SYNC?.setClientSecret(event.target.value);
    $('#wizardClientSecret').value = event.target.value.trim();
  });
  $('#wizardConnect').addEventListener('click', async () => {
    if (!SYNC || !SYNC.isDesktop) return;
    const input = $('#wizardClientId');
    const id = input.value.trim();
    if (!validClientId(id)) {
      wizardMessage('Pega un Client ID válido: termina en .apps.googleusercontent.com.', 'error');
      input.focus();
      return;
    }
    const secretInput = $('#wizardClientSecret');
    const secret = secretInput.value.trim();
    if (!secret) {
      wizardMessage('Pega también el Client Secret: Google lo exige ahora para completar el acceso.', 'error');
      secretInput.focus();
      return;
    }
    SYNC.setClientId(id);
    SYNC.setClientSecret(secret);
    $('#googleClientId').value = id;
    $('#googleClientSecret').value = secret;
    const btn = $('#wizardConnect');
    btn.disabled = true;
    btn.textContent = 'Abriendo Google…';
    wizardMessage('Se abrirá Google. Vuelve aquí cuando termines.');
    try {
      const result = await SYNC.signIn(id, secret);
      try { localStorage.setItem(CONNECT_SEEN_KEY, '1'); } catch { /* modo privado */ }
      wizardMessage(result && result.driveError
        ? `Cuenta conectada como ${result.email || 'tu cuenta'}. La sincronización no se activó; puedes hacerlo desde Ajustes → Cuenta.`
        : `Conectado como ${result.email || result.name || 'tu cuenta'}.`, result && result.driveError ? '' : 'ok');
      state.settings = loadSettings();
      applySettingsToUi();
      render();
      refreshAccountUi();
      toast(result && result.email ? `Conectado como ${result.email}` : 'Cuenta conectada');
      setTimeout(() => $('#connectDialog').close(), 900);
    } catch (err) {
      wizardMessage(err.message || 'No se pudo conectar con Google.', 'error');
    } finally {
      btn.disabled = false;
      btn.textContent = 'Conectar con Google';
    }
  });

  function openSettings() {
    applySettingsToUi();
    refreshAccountUi();
    dialog.showModal();
  }

  $('#sidebarSettings').addEventListener('click', openSettings);
  $('#closeSettings').addEventListener('click', () => dialog.close());
  $('#accountBtn').addEventListener('click', async () => {
    const status = SYNC ? await SYNC.status().catch(() => ({ signedIn: false })) : null;
    if (status && status.signedIn) {
      openSettings();
      dialog.querySelector('.connect-card')?.scrollIntoView({ block: 'nearest' });
      $('#googleSignInBtn').focus();
    } else {
      openConnectDialog();
    }
  });
  for (const tab of document.querySelectorAll('.settings-tab')) {
    tab.addEventListener('click', () => {
      for (const other of document.querySelectorAll('.settings-tab')) {
        other.classList.toggle('active', other === tab);
      }
      for (const panel of document.querySelectorAll('.settings-panel')) {
        panel.classList.toggle('active', panel.dataset.panel === tab.dataset.tab);
      }
    });
  }
  $('#initialVolume').addEventListener('input', () => {
    $('#volumeLabel').textContent = `${Math.round($('#initialVolume').value * 100)}%`;
  });
  $('#cornerRadius').addEventListener('input', () => {
    $('#radiusLabel').textContent = `${$('#cornerRadius').value} px`;
  });
  $('#syncNowBtn').addEventListener('click', async () => {
    if (!SYNC || !(await SYNC.status()).driveConnected) {
      toast('Activa la sincronización con Google primero');
      return;
    }
    try {
      await SYNC.push();
      await SYNC.pull();
      toast('Sincronización completada');
      applyTheme();
      applySettingsToUi();
      refreshAccountUi();
    } catch (err) {
      toast(`Sincronización: ${err.message || err}`);
    }
  });
  $('#settingsForm').addEventListener('submit', () => {
    const s = state.settings;
    s.maxQuality = Number($('#maxQuality').value);
    s.liteMode = $('#liteMode').checked;
    s.autoplay = $('#autoplay').checked;
    s.keyboardShortcuts = $('#keyboardShortcuts').checked;
    s.showChannelAvatar = $('#showChannelAvatar').checked;
    s.autoSync = $('#autoSync').checked;
    s.reduceMotion = $('#reduceMotion').checked;
    s.density = $('#cardDensity').value;
    s.fontScale = Number($('#fontScale').value);
    s.volume = Number($('#initialVolume').value);
    s.cornerRadius = Number($('#cornerRadius').value);
    saveSettings();
    applyTheme();
    toast('Ajustes guardados');
  });
  for (const preset of document.querySelectorAll('.theme-preset')) {
    preset.addEventListener('click', () => {
      state.settings.theme = { base: preset.dataset.base, accent: preset.dataset.accent };
      applyTheme();
      saveSettings();
    });
  }
  for (const input of [$('#colorBase'), $('#colorAccent')]) {
    input.addEventListener('input', () => {
      state.settings.theme = {
        base: $('#colorBase').value,
        accent: $('#colorAccent').value
      };
      applyTheme();
    });
    input.addEventListener('change', () => saveSettings());
  }

  $('#resetSettings').addEventListener('click', () => {
    state.settings = Object.assign({}, DEFAULTS, { theme: Object.assign({}, DEFAULTS.theme) });
    saveSettings();
    applyTheme();
    applySettingsToUi();
    toast('Valores restablecidos');
  });
  $('#menuBtn').addEventListener('click', () => {
    appBody.classList.toggle('nav-open');
  });

  $('#searchForm').addEventListener('submit', (event) => {
    event.preventDefault();
    const q = searchInput.value.trim();
    if (q) { location.hash = `#/results?q=${encodeURIComponent(q)}`; searchInput.blur(); }
  });

  searchInput.addEventListener('input', () => {
    clearTimeout(state.suggestTimer);
    const q = searchInput.value.trim();
    if (q.length < 2) return;
    state.suggestTimer = setTimeout(async () => {
      try {
        const items = await api(`/api/suggest?q=${encodeURIComponent(q)}`);
        showSuggestions(items);
      } catch { /* las sugerencias son opcionales */ }
    }, 250);
  });

  function showSuggestions(items) {
    let box = $('#suggestBox');
    if (!box) {
      box = document.createElement('div');
      box.id = 'suggestBox';
      box.className = 'suggest-box';
      searchInput.parentElement.style.position = 'relative';
      searchInput.parentElement.appendChild(box);
    }
    if (!items.length) { box.remove(); return; }
    box.innerHTML = `<ul class="suggest-list">${items.map((s) => `<li data-q="${esc(s)}">${esc(s)}</li>`).join('')}</ul>`;
    box.onclick = (event) => {
      const li = event.target.closest('li');
      if (!li) return;
      searchInput.value = li.dataset.q;
      box.remove();
      location.hash = `#/results?q=${encodeURIComponent(li.dataset.q)}`;
    };
  }

  document.addEventListener('click', (event) => {
    if (!event.target.closest('.search')) $('#suggestBox')?.remove();
    const retry = event.target.closest('[data-retry]');
    if (retry) location.hash = retry.dataset.retry;
  });

  document.addEventListener('keydown', (event) => {
    if (state.settings.keyboardShortcuts === false) return;
    if (!state.player || !$('#video')) return;
    if (['INPUT', 'SELECT', 'TEXTAREA'].includes(document.activeElement.tagName)) return;
    if (dialog.open) return;
    const video = $('#video');
    switch (event.key.toLowerCase()) {
      case ' ':
      case 'k': event.preventDefault(); state.player.toggle(); break;
      case 'arrowleft': case 'j': state.player.seekBy(-5); break;
      case 'arrowright': case 'l': state.player.seekBy(5); break;
      case 'f': $('#fsBtn')?.click(); break;
      case 'm': video.muted = !video.muted; break;
    }
  });

  window.addEventListener('hashchange', render);

  async function boot() {
    let showConnectWizard = false;
    if (SYNC) {
      SYNC.setErrorHandler((err) => toast(`Sincronización: ${err.message || err}`));
      try {
        const status = await SYNC.init();
        if (status.signedIn) state.settings = loadSettings();
        let seen = false;
        try { seen = localStorage.getItem(CONNECT_SEEN_KEY) === '1'; } catch { /* modo privado */ }
        showConnectWizard = Boolean(status.desktop && !status.signedIn && !seen);
      } catch (err) {
        toast(`Sincronización: ${err.message || err}`);
      }
    }
    applyTheme();
    applySettingsToUi();
    refreshAccountUi();
    if (!location.hash) location.hash = '#/';
    render();
    if (showConnectWizard) openConnectDialog();
  }
  boot();
})();
