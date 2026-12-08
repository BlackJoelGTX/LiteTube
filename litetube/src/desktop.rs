//! Puente de escritorio: sesión de Google, carpeta de destino, descargas a
//! disco y progreso por Server-Sent Events.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderValue};
use axum::response::Response;
use axum::Json;
use bytes::Bytes;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::Sender;
use tokio_stream::wrappers::BroadcastStream;

use crate::api::ApiError;
use crate::state::AppState;
use crate::youtube::{DownloadOptions, Plan};

pub async fn auth_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let value = match state.auth.lock() {
        Ok(guard) => crate::auth::status(guard.as_ref()),
        Err(_) => crate::auth::status(None),
    };
    Json(value)
}

#[derive(Deserialize)]
pub struct SignInBody {
    #[serde(rename = "clientId", default)]
    client_id: String,
    #[serde(default)]
    service: String,
    #[serde(rename = "clientSecret", default)]
    client_secret: String,
}

pub async fn auth_sign_in(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SignInBody>,
) -> Result<Json<Value>, ApiError> {
    let value = crate::auth::sign_in(&state, body.client_id, body.service, body.client_secret)
        .await
        .map_err(|message| ApiError::new(400, message))?;
    Ok(Json(value))
}

pub async fn auth_sign_out(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(crate::auth::sign_out(&state))
}

pub async fn sync_read(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let value = crate::auth::read_sync(&state).await?;
    Ok(Json(value))
}

pub async fn sync_write(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let value = crate::auth::write_sync(&state, payload).await?;
    Ok(Json(value))
}

pub async fn subscriptions(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, ApiError> {
    let items = crate::auth::subscriptions(&state).await?;
    Ok(Json(json!(items)))
}

pub fn downloads_dir() -> String {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let path = PathBuf::from(profile).join("Downloads");
        if path.is_dir() {
            return path.to_string_lossy().to_string();
        }
    }
    std::env::temp_dir().to_string_lossy().to_string()
}

pub async fn info() -> Json<Value> {
    Json(json!({ "downloads": downloads_dir() }))
}

pub async fn choose_directory() -> Json<Value> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Carpeta para las descargas")
            .pick_folder()
    })
    .await
    .unwrap_or(None);
    Json(json!({
        "path": picked
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default()
    }))
}

pub async fn events(State(state): State<Arc<AppState>>) -> Response {
    let receiver = state.events.subscribe();
    let stream = BroadcastStream::new(receiver).filter_map(|message| async move {
        match message {
            Ok(frame) => Some(Ok::<Bytes, std::convert::Infallible>(Bytes::from(frame))),
            Err(_) => None,
        }
    });
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

#[derive(Deserialize)]
pub struct DownloadRequest {
    #[serde(default)]
    id: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    format: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    audio: String,
    #[serde(default)]
    quality: String,
    #[serde(default)]
    bitrate: String,
    #[serde(default)]
    noaudio: bool,
    #[serde(default)]
    directory: String,
}

pub async fn start_download(
    State(state): State<Arc<AppState>>,
    Json(request): Json<DownloadRequest>,
) -> Result<Json<Value>, ApiError> {
    if !crate::api::valid_video_id(&request.id) {
        return Err(ApiError::new(400, "ID inválido"));
    }
    let directory = request.directory.trim().to_string();
    if directory.is_empty() {
        return Err(ApiError::new(400, "Elige una carpeta de destino"));
    }
    let dir = PathBuf::from(&directory);
    if !dir.is_dir() {
        return Err(ApiError::new(400, "La carpeta de destino no existe"));
    }

    let info = crate::api::video_info(&state, &request.id)
        .await
        .map_err(ApiError::from)?;

    let options = DownloadOptions {
        audio_only: request.kind == "audio",
        quality: request.quality.trim().parse::<u32>().unwrap_or(1080),
        wanted_audio: request.audio.clone(),
        format: if request.format == "webm" {
            "webm".to_string()
        } else {
            "mp4".to_string()
        },
        no_audio: request.noaudio,
        max_bitrate: request
            .bitrate
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| *value > 0.0),
        name: request.name.clone(),
    };

    let plan = crate::youtube::build_plan(&info, &options)
        .map_err(|message| ApiError::new(404, message))?;
    let filename = match &plan {
        Plan::Single { filename, .. } => filename.clone(),
        Plan::Muxed { filename, .. } => filename.clone(),
    };
    let target = unique_path(&dir, &filename);
    let path_text = target.to_string_lossy().to_string();

    let events = state.events.clone();
    let client = state.client.clone();
    let progress_name = filename.clone();
    let done_path = path_text.clone();

    tokio::spawn(async move {
        let result = write_plan(&client, plan, &target, &progress_name, &events).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&target).await;
        }
        let frame = match result {
            Ok(()) => format!(
                "event: done\ndata: {}\n\n",
                json!({
                    "filename": progress_name,
                    "state": "completed",
                    "path": done_path
                })
            ),
            Err(message) => format!(
                "event: done\ndata: {}\n\n",
                json!({
                    "filename": progress_name,
                    "state": message,
                    "path": done_path
                })
            ),
        };
        let _ = events.send(frame);
    });

    Ok(Json(json!({
        "started": true,
        "filename": filename,
        "path": path_text
    })))
}

async fn write_plan(
    client: &reqwest::Client,
    plan: Plan,
    target: &Path,
    name: &str,
    events: &Sender<String>,
) -> Result<(), String> {
    let mut file = tokio::fs::File::create(target)
        .await
        .map_err(|e| format!("No se pudo crear el archivo: {e}"))?;

    let mut last = Instant::now();
    let mut progress = |received: u64, total: u64| {
        let finished = total > 0 && received >= total;
        if last.elapsed() >= Duration::from_millis(300) || finished {
            last = Instant::now();
            let frame = format!(
                "event: progress\ndata: {}\n\n",
                json!({
                    "filename": name,
                    "received": received,
                    "total": total,
                    "path": ""
                })
            );
            let _ = events.send(frame);
        }
    };

    match plan {
        Plan::Single { url, .. } => {
            crate::download::single_to_writer(client, &url, &mut file, &mut progress).await?;
        }
        Plan::Muxed { video, audio, .. } => {
            crate::download::mux_to_writer(client, &video, &audio, &mut file, &mut progress).await?;
        }
    }
    Ok(())
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let mut target = dir.join(name);
    if !target.exists() {
        return target;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    for index in 1..1000 {
        target = dir.join(format!("{stem} ({index}){extension}"));
        if !target.exists() {
            break;
        }
    }
    target
}
