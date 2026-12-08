use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio_util::io::ReaderStream;

use crate::state::AppState;
use crate::youtube::{DownloadOptions, Plan};

pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            message: message.into(),
        }
    }
}

impl From<String> for ApiError {
    fn from(message: String) -> Self {
        Self::new(502, message)
    }
}

impl From<&str> for ApiError {
    fn from(message: &str) -> Self {
        Self::new(502, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

pub fn valid_video_id(id: &str) -> bool {
    let length = id.chars().count();
    (6..=20).contains(&length)
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn valid_channel_id(id: &str) -> bool {
    let length = id.chars().count();
    (6..=40).contains(&length)
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/search", get(search))
        .route("/api/trending", get(trending))
        .route("/api/video", get(video))
        .route("/api/channel", get(channel))
        .route("/api/live", get(live))
        .route("/api/suggest", get(suggest))
        .route("/api/media", get(media))
        .route("/api/download", get(download))
        .route("/api/desktop/auth/status", get(crate::desktop::auth_status))
        .route(
            "/api/desktop/auth/sign-in",
            post(crate::desktop::auth_sign_in),
        )
        .route(
            "/api/desktop/auth/sign-out",
            post(crate::desktop::auth_sign_out),
        )
        .route("/api/desktop/sync/read", post(crate::desktop::sync_read))
        .route("/api/desktop/sync/write", post(crate::desktop::sync_write))
        .route(
            "/api/desktop/youtube/subscriptions",
            post(crate::desktop::subscriptions),
        )
        .route("/api/desktop/events", get(crate::desktop::events))
        .route("/api/desktop/info", get(crate::desktop::info))
        .route(
            "/api/desktop/choose-directory",
            post(crate::desktop::choose_directory),
        )
        .route(
            "/api/desktop/download",
            post(crate::desktop::start_download),
        )
        .fallback(static_file)
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "python": crate::ytdlp::python(),
        "module": crate::ytdlp::module()
    }))
}

fn parse_ndjson(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

async fn search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let term = query
        .get("q")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if term.is_empty() {
        return Err(ApiError::new(400, "Falta el término de búsqueda"));
    }
    let limit = query
        .get("limit")
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(20.0)
        .clamp(1.0, 24.0) as usize;
    let key = format!("search:{}:{limit}", term.to_lowercase());
    if let Some(cached) = state.cache_get(&key) {
        return Ok(Json(cached));
    }

    let playlist_end = format!("--playlist-end={limit}");
    let target = format!("ytsearch{limit}:{term}");
    let raw = crate::ytdlp::run(
        &[
            "--dump-json",
            "--flat-playlist",
            "--no-playlist",
            &playlist_end,
            &target,
        ],
        45,
    )
    .await?;
    let items: Vec<Value> = parse_ndjson(&raw)
        .iter()
        .enumerate()
        .map(|(index, item)| youtube_item(item, index))
        .collect();
    let body = json!({ "items": items, "query": term });
    state.cache_set(key, body.clone(), Duration::from_secs(5 * 60));
    Ok(Json(body))
}

fn youtube_item(item: &Value, index: usize) -> Value {
    crate::youtube::normalize_search_item(item, index)
}

async fn trending(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let region = query
        .get("region")
        .cloned()
        .unwrap_or_else(|| "US".to_string());
    let key = format!("trending:{region}");
    if let Some(cached) = state.cache_get(&key) {
        return Ok(Json(cached));
    }
    let (raw, source) = crate::piped::trending(&state.client, &region).await?;
    let items: Vec<Value> = raw
        .iter()
        .take(20)
        .enumerate()
        .map(|(index, item)| {
            let mut normalized = crate::youtube::normalize_piped_item(item, index);
            normalized["published"] = Value::Null;
            normalized
        })
        .collect();
    let body = json!({ "items": items, "source": source });
    state.cache_set(key, body.clone(), Duration::from_secs(10 * 60));
    Ok(Json(body))
}

async fn video(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let id = query
        .get("id")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if !valid_video_id(&id) {
        return Err(ApiError::new(400, "ID inválido"));
    }
    Ok(Json(video_info(&state, &id).await?))
}

pub async fn video_info(state: &AppState, id: &str) -> Result<Value, String> {
    let key = format!("video:{id}");
    if let Some(cached) = state.cache_get(&key) {
        return Ok(cached);
    }
    let watch_url = format!("https://www.youtube.com/watch?v={id}");
    let raw = crate::ytdlp::run(
        &[
            "--dump-single-json",
            "--skip-download",
            "--no-playlist",
            &watch_url,
        ],
        45,
    )
    .await?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Respuesta de yt-dlp inválida: {e}"))?;
    let mut info = crate::youtube::normalize_video(&parsed);

    // El cliente web devuelve los directos como HLS de solo vídeo; el cliente
    // android entrega variantes con audio mezclado que hls.js puede reproducir.
    let live = parsed
        .get("live_status")
        .and_then(|value| value.as_str())
        == Some("is_live")
        || parsed
            .get("is_live")
            .and_then(|value| value.as_bool())
            == Some(true);
    if live || !crate::youtube::has_direct_formats(&info) {
        let alternative = crate::ytdlp::run(
            &[
                "--dump-single-json",
                "--skip-download",
                "--no-playlist",
                "--extractor-args",
                "youtube:player_client=android",
                &watch_url,
            ],
            45,
        )
        .await;
        if let Ok(text) = alternative {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                let candidate = crate::youtube::normalize_video(&value);
                if crate::youtube::has_direct_formats(&candidate)
                    || (live && crate::youtube::has_muxed_hls(&candidate))
                {
                    info = candidate;
                }
            }
        }
    }

