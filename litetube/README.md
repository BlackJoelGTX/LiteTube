# LiteTube (Rust + Tauri 2)

Reproductor ligero de YouTube sin anuncios, pensado para equipos antiguos
(probado con un Intel i3-2350M / 8 GB). Usa **H.264 + AAC a 1080p** con
decodificación por hardware y **no incluye Electron ni Chromium empaquetado**:
la ventana es WebView2 (el navegador que ya trae Windows 10/11).

## Arquitectura

```
litetube.exe (Rust)
├─ servidor HTTP local  127.0.0.1:47821   (axum + tokio)
│  ├─ /api/*             búsqueda, tendencias, vídeo, canales, directos…
│  ├─ /api/media         proxy con Range para el reproductor MSE/HLS
│  ├─ /api/download      descarga por HTTP (modo navegador)
│  └─ /api/desktop/*     OAuth, sincronización, carpeta y descargas a disco
├─ public/               UI y reproductor web (HTML/CSS/JS, sin frameworks)
└─ ventana Tauri 2       WebView2 apuntando al servidor local
```

- **Backend 100 % Rust**: servidor, proxy de medios, OAuth PKCE, DPAPI,
  sincronización con Drive, descargas y muxer fMP4 propio (sin ffmpeg).
- **UI**: el frontend existente (MSE + hls.js) se sirve embebido con
  `rust-embed`; así se conserva la reproducción 1080p por hardware.
- **yt-dlp** (`python -m yt_dlp`) se usa únicamente como *extractor* de
  YouTube/Piped. Rust hace todo lo demás. Se puede cambiar con las variables
  `YTDLP_PYTHON` y `YTDLP_MODULE`.

## Requisitos

- Windows 10/11 con WebView2 (viene preinstalado en Windows 11 y en la mayoría
  de Windows 10 actualizados).
- Python con `yt-dlp`: `python -m pip install -U yt-dlp`.
- Para compilar: Rust estable (`rustup`) y un toolset MSVC. En este equipo se
  usa un toolset portátil en `%USERPROFILE%\msvc`, sin Visual Studio instalado.

## Compilar

```powershell
.\build.ps1                 # cargo build --release
.\build.ps1 check           # verificación rápida de tipos
```

`build.ps1` configura `PATH`, `INCLUDE` y `LIB` con el toolset MSVC y la SDK de
Windows, y compila fuera de OneDrive (`%LOCALAPPDATA%\litetube-target`).
El ejecutable queda en:

```
%LOCALAPPDATA%\litetube-target\release\litetube.exe
```

Para depurar la ventana con las herramientas de Chromium:

```powershell
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9222"
$env:WEBVIEW2_USER_DATA_FOLDER = "$env:TEMP\litetube-webview"
.\litetube.exe
```

## Cuenta de Google (opcional)

La sincronización usa OAuth 2.0 con PKCE y redirect loopback exacto:

```
http://127.0.0.1:8788/callback
```

En Google Cloud hay que crear un cliente de tipo **Aplicación de escritorio**,
activar **YouTube Data API v3** y **Google Drive API**, añadir el correo en
«Usuarios de prueba» y pegar Client ID / Client Secret en el asistente de
LiteTube. YouTube y Drive se autorizan por separado (Google no permite pedir
ambos permisos en un solo flujo). El token se guarda cifrado con DPAPI en
`%APPDATA%\LiteTube\google-session.bin`.

## Descargas

- Calidad (hasta 1080p), formato (MP4 H.264/AAC, MP4 sin audio o WebM) y
  carpeta de destino elegibles.
- El backend escribe el archivo directamente en la carpeta (sin pasar por el
  gestor de descargas del navegador) y envía el progreso por SSE.
- El MP4 con audio se genera con un muxer fMP4 en Rust: combina los `moov` de
  vídeo y audio, reescribe el `track_ID` de audio y entrelaza los fragmentos
  por tiempo. No requiere ffmpeg.

## Notas

me quise morir al reescribir esto en Rust
