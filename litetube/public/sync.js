'use strict';

/**
 * Capa de sincronización. En el navegador (modo web) no hace nada;
 * en Electron usa el puente seguro window.desktopAuth.
 * Los datos viajan como un único JSON en Google Drive del usuario.
 */
(function (global) {
  const desktop = global.desktopAuth || null;
  const KEYS = {
    settings: 'ylt.settings',
    saved: 'ylt.saved',
    history: 'ylt.history',
    subscriptions: 'ylt.subscriptions',
    clientId: 'ylt.googleClientId',
    clientSecret: 'ylt.googleClientSecret'
  };

  let pushTimer = null;
  let onError = () => {};

  function read(key, fallback) {
    try {
      const raw = localStorage.getItem(key);
      return raw ? JSON.parse(raw) : fallback;
    } catch { return fallback; }
  }

  function write(key, value) {
    localStorage.setItem(key, JSON.stringify(value));
  }

  function snapshot() {
    return {
      version: 1,
      updatedAt: new Date().toISOString(),
      settings: read(KEYS.settings, {}),
      saved: read(KEYS.saved, []),
      history: read(KEYS.history, []),
      subscriptions: read(KEYS.subscriptions, [])
    };
  }

  function mergeById(local, remote) {
    const map = new Map();
    for (const item of [...(local || []), ...(remote || [])]) {
      if (!item || !item.id) continue;
      const previous = map.get(item.id);
      if (!previous || String(item.updatedAt || '') >= String(previous.updatedAt || '')) {
        map.set(item.id, item);
      }
    }
    return [...map.values()].sort((a, b) => String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')));
  }

  function applyRemote(data) {
    if (!data || data.version !== 1) return false;
    if (data.settings) write(KEYS.settings, Object.assign({}, read(KEYS.settings, {}), data.settings));
    write(KEYS.saved, mergeById(read(KEYS.saved, []), data.saved));
    write(KEYS.history, mergeById(read(KEYS.history, []), data.history).slice(0, 200));
    write(KEYS.subscriptions, mergeById(read(KEYS.subscriptions, []), data.subscriptions));
    return true;
  }

  async function status() {
    if (!desktop) return { signedIn: false, desktop: false };
    const value = await desktop.status();
    return Object.assign({ desktop: true }, value);
  }

  async function pull() {
    if (!desktop) return false;
    const data = await desktop.readSync();
    return applyRemote(data);
  }

  async function push() {
    if (!desktop) return false;
    const statusValue = await status();
    if (!statusValue.driveConnected) return false;
    await desktop.writeSync(snapshot());
    return true;
  }

  /** Guarda cambios con retardo para no escribir en Drive en cada evento. */
  function changed() {
    if (!desktop) return;
    const settings = read('ylt.settings', {});
    if (settings && settings.autoSync === false) return;
    clearTimeout(pushTimer);
    pushTimer = setTimeout(() => {
      pushTimer = null;
      push().catch((err) => onError(err));
    }, 1500);
  }

  /** Envía el último cambio pendiente al cerrar o recargar la ventana. */
  function flush() {
    if (!desktop || !pushTimer) return;
    clearTimeout(pushTimer);
    pushTimer = null;
    push().catch((err) => onError(err));
  }

  global.addEventListener('pagehide', flush);
  global.addEventListener('beforeunload', flush);

  function setClientId(clientId) {
    write(KEYS.clientId, String(clientId || '').trim());
  }

  function setClientSecret(clientSecret) {
    write(KEYS.clientSecret, String(clientSecret || '').trim());
  }

  async function signIn(clientId, clientSecret) {
    if (!desktop) throw new Error('El acceso con Google está disponible solo en la app de escritorio.');
    if (clientId) setClientId(clientId);
    if (clientSecret !== undefined) setClientSecret(clientSecret);
    const savedId = read(KEYS.clientId, '');
    const savedSecret = read(KEYS.clientSecret, '');

    // Google prohíbe pedir YouTube y Drive juntos: dos flujos, dos tokens.
    const result = await desktop.signIn(savedId, 'youtube', savedSecret);
    let driveError = null;
    try {
      const driveStatus = await desktop.signIn(savedId, 'drive', savedSecret);
      result.driveConnected = Boolean(driveStatus && driveStatus.driveConnected);
    } catch (err) {
      driveError = err;
      result.driveConnected = false;
    }
    result.driveError = driveError ? (driveError.message || String(driveError)) : '';
    result.syncActive = Boolean(result.signedIn && result.driveConnected);

    await pull().catch((err) => onError(err));
    await push().catch((err) => onError(err));
    return result;
  }

  /** Activa (o reactiva) solo la sincronización con Drive. */
  async function connectDrive(clientId, clientSecret) {
    if (!desktop) throw new Error('El acceso con Google está disponible solo en la app de escritorio.');
    if (clientId) setClientId(clientId);
    if (clientSecret !== undefined) setClientSecret(clientSecret);
    const savedId = read(KEYS.clientId, '');
    const result = await desktop.signIn(savedId, 'drive', read(KEYS.clientSecret, ''));
    await pull().catch((err) => onError(err));
    await push().catch((err) => onError(err));
    return result;
  }

  async function signOut() {
    if (!desktop) return;
    clearTimeout(pushTimer);
    return desktop.signOut();
  }

  async function importSubscriptions() {
    if (!desktop) throw new Error('Disponible solo en la app de escritorio.');
    const items = await desktop.subscriptions();
    const now = new Date().toISOString();
    const current = read(KEYS.subscriptions, []);
    const updated = items.map((item) => Object.assign({ updatedAt: now }, item));
    write(KEYS.subscriptions, mergeById(current, updated));
    changed();
    return updated.length;
  }

  async function init() {
    if (!desktop) return { signedIn: false, desktop: false };
    const value = await status();
    if (value.driveConnected) await pull().catch((err) => onError(err));
    return value;
  }

  global.Sync = {
    isDesktop: Boolean(desktop),
    status, init, signIn, connectDrive, signOut, pull, push, changed, flush,
    importSubscriptions, snapshot,
    getClientId: () => read(KEYS.clientId, ''),
    setClientId,
    getClientSecret: () => read(KEYS.clientSecret, ''),
    setClientSecret,
    setErrorHandler: (handler) => { onError = handler; }
  };
})(window);