    state.cache_set(key, info.clone(), Duration::from_secs(25 * 60));
    Ok(info)
}

async fn channel(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let id = query
        .get("id")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if !valid_channel_id(&id) {
        return Err(ApiError::new(400, "ID inválido"));
    }
    let tab = match query.get("tab").map(String::as_str) {
        Some(value @ ("videos" | "streams" | "shorts" | "playlists")) => value.to_string(),
        _ => "videos".to_string(),
    };
    let key = format!("channel:{id}:{tab}");
    if let Some(cached) = state.cache_get(&key) {
        return Ok(Json(cached));
    }

    let mut meta: Option<Value> = None;
    let mut items: Vec<Value> = Vec::new();

    if let Ok(data) = crate::piped::fetch(&state.client, &format!("/channel/{id}")).await {
        meta = Some(crate::youtube::channel_meta(&data, &id));
        if tab == "videos" {
            if let Some(list) = data.get("relatedStreams").and_then(|value| value.as_array()) {
                items = list
                    .iter()
                    .enumerate()
                    .map(|(index, item)| crate::youtube::normalize_piped_item(item, index))
                    .collect();
            }
        }
    }

    if items.is_empty() {
        let target = format!("https://www.youtube.com/channel/{id}/{tab}");
        let raw = crate::ytdlp::run(
            &[
                "--dump-json",
                "--flat-playlist",
                "--playlist-end=30",
                &target,
            ],
            45,
        )
        .await?;
        items = parse_ndjson(&raw)
            .iter()
            .enumerate()
            .map(|(index, item)| youtube_item(item, index))
            .collect();
    }

    let body = json!({
        "channel": meta.unwrap_or_else(|| json!({ "id": id, "name": "" })),
        "items": items,
        "tab": tab
    });
    state.cache_set(key, body.clone(), Duration::from_secs(10 * 60));
    Ok(Json(body))
}

async fn live(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let term = query
        .get("q")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let key = format!("live:{}", term.to_lowercase());
    if let Some(cached) = state.cache_get(&key) {
        return Ok(Json(cached));
    }
    let search_for = if term.is_empty() {
        "live stream ahora".to_string()
    } else {
        term.clone()
    };
    let raw = crate::ytdlp::run(
        &[
            "--dump-json",
            "--flat-playlist",
            "--no-playlist",
            "--playlist-end=24",
            &format!("ytsearch24:{search_for}"),
        ],
        60,
    )
    .await?;
    let all: Vec<Value> = parse_ndjson(&raw)
        .iter()
        .enumerate()
        .map(|(index, item)| youtube_item(item, index))
        .collect();
    let items: Vec<Value> = if term.is_empty() {
        all.into_iter()
            .filter(|item| item.get("live").and_then(|v| v.as_bool()) == Some(true))
            .take(20)
            .collect()
    } else {
        all.into_iter().take(20).collect()
    };
    let body = json!({ "items": items, "query": search_for });
    state.cache_set(key, body.clone(), Duration::from_secs(2 * 60));
    Ok(Json(body))
}

async fn suggest(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let term = query
        .get("q")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if term.is_empty() {
        return Ok(Json(json!([])));
    }
    let encoded: String =
        percent_encoding::utf8_percent_encode(&term, percent_encoding::NON_ALPHANUMERIC).collect();
    let url = format!(
        "https://suggestqueries.google.com/complete/search?client=firefox&hl=es&q={encoded}"
    );
    let response = state
        .client
        .get(url)
        .header(reqwest::header::USER_AGENT, crate::media::UA)
        .send()
        .await
        .map_err(|e| ApiError::from(e.to_string()))?;
    if !response.status().is_success() {
        return Err(ApiError::new(502, format!("HTTP {}", response.status().as_u16())));
    }
    let data: Value = response
        .json()
        .await
        .map_err(|e| ApiError::new(502, e.to_string()))?;
    let suggestions: Vec<Value> = data
        .get(1)
        .and_then(|value| value.as_array())
        .map(|list| list.iter().take(8).cloned().collect())
        .unwrap_or_default();
    Ok(Json(Value::Array(suggestions)))
}

