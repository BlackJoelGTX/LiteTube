'use strict';

/**
 * Puente de escritorio sin Electron.
 *
 * La app corre dentro de una ventana WebView2 servida por el backend Rust en
 * 127.0.0.1. Aquí se expone la misma forma que tenía el preload de Electron
 * (window.desktopAuth / window.desktopDownload), pero hablando por HTTP con
 * el servidor local: sin IPC, sin Node y sin privilegios en la página.
 */
(function (global) {
  if (global.__LITETUBE_BRIDGE__) return;
  global.__LITETUBE_BRIDGE__ = true;

  async function call(path, options) {
    const response = await fetch(path, options);
    const text = await response.text();
    let data = null;
    if (text) {
      try { data = JSON.parse(text); } catch { data = text; }
    }
    if (!response.ok) {
      throw new Error((data && data.error) || `Error ${response.status}`);
    }
    if (data && data.error) throw new Error(data.error);
    return data;
  }

  const post = (path, body) => call(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body === undefined ? {} : body)
  });

  global.desktopAuth = {
    status: () => call('/api/desktop/auth/status'),
    signIn: (clientId, service, clientSecret) =>
      post('/api/desktop/auth/sign-in', { clientId, service, clientSecret }),
    signOut: () => post('/api/desktop/auth/sign-out'),
    readSync: () => post('/api/desktop/sync/read'),
    writeSync: (payload) => post('/api/desktop/sync/write', payload),
    subscriptions: () => post('/api/desktop/youtube/subscriptions')
  };

  /* Progreso de descargas por Server-Sent Events (una sola conexión). */
  const progressHandlers = [];
  const doneHandlers = [];
  let source = null;

  function connect() {
    if (source) return;
    source = new EventSource('/api/desktop/events');
    source.addEventListener('progress', (event) => {
      let data;
      try { data = JSON.parse(event.data); } catch { return; }
      for (const handler of progressHandlers) {
        try { handler(data); } catch { /* un handler roto no corta el resto */ }
      }
    });
    source.addEventListener('done', (event) => {
      let data;
      try { data = JSON.parse(event.data); } catch { return; }
      for (const handler of doneHandlers) {
        try { handler(data); } catch { /* idem */ }
      }
    });
  }

  global.desktopDownload = {
    isDesktop: true,
    defaultDirectory: async () => {
      const info = await call('/api/desktop/info');
      return (info && info.downloads) || '';
    },
    chooseDirectory: async () => {
      const result = await post('/api/desktop/choose-directory');
      return (result && result.path) || '';
    },
    startDownload: async (payload) => {
      connect();
      return post('/api/desktop/download', payload);
    },
    onProgress: (handler) => { connect(); progressHandlers.push(handler); },
    onDone: (handler) => { connect(); doneHandlers.push(handler); }
  };
})(window);
