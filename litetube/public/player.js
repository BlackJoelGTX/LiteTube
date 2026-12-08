'use strict';

/**
 * Reproductor mínimo basado en MediaSource.
 * YouTube entrega 1080p H.264 como dos archivos fMP4 separados (vídeo + audio).
 * Este módulo los une en el navegador, sin librerías externas ni decodificación
 * por software de VP9/AV1.
 */
(function (global) {
  const CHUNK = 1024 * 1024; // 1 MiB por petición: RAM y red constantes.
  const INIT_PROBE = 128 * 1024;
  const BUFFER_AHEAD = 30;   // como máximo 30 s descargados por delante.
  const BUFFER_BEHIND = 10;  // conservamos 10 s por detrás para poder retroceder.

  function fmtTime(seconds) {
    if (!isFinite(seconds) || seconds < 0) return '0:00';
    const s = Math.floor(seconds);
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = String(s % 60).padStart(2, '0');
    return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`;
  }

  function waitEvent(target, name, timeout = 15000) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        cleanup();
        reject(new Error(`Tiempo de espera: ${name}`));
      }, timeout);
      function done() { cleanup(); resolve(); }
      function cleanup() {
        clearTimeout(timer);
        target.removeEventListener(name, done);
      }
      target.addEventListener(name, done, { once: true });
    });
  }

  function mediaUrl(url) {
    return `/api/media?url=${encodeURIComponent(url)}`;
  }

  function isH264(format) {
    return /^(avc1|h264)/i.test(format.vcodec || '');
  }

  function isHttp(format) {
    return /^https?$/i.test(format.protocol || '') && Boolean(format.url);
  }

  function isHls(format) {
    return /m3u8/i.test(format.protocol || '') || /\.m3u8/i.test(format.url || '');
  }

  function isPlayable(format) {
    return isHttp(format) || isHls(format);
  }

  function mimeFor(format, kind) {
    const type = format.family === 'webm' ? 'webm' : 'mp4';
    const codec = kind === 'video' ? format.vcodec : format.acodec;
    return `${kind}/${type}; codecs="${codec}"`;
  }

  /** Segundos descargados a partir del instante actual en un SourceBuffer. */
  function bufferedAhead(sourceBuffer, now) {
    const ranges = sourceBuffer.buffered;
    let ahead = 0;
    for (let i = 0; i < ranges.length; i++) {
      if (ranges.end(i) > now) {
        ahead = Math.max(ahead, ranges.end(i) - Math.max(ranges.start(i), now));
      }
    }
    return ahead;
  }

  /* Los HLS de YouTube para vídeo bajo demanda son de solo vídeo: si los
     elegimos (tienen mayor bitrate) el reproductor se queda sin audio. Por eso
     se usan solo cuando no existe ninguna variante HTTPS. */
  function mediaPool(formats) {
    const https = formats.filter(isHttp);
    const directVideo = https.filter((f) => f.vcodec !== 'none' && f.height > 0);
    // Si hay vídeo HTTPS, el mismo pool contiene también la pista AAC separada.
    return directVideo.length ? https : formats.filter(isPlayable);
  }

  /** Devuelve las alturas disponibles en H.264 (o el mejor códec alternativo). */
  function availableQualities(formats) {
    const pool = mediaPool(formats).filter((f) => f.height > 0);
    let h264 = pool.filter((f) => isH264(f));
    if (!h264.length) h264 = pool;
    const heights = [...new Set(h264.map((f) => f.height))].sort((a, b) => b - a);
    return heights.map((height) => ({
      height,
      codec: isH264(h264.find((f) => f.height === height)) ? 'H.264' : 'VP9/AV1'
    }));
  }

  function pickFormats(formats, maxHeight, audioId) {
    const pool = mediaPool(formats);
    let videos = pool.filter(
      (f) => isH264(f) && f.vcodec !== 'none' && f.height > 0 && f.height <= maxHeight
    );
    let codec = 'H.264';
    if (!videos.length) {
      videos = pool.filter((f) => f.vcodec !== 'none' && f.height > 0 && f.height <= maxHeight);
      codec = 'alternativo';
    }
    videos.sort((a, b) => b.height - a.height || b.bitrate - a.bitrate);
    // En directos HLS nos quedamos con una variante que ya incluya audio.
    if (!pool.some(isHttp)) {
      const muxed = videos.filter((f) => f.acodec && f.acodec !== 'none');
      if (muxed.length) videos = muxed;
    }
    const video = videos[0] || null;
    if (!video) return { video: null, audio: null, codec };

    const progressive = Boolean(video.acodec && video.acodec !== 'none');
    let audio = null;
    if (!progressive) {
      const audios = pool.filter((f) => f.vcodec === 'none' && f.acodec && f.acodec !== 'none');
      // Preferimos AAC en MP4: es el que mejor maneja el decodificador de la HD 3000.
      audios.sort((a, b) => {
        const aMp4 = a.family === 'mp4' ? 1 : 0;
        const bMp4 = b.family === 'mp4' ? 1 : 0;
        const aWanted = audioId && (a.id === audioId || a.language === audioId) ? 1 : 0;
        const bWanted = audioId && (b.id === audioId || b.language === audioId) ? 1 : 0;
        return bWanted - aWanted || bMp4 - aMp4 || b.bitrate - a.bitrate;
      });
      audio = audios[0] || null;
    }
    return { video, audio, codec, progressive };
  }

  /** Analiza cajas ISO-BMFF de nivel superior y devuelve sus límites. */
  function scanBoxes(buffer) {
    const view = new DataView(buffer);
    const boxes = [];
    let pos = 0;
    while (pos + 8 <= buffer.byteLength) {
      let size = view.getUint32(pos);
      const type = String.fromCharCode(
        view.getUint8(pos + 4), view.getUint8(pos + 5),
        view.getUint8(pos + 6), view.getUint8(pos + 7)
      );
      let header = 8;
      if (size === 1) {
        if (pos + 16 > buffer.byteLength) break;
        const big = view.getBigUint64(pos + 8);
        size = Number(big);
        header = 16;
      } else if (size === 0) {
        size = buffer.byteLength - pos;
      }
      if (size < header || pos + size > buffer.byteLength) break;
      boxes.push({ type, start: pos, end: pos + size });
      pos += size;
    }
    return boxes;
  }

  function findMoovEnd(buffer) {
    const moov = scanBoxes(buffer).find((b) => b.type === 'moov');
    return moov ? moov.end : 0;
  }

  /** Lee el índice sidx para saber en qué byte empieza cada tramo de tiempo. */
  function parseSidx(buffer) {
    const view = new DataView(buffer);
    let pos = 0;
    while (pos + 8 <= buffer.byteLength) {
      const size = view.getUint32(pos);
      const type = String.fromCharCode(
        view.getUint8(pos + 4), view.getUint8(pos + 5),
        view.getUint8(pos + 6), view.getUint8(pos + 7)
      );
      if (size < 8 || pos + size > buffer.byteLength) break;
      if (type === 'sidx') {
        const p = pos + 8;
        const version = view.getUint8(p);
        const timescale = view.getUint32(p + 8);
        if (!timescale || version > 1) return null;
        let q = p + 12;
        let firstTime;
        let firstOffset;
        if (version === 0) {
          firstTime = view.getUint32(q);
          firstOffset = view.getUint32(q + 4);
          q += 8;
        } else {
          firstTime = Number(view.getBigUint64(q));
          firstOffset = Number(view.getBigUint64(q + 8));
          q += 16;
        }
        const count = view.getUint16(q + 2);
        q += 4;
        const entries = [];
        for (let i = 0; i < count && q + 12 <= buffer.byteLength; i++) {
          entries.push({
            size: view.getUint32(q) & 0x7fffffff,
            dur: view.getUint32(q + 4)
          });
          q += 12; // size + dur + flags SAP (4 bytes)
        }
        return entries.length ? { timescale, firstTime, firstOffset, base: pos + size, entries } : null;
      }
      pos += size;
    }
    return null;
  }

  /** Byte desde el que hay que descargar para reproducir a partir de `seconds`. */
  function offsetAt(index, seconds) {
    if (!index || !index.entries.length) return null;
    let time = index.firstTime / index.timescale;
    let offset = index.base + index.firstOffset;
    let previous = offset;
    for (const entry of index.entries) {
      if (seconds < time + entry.dur / index.timescale) return previous;
      previous = offset;
      time += entry.dur / index.timescale;
      offset += entry.size;
    }
    return previous;
  }

  class LitePlayer {
    constructor(videoElement, callbacks = {}) {
      this.video = videoElement;
      this.callbacks = callbacks;
      this.controller = null;
      this.mediaSource = null;
      this.objectUrl = null;
      this.formats = null;
      this.info = null;
      this.volume = 0.8;
      this.closing = false;
      this.hls = null;
      this.inits = null;
      this.index = null;
    }

    emit(name, value) {
      if (typeof this.callbacks[name] === 'function') this.callbacks[name](value);
    }

    async rangedFetch(url, start, end, signal) {
      const response = await fetch(mediaUrl(url), {
        headers: { Range: `bytes=${start}-${end}` },
        signal
      });
      if (!response.ok && response.status !== 206) {
        throw new Error(`Error de red ${response.status}`);
      }
      return response;
    }

    async probeInit(url, signal) {
      // Pedimos un bloque pequeño y localizamos el final de la caja moov.
      let length = INIT_PROBE;
      let response = await this.rangedFetch(url, 0, length - 1, signal);
      const range = response.headers.get('content-range') || '';
      const totalMatch = range.match(/\/(\d+)\s*$/);
      const total = totalMatch ? Number(totalMatch[1]) : Number(response.headers.get('content-length')) || 0;
      length = Math.min(length, total || length);

      let buffer = await response.arrayBuffer();
      let moovEnd = findMoovEnd(buffer);
      if (!moovEnd && total > buffer.byteLength) {
        length = Math.min(total, 1024 * 1024);
        response = await this.rangedFetch(url, 0, length - 1, signal);
        buffer = await response.arrayBuffer();
        moovEnd = findMoovEnd(buffer);
      }
      if (!moovEnd) throw new Error('No se encontró el segmento de inicialización');
      return { bytes: buffer.slice(0, moovEnd), end: moovEnd, total, index: parseSidx(buffer) };
    }

    /** Descarga en ventanas: nunca supera BUFFER_AHEAD ni llena el SourceBuffer. */
    async pump(sourceBuffer, url, start, total, label, signal, onFirstChunk) {
      let offset = start;
      while (offset < total && !signal.aborted && !this.closing) {
        // Esperamos a que el reproductor consuma antes de seguir descargando.
        let waited = 0;
        while (!signal.aborted && !this.closing) {
          const now = this.video.currentTime;
          if (bufferedAhead(sourceBuffer, now) < BUFFER_AHEAD) break;
          await new Promise((resolve) => setTimeout(resolve, 400));
          if (++waited > 150) break;
        }
        if (signal.aborted || this.closing) return;

        // Liberamos el pasado: el navegador no puede expulsar lo que ya vimos.
        const ranges = sourceBuffer.buffered;
        if (ranges.length) {
          const keepFrom = Math.max(ranges.start(0), this.video.currentTime - BUFFER_BEHIND);
          if (keepFrom > ranges.start(0) + 0.5) {
            while (sourceBuffer.updating) await waitEvent(sourceBuffer, 'updateend');
            sourceBuffer.remove(ranges.start(0), keepFrom);
            await waitEvent(sourceBuffer, 'updateend');
            if (signal.aborted || this.closing) return;
          }
        }

        while (sourceBuffer.updating) await waitEvent(sourceBuffer, 'updateend');
        const end = Math.min(offset + CHUNK - 1, total - 1);
        const response = await this.rangedFetch(url, offset, end, signal);
        const buffer = await response.arrayBuffer();
        if (!buffer.byteLength) break;
        try {
          sourceBuffer.appendBuffer(buffer);
        } catch (err) {
          // Si aun así se llena, soltamos todo lo anterior al instante actual
          // y repetimos una sola vez antes de propagar el error.
          const b = sourceBuffer.buffered;
          if (!b.length) throw err;
          while (sourceBuffer.updating) await waitEvent(sourceBuffer, 'updateend');
          sourceBuffer.remove(b.start(0), Math.min(b.end(0), this.video.currentTime + 1));
          await waitEvent(sourceBuffer, 'updateend');
          sourceBuffer.appendBuffer(buffer);
        }
        offset = end + 1;
        await waitEvent(sourceBuffer, 'updateend');
        if (onFirstChunk && bufferedAhead(sourceBuffer, this.video.currentTime) >= 3) {
          onFirstChunk();
          onFirstChunk = null;
        }
      }
    }

    /* Directos: YouTube entrega HLS con segmentos MPEG-TS. hls.js los
       transmuxa a fMP4 dentro del navegador; el archivo light solo se carga
       cuando se abre un directo y todas las peticiones pasan por el proxy local. */
    ensureHls() {
      if (global.Hls) return Promise.resolve(global.Hls);
      return new Promise((resolve, reject) => {
        const script = document.createElement('script');
        script.src = '/vendor/hls.light.min.js';
        script.onload = () => global.Hls
          ? resolve(global.Hls)
          : reject(new Error('No se pudo cargar el reproductor de directos'));
        script.onerror = () => reject(new Error('No se pudo cargar el reproductor de directos'));
        document.head.appendChild(script);
      });
    }

    loadHls(videoFormat) {
      const Hls = global.Hls;
      const self = this;
      const marks = () => ({ start: 0, first: 0, end: 0 });
      class ProxyLoader {
        constructor(config) {
          this.config = config;
          this.aborted = false;
          // hls.js copia loader.stats al fragmento antes de llamar a load().
          this.stats = { aborted: false, loaded: 0, retry: 0, total: 0,
            tfirst: 0, tload: 0, loading: marks(), parsing: marks(), buffering: marks() };
        }
        load(context, config, callbacks) {
          // Los manifiestos de un directo cambian cada pocos segundos:
          // un parámetro único evita que el navegador sirva una copia vieja.
          const bust = /\.m3u8(?:$|\?)/i.test(context.url)
            ? `&_=${Date.now()}-${Math.random().toString(36).slice(2)}`
            : '';
          const target = mediaUrl(context.url) + bust;
          const stats = this.stats;
          stats.aborted = false;
          stats.loaded = 0;
          stats.total = 0;
          this.controller = new AbortController();
          const timer = setTimeout(() => {
            if (this.aborted) return;
            this.abort();
            callbacks.onTimeout(stats, context, this);
          }, Number(config.timeout) || 15000);
          fetch(target, { signal: this.controller.signal })
            .then(async (res) => {
              if (!res.ok && res.status !== 206) throw new Error(`HTTP ${res.status}`);
              const data = context.responseType === 'text'
                ? await res.text() : await res.arrayBuffer();
              clearTimeout(timer);
              if (this.aborted) return;
              stats.total = data.length || 0;
              stats.loaded = stats.total;
              callbacks.onSuccess({ url: context.url, data, code: res.status }, stats, context, null);
            })
            .catch((err) => {
              clearTimeout(timer);
              if (this.aborted) return;
              callbacks.onError({ code: 'networkError', text: err.message || String(err) }, context, stats);
            });
        }
        abort() { this.aborted = true; if (this.controller) this.controller.abort(); }
        destroy() { this.abort(); }
      }

      const hls = new Hls({
        loader: ProxyLoader,
        enableWorker: false,       // un solo hilo: menos RAM en el i3-2350M
        lowLatencyMode: false,
        autoStartLoad: true,
        maxBufferLength: 20,       // ~20 s de buffer, no crece sin límite
        maxMaxBufferLength: 40,
        backBufferLength: 20,
        liveDurationInfinity: true, // el manifiesto no tiene EXT-X-ENDLIST: es un directo
        liveSyncDurationCount: 3,   // ~15 s detrás del borde, con margen para el i3
        liveMaxLatencyDurationCount: 6,
        manifestLoadingMaxRetry: 2,
        levelLoadingMaxRetry: 2,
        fragLoadingMaxRetry: 2
      });
      this.hls = hls;
      this.emit('status', 'Conectando con el directo…');

      return new Promise((resolve) => {
        let ready = false;
        const finish = () => { if (!ready) { ready = true; resolve(); } };
        hls.on(Hls.Events.MANIFEST_PARSED, () => {
          if (self.closing) return;
          self.emit('status', '');
          self.video.play().catch(() => {});
        });
        hls.on(Hls.Events.BUFFER_APPENDED, finish);
        hls.on(Hls.Events.ERROR, (_event, data) => {
          if (self.closing || !data.fatal) return;
          if (data.type === Hls.ErrorTypes.NETWORK_ERROR) {
            self.emit('status', 'Directo: reconectando…');
            hls.startLoad();
          } else {
            self.emit('status', `Directo: ${data.details || 'error'}`);
          }
        });
        setTimeout(finish, 8000);
        hls.loadSource(videoFormat.url);
        hls.attachMedia(this.video);
      });
    }

    async loadMse(videoFormat, audioFormat, info) {
      const ms = new MediaSource();
      this.mediaSource = ms;
      this.objectUrl = URL.createObjectURL(ms);
      this.video.src = this.objectUrl;

      await waitEvent(ms, 'sourceopen');
      if (this.closing) return;
      ms.duration = info.duration || NaN;

      const videoMime = mimeFor(videoFormat, 'video');
      const audioMime = audioFormat ? mimeFor(audioFormat, 'audio') : null;
      if (!MediaSource.isTypeSupported(videoMime) || (audioMime && !MediaSource.isTypeSupported(audioMime))) {
        throw new Error('El navegador no soporta estos códecs');
      }

      const vb = ms.addSourceBuffer(videoMime);
      const ab = audioMime ? ms.addSourceBuffer(audioMime) : null;
      vb.mode = 'segments';
      if (ab) ab.mode = 'segments';

      this.emit('status', 'Preparando vídeo…');
      const vInit = await this.probeInit(videoFormat.url, this.controller.signal);
      const aInit = audioFormat ? await this.probeInit(audioFormat.url, this.controller.signal) : null;
      this.inits = { video: vInit, audio: aInit };
      this.index = { video: vInit.index, audio: aInit && aInit.index };

      vb.appendBuffer(vInit.bytes);
      await waitEvent(vb, 'updateend');
      if (ab) {
        ab.appendBuffer(aInit.bytes);
        await waitEvent(ab, 'updateend');
      }

      // Arrancamos la reproducción con el Primer fragmento de cada pista;
      // el resto se descarga en segundo plano con uso de memoria constante.
      let firstVideo;
      let firstAudio;
      const readyVideo = new Promise((resolve) => { firstVideo = resolve; });
      const readyAudio = new Promise((resolve) => { firstAudio = resolve; });
      const controller = this.controller;
      const signal = controller.signal;
      const jobs = [this.pump(vb, videoFormat.url, vInit.end, vInit.total, 'vídeo', signal, firstVideo)];
      if (ab) jobs.push(this.pump(ab, audioFormat.url, aInit.end, aInit.total, 'audio', signal, firstAudio));
      else firstAudio();
      Promise.all(jobs)
        .then(() => {
          if (!this.closing && this.controller === controller) {
            if (ms.readyState === 'open') { try { ms.endOfStream(); } catch { /* ya cerrado */ } }
            this.emit('status', '');
          }
        })
        .catch((err) => {
          if (!this.closing && this.controller === controller) {
            this.emit('status', `Error de carga: ${err.message}`);
          }
        });
      await Promise.all([readyVideo, readyAudio]);
      this.emit('status', '');
    }

    /** Carga un vídeo. quality = altura máxima en px; audioId = pista elegida. */
    async load(info, quality, audioId) {
      this.destroy();
      this.closing = false;
      this.info = info;
      this.controller = new AbortController();

      const picked = pickFormats(info.formats || [], Number(quality) || 1080, audioId);
      if (!picked.video) throw new Error('No hay formatos reproducibles para este vídeo');
      this.formats = picked;
      this.emit('codec', isHls(picked.video) ? 'HLS / directo' : picked.codec);

      if (isHls(picked.video)) {
        await this.ensureHls();
        if (this.closing) return;
        await this.loadHls(picked.video);
        return;
      }

      const progressive = info.formats.find(
        (f) => isHttp(f) && f.vcodec !== 'none' && f.acodec && f.acodec !== 'none' && f.height > 0 && f.height <= (Number(quality) || 1080)
      );

      const canMse = Boolean(global.MediaSource) && !picked.progressive;
      if (canMse) {
        try {
          await this.loadMse(picked.video, picked.audio, info);
          return;
        } catch (err) {
          if (this.closing) return;
          console.warn('MSE falló, usando fallback progresivo:', err);
          this.destroy();
          this.closing = false;
          this.controller = new AbortController();
        }
      }

      const fallback = picked.progressive ? picked.video : progressive;
      if (!fallback) throw new Error('No se pudo iniciar la reproducción');
      this.video.src = mediaUrl(fallback.url);
      this.emit('status', 'Reproduciendo formato progresivo');
    }

    play() { return this.video.play(); }
    pause() { this.video.pause(); }
    toggle() { return this.video.paused ? this.play() : (this.pause(), Promise.resolve()); }
    seekBy(seconds) {
      if (isFinite(this.video.duration)) {
        return this.seekTo(this.video.currentTime + seconds);
      }
      return Promise.resolve();
    }

    /** Salta a un instante. Si no hay datos ahí, reinicia la descarga en ese byte. */
    async seekTo(seconds) {
      if (!isFinite(seconds)) return;
      const video = this.video;
      const duration = isFinite(video.duration) ? video.duration : Number(this.info?.duration) || 0;
      const target = Math.max(0, duration ? Math.min(duration - 0.1, seconds) : seconds);
      video.currentTime = target;
      const ms = this.mediaSource;
      if (!ms || ms.readyState !== 'open' || !this.inits || isHls(this.formats?.video)) return;
      const buffered = video.buffered;
      for (let i = 0; i < buffered.length; i++) {
        if (target >= buffered.start(i) && target <= buffered.end(i) - 0.3) return;
      }
      return this.restartAt(target);
    }

    /** Crea un MediaSource nuevo y descarga desde el tramo que contiene `seconds`. */
    async restartAt(seconds, refreshAudio = false) {
      const { video: vf, audio: af } = this.formats;
      const wasPlaying = !this.video.paused;
      this.emit('status', `Buscando ${fmtTime(seconds)}…`);
      if (this.controller) this.controller.abort();
      this.controller = new AbortController();
      const controller = this.controller;
      const signal = controller.signal;

      if (refreshAudio && af) {
        const aInit = await this.probeInit(af.url, signal);
        if (this.inits) {
          this.inits.audio = aInit;
          this.index.audio = aInit.index;
        }
      }
      const inits = this.inits;
      if (!inits || !inits.video || this.closing) return;

      const oldUrl = this.objectUrl;
      const ms = new MediaSource();
      this.mediaSource = ms;
      this.objectUrl = URL.createObjectURL(ms);
      this.video.src = this.objectUrl;
      if (oldUrl) URL.revokeObjectURL(oldUrl);
      await waitEvent(ms, 'sourceopen');
      if (this.closing) return;
      ms.duration = Number(this.info?.duration) || NaN;

      const vb = ms.addSourceBuffer(mimeFor(vf, 'video'));
      vb.mode = 'segments';
      const ab = af ? ms.addSourceBuffer(mimeFor(af, 'audio')) : null;
      if (ab) ab.mode = 'segments';

      vb.appendBuffer(inits.video.bytes);
      await waitEvent(vb, 'updateend');
      if (ab) {
        ab.appendBuffer(inits.audio.bytes);
        await waitEvent(ab, 'updateend');
      }
      if (this.closing) return;
      this.video.currentTime = seconds;

      const vStart = offsetAt(this.index?.video, seconds) ?? inits.video.end;
      const aStart = offsetAt(this.index?.audio, seconds) ?? (inits.audio ? inits.audio.end : 0);
      let announced = false;
      const firstChunk = () => {
        if (!announced && !this.closing) {
          announced = true;
          this.emit('status', '');
          if (wasPlaying) this.video.play().catch(() => {});
        }
      };
      const jobs = [this.pump(vb, vf.url, vStart, inits.video.total, 'vídeo', signal, firstChunk)];
      if (ab) jobs.push(this.pump(ab, af.url, aStart, inits.audio.total, 'audio', signal, firstChunk));
      Promise.all(jobs)
        .then(() => { if (!this.closing && this.controller === controller) this.emit('status', ''); })
        .catch((err) => {
          if (!this.closing && this.controller === controller) {
            this.emit('status', `Error al buscar: ${err.message}`);
          }
        });
    }
    /** Cambia la pista de audio sin perder el instante de reproducción. */
    async setAudioTrack(id) {
      if (!this.info || !this.formats || isHls(this.formats.video)) return false;
      const fmt = (this.info.formats || []).find((f) => f.id === id);
      if (!fmt || fmt.vcodec !== 'none' || !fmt.acodec || fmt.acodec === 'none') return false;
      if (this.formats.audio && this.formats.audio.id === id) return true;
      this.formats.audio = fmt;
      try {
        await this.restartAt(this.video.currentTime, true);
        return true;
      } catch {
        return false;
      }
    }

    setVolume(value) {
      this.volume = Math.max(0, Math.min(1, value));
      this.video.volume = this.volume;
      this.video.muted = this.volume === 0;
    }

    destroy() {
      this.closing = true;
      if (this.hls) { this.hls.destroy(); this.hls = null; }
      if (this.controller) this.controller.abort();
      if (this.video) {
        this.video.pause();
        this.video.removeAttribute('src');
        this.video.load();
      }
      if (this.mediaSource && this.mediaSource.readyState === 'open') {
        try { this.mediaSource.endOfStream(); } catch { /* ya cerrado */ }
      }
      if (this.objectUrl) URL.revokeObjectURL(this.objectUrl);
      this.mediaSource = null;
      this.objectUrl = null;
      this.controller = null;
      this.formats = null;
      this.inits = null;
      this.index = null;
    }
  }

  global.LitePlayer = LitePlayer;
  global.LitePlayerUtils = { fmtTime, availableQualities, pickFormats, mediaUrl, isHls };
})(window);