async fn media(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let target = query.get("url").cloned().unwrap_or_default();
    if target.is_empty() {
        return Err(ApiError::new(400, "Falta url"));
    }
    let parsed = url::Url::parse(&target).map_err(|_| ApiError::new(400, "URL inválida"))?;
    if parsed.scheme() != "https" || !crate::media::allowed_media_host(parsed.host_str().unwrap_or(""))
    {
        return Err(ApiError::new(403, "Host no permitido"));
    }

    let mut request = state
        .client
        .get(parsed.as_str())
        .header(reqwest::header::USER_AGENT, crate::media::UA)
        .header(reqwest::header::ACCEPT, "*/*");
    if let Some(range) = headers.get(header::RANGE).and_then(|value| value.to_str().ok()) {
        request = request.header(reqwest::header::RANGE, range);
    }
    let upstream = request
        .send()
        .await
        .map_err(|e| ApiError::new(502, e.to_string()))?;
    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let is_playlist = parsed.path().to_lowercase().contains(".m3u8");
    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let content_length = upstream.headers().get(reqwest::header::CONTENT_LENGTH).cloned();
    let content_range = upstream.headers().get(reqwest::header::CONTENT_RANGE).cloned();

    let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
    *response.status_mut() = status;
    let output = response.headers_mut();
    output.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    output.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    output.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if is_playlist {
            "no-store"
        } else {
            "public, max-age=3600"
        }),
    );
    output.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    if let Some(value) = content_length {
        output.insert(header::CONTENT_LENGTH, value);
    }
    if let Some(value) = content_range {
        output.insert(header::CONTENT_RANGE, value);
    }
    Ok(response)
}

fn content_disposition(filename: &str) -> String {
    let ascii: String = filename
        .chars()
        .map(|c| {
            if (' '..='~').contains(&c) && c != '"' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded = percent_encoding::utf8_percent_encode(filename, percent_encoding::NON_ALPHANUMERIC)
        .to_string();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

async fn single_response(
    state: &AppState,
    url: &str,
    filename: &str,
    mime: &str,
) -> Result<Response, String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("URL de medios inválida: {e}"))?;
    if parsed.scheme() != "https" || !crate::media::allowed_media_host(parsed.host_str().unwrap_or(""))
    {
        return Err("Host de medios no permitido".to_string());
    }
    let upstream = state
        .client
        .get(parsed.as_str())
        .header(reqwest::header::USER_AGENT, crate::media::UA)
        .send()
        .await
        .map_err(|e| format!("No se pudo contactar con el servidor de medios: {e}"))?;
    if !upstream.status().is_success() {
        return Err(format!("HTTP {}", upstream.status().as_u16()));
    }
    let length = upstream.headers().get(reqwest::header::CONTENT_LENGTH).cloned();
    let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
    let output = response.headers_mut();
    output.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    output.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition(filename))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
    );
    output.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    output.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    if let Some(length) = length {
        output.insert(header::CONTENT_LENGTH, length);
    }
    Ok(response)
}

async fn download(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let id = query
        .get("id")
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if !valid_video_id(&id) {
        return Err(ApiError::new(400, "ID inválido"));
    }
    let info = video_info(&state, &id).await?;

    let options = DownloadOptions {
        audio_only: query.get("type").map(|value| value == "audio").unwrap_or(false),
        quality: query
            .get("quality")
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(1080),
        wanted_audio: query.get("audio").cloned().unwrap_or_default(),
        format: query
            .get("format")
            .cloned()
            .unwrap_or_else(|| "mp4".to_string())
            .to_lowercase(),
        no_audio: query.get("noaudio").map(|value| value == "1").unwrap_or(false),
        max_bitrate: query
            .get("bitrate")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| *value > 0.0),
        name: query
            .get("name")
            .cloned()
            .unwrap_or_default()
            .trim()
            .to_string(),
    };

    let plan = crate::youtube::build_plan(&info, &options).map_err(|message| ApiError::new(404, message))?;
    match plan {
        Plan::Single {
            url,
            filename,
            mime,
        } => single_response(&state, &url, &filename, mime)
            .await
            .map_err(ApiError::from),
        Plan::Muxed {
            video,
            audio,
            filename,
        } => {
            let (client_side, server_side) = tokio::io::duplex(1024 * 1024);
            let client = state.client.clone();
            tokio::spawn(async move {
                let mut writer = client_side;
                let mut progress = |_received: u64, _total: u64| {};
                let _ =
                    crate::download::mux_to_writer(&client, &video, &audio, &mut writer, &mut progress)
                        .await;
                let _ = tokio::io::AsyncWriteExt::shutdown(&mut writer).await;
            });
            let body = Body::from_stream(ReaderStream::new(server_side));
            let mut response = Response::new(body);
            let output = response.headers_mut();
            output.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
            output.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&content_disposition(&filename))
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            );
            output.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            output.insert(
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            );
            Ok(response)
        }
    }
}

#[derive(rust_embed::RustEmbed)]
#[folder = "public/"]
struct Assets;

async fn static_file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if path.split('/').any(|part| part == "..") {
        return (StatusCode::FORBIDDEN, "Acceso denegado").into_response();
    }
    match Assets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let mut response = Response::new(Body::from(file.data.into_owned()));
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime.as_ref())
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response
        }
        None => (StatusCode::NOT_FOUND, "No encontrado").into_response(),
    }
}
