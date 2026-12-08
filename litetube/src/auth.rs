//! OAuth 2.0 (PKCE, loopback) y sincronización con Google Drive y YouTube.
//!
//! Igual que en la versión Electron, YouTube y Drive se autorizan por separado:
//! Google no permite pedir `drive.file` y `youtube.readonly` a la vez.
//! La sesión se guarda cifrada con DPAPI en %APPDATA%\LiteTube.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::state::AppState;

const REDIRECT_PORT: u16 = 8788;
const REDIRECT_URI: &str = "http://127.0.0.1:8788/callback";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v3/userinfo";
const SYNC_FILE_NAME: &str = "youtube-lite-sync.json";
const APP_PROPERTY: &str = "youtube-lite";

const SCOPE_YOUTUBE: &str =
    "openid email profile https://www.googleapis.com/auth/youtube.readonly";
const SCOPE_DRIVE: &str = "openid email profile https://www.googleapis.com/auth/drive.file";

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Token {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Session {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub picture: String,
    #[serde(default)]
    pub youtube: Option<Token>,
    #[serde(default)]
    pub drive: Option<Token>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn store_path() -> std::path::PathBuf {
    let base = std::env::var("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("LiteTube");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("google-session.bin")
}

pub fn load_session() -> Option<Session> {
    let data = std::fs::read(store_path()).ok()?;
    let plain = crate::dpapi::unprotect(&data).ok()?;
    let mut value: Value = serde_json::from_slice(&plain).ok()?;

    // Migración de sesiones antiguas con un único token combinado.
    if value.get("access_token").is_some() && value.get("youtube").is_none() {
        let legacy = json!({
            "access_token": value.get("access_token").cloned().unwrap_or(Value::Null),
            "refresh_token": value.get("refresh_token").cloned().unwrap_or(Value::Null),
            "expires_at": value.get("expires_at").cloned().unwrap_or(Value::Null)
        });
        value["youtube"] = legacy;
        if let Some(object) = value.as_object_mut() {
            object.remove("access_token");
            object.remove("refresh_token");
            object.remove("expires_at");
        }
    }
    serde_json::from_value(value).ok()
}

pub fn persist(session: &Session) {
    let Ok(text) = serde_json::to_vec(session) else {
        return;
    };
    let Ok(cipher) = crate::dpapi::protect(&text) else {
        return;
    };
    let _ = std::fs::write(store_path(), cipher);
}

pub fn status(session: Option<&Session>) -> Value {
    match session {
        None => json!({
            "signedIn": false,
            "driveConnected": false,
            "syncActive": false
        }),
        Some(session) => {
            let youtube = session.youtube.is_some();
            let drive = session.drive.is_some();
            json!({
                "signedIn": youtube,
                "driveConnected": drive,
                "syncActive": youtube && drive,
                "email": session.email,
                "name": session.name,
                "picture": session.picture
            })
        }
    }
}

pub fn sign_out(state: &AppState) -> Value {
    if let Ok(mut guard) = state.auth.lock() {
        *guard = None;
    }
    let _ = std::fs::remove_file(store_path());
    status(None)
}

fn friendly_google_error(code: &str) -> String {
    let message = match code {
        "redirect_uri_mismatch" => "URI de redirección no autorizada. En Google Cloud usa «Aplicación de escritorio» y añade exactamente http://127.0.0.1:8788/callback.",
        "invalid_client" => "Client ID no reconocido. Copia el ID completo de tu cliente OAuth de escritorio.",
        "unauthorized_client" => "Cliente no autorizado. Añade tu correo a «Usuarios de prueba» y activa Drive API y YouTube Data API v3.",
        "invalid_request" => "Google rechazó los permisos. LiteTube pide YouTube y Drive por separado; actualiza la app si vuelve a aparecer.",
        "invalid_scope" => "Google rechazó los permisos solicitados. Comprueba que Drive API y YouTube Data API v3 estén activas en tu proyecto.",
        "access_denied" => "Tu correo no está en «Usuarios de prueba». Abre console.cloud.google.com/apis/credentials/consent, pulsa «Añadir usuarios» y escribe tu correo de Google; luego vuelve a LiteTube y pulsa «Conectar».",
        "invalid_grant" => "El código de acceso caducó. Vuelve a pulsar «Conectar» e inicia sesión de nuevo.",
        other => return format!("Google devolvió: {}", if other.is_empty() { "error desconocido" } else { other }),
    };
    message.to_string()
}

fn valid_client_id(value: &str) -> bool {
    if !value.ends_with(".apps.googleusercontent.com") {
        return false;
    }
    let prefix = value.split('-').next().unwrap_or("");
    prefix.len() >= 10
        && prefix.chars().all(|c| c.is_ascii_digit())
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

async fn bind_loopback() -> Result<tokio::net::TcpListener, String> {
    for attempt in 0..21 {
        match tokio::net::TcpListener::bind(("127.0.0.1", REDIRECT_PORT)).await {
            Ok(listener) => return Ok(listener),
            Err(error) => {
                if attempt == 20 {
                    return Err(format!(
                        "No se pudo abrir el puerto {REDIRECT_PORT}: {error}"
                    ));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
    }
    unreachable!()
}

async fn respond(socket: &mut tokio::net::TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.as_bytes().len(),
        body
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

pub async fn sign_in(
    state: &AppState,
    client_id: String,
    service: String,
    client_secret: String,
) -> Result<Value, String> {
    let clean_id = client_id.trim().to_string();
    if !valid_client_id(&clean_id) {
        return Err("Introduce un Client ID válido de Google (termina en .apps.googleusercontent.com).".to_string());
    }
    let kind = if service == "drive" { "drive" } else { "youtube" };
    let _guard = state
        .auth_guard
        .try_lock()
        .map_err(|_| "Ya hay un inicio de sesión en curso.".to_string())?;

    let existing = state.auth.lock().ok().and_then(|guard| guard.clone());
    let clean_secret = if client_secret.trim().is_empty() {
        existing
            .as_ref()
            .map(|session| session.client_secret.clone())
            .unwrap_or_default()
    } else {
        client_secret.trim().to_string()
    };

    let mut verifier_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut verifier_bytes);
    let verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
    let mut state_bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut state_bytes);
    let state_param = URL_SAFE_NO_PAD.encode(state_bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let scope = if kind == "drive" { SCOPE_DRIVE } else { SCOPE_YOUTUBE };

    let mut auth_url = url::Url::parse(AUTH_URL).map_err(|e| e.to_string())?;
    {
        let mut query = auth_url.query_pairs_mut();
        query.append_pair("client_id", &clean_id);
        query.append_pair("redirect_uri", REDIRECT_URI);
        query.append_pair("response_type", "code");
        query.append_pair("scope", scope);
        query.append_pair("state", &state_param);
        query.append_pair("code_challenge", &challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("access_type", "offline");
        query.append_pair("prompt", "consent");
    }

    let listener = bind_loopback().await?;
    open::that(auth_url.as_str()).map_err(|e| format!("No se pudo abrir Google: {e}"))?;

    let accepted = tokio::time::timeout(Duration::from_secs(300), listener.accept())
        .await
        .map_err(|_| "Se agotó el tiempo para iniciar sesión.".to_string())?
        .map_err(|e| format!("No se pudo recibir la respuesta de Google: {e}"))?;
    let (mut socket, _) = accepted;

    let mut buffer = vec![0u8; 8192];
    let read = socket.read(&mut buffer).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&buffer[..read]).to_string();
    let target = request
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("/");
    let callback = url::Url::parse(&format!("http://127.0.0.1:{REDIRECT_PORT}{target}"))
        .map_err(|_| "Respuesta de Google no válida.".to_string())?;

    if callback.path() != "/callback" {
        respond(&mut socket, "<h2>No encontrado</h2>").await;
        return Err("Respuesta de Google no válida.".to_string());
    }

    let params: HashMap<String, String> = callback.query_pairs().into_owned().collect();
    let error = params.get("error").cloned().unwrap_or_default();
    let code = params.get("code").cloned().unwrap_or_default();
    let returned_state = params.get("state").cloned().unwrap_or_default();

    if !error.is_empty() || code.is_empty() || returned_state != state_param {
        respond(
            &mut socket,
            "<h2>No se pudo completar el acceso</h2><p>Puedes cerrar esta ventana y volver a LiteTube.</p>",
        )
        .await;
        return Err(if !error.is_empty() {
            friendly_google_error(&error)
        } else {
            "Respuesta de Google no válida.".to_string()
        });
    }

    let success_body = if kind == "youtube" {
        "<h2>Listo</h2><p>Cuenta de YouTube conectada. Vuelve a LiteTube.</p>"
    } else {
        "<h2>Listo</h2><p>Sincronización activada. Vuelve a LiteTube.</p>"
    };
    respond(&mut socket, success_body).await;

    let mut form: Vec<(&str, String)> = vec![
        ("code", code),
        ("client_id", clean_id.clone()),
        ("redirect_uri", REDIRECT_URI.to_string()),
        ("grant_type", "authorization_code".to_string()),
        ("code_verifier", verifier),
    ];
    if !clean_secret.is_empty() {
        form.push(("client_secret", clean_secret.clone()));
    }

    let response = state
        .client
        .post(TOKEN_URL)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("No se pudo canjear el código: {e}"))?;
    let ok = response.status().is_success();
    let tokens: Value = response.json().await.unwrap_or(Value::Null);
    if !ok {
        let detail = tokens
            .get("error_description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if detail.to_lowercase().contains("client_secret is missing") {
            return Err("Google exige el Client Secret. Cópialo desde Google Cloud (debajo del Client ID) y pégalo en el asistente de LiteTube.".to_string());
        }
        let token_error = tokens
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Error al canjear el código");
        let message = friendly_google_error(token_error);
        return Err(if detail.is_empty() {
            message
        } else {
            format!("{message} ({detail})")
        });
    }

    let access_token = tokens
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Google no devolvió un token de acceso.".to_string())?
        .to_string();
    let expires_in = tokens
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    let new_refresh = tokens
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    // Perfil: email, nombre y foto (no es crítico si falla).
    let mut profile = (String::new(), String::new(), String::new());
    if let Ok(response) = state
        .client
        .get(USERINFO_URL)
        .bearer_auth(&access_token)
        .send()
        .await
    {
        if response.status().is_success() {
            if let Ok(info) = response.json::<Value>().await {
                profile = (
                    info.get("email").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    info.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    info.get("picture").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                );
            }
        }
    }

    let mut guard = state
        .auth
        .lock()
        .map_err(|_| "No se pudo guardar la sesión.".to_string())?;
    let session = guard.get_or_insert_with(Session::default);
    session.client_id = clean_id;
    session.client_secret = clean_secret;
    if !profile.0.is_empty() {
        session.email = profile.0;
    }
    if !profile.1.is_empty() {
        session.name = profile.1;
    }
    if !profile.2.is_empty() {
        session.picture = profile.2;
    }
    let previous_refresh = session
        .youtube
        .as_ref()
        .and_then(|token| token.refresh_token.clone())
        .or_else(|| {
            session
                .drive
                .as_ref()
                .and_then(|token| token.refresh_token.clone())
        });
    let token = Token {
        access_token,
        refresh_token: new_refresh.or(previous_refresh),
        expires_at: Some(now_ms() + expires_in * 1000),
    };
    if kind == "drive" {
        session.drive = Some(token);
    } else {
        session.youtube = Some(token);
    }
    persist(session);
    Ok(status(Some(session)))
}

fn clone_session(state: &AppState) -> Result<Option<Session>, String> {
    state
        .auth
        .lock()
        .map(|guard| guard.clone())
        .map_err(|_| "Sesión no disponible.".to_string())
}

pub async fn access_token(state: &AppState, service: &str) -> Result<String, String> {
    let session = clone_session(state)?.ok_or_else(|| {
        if service == "drive" {
            "Activa la sincronización con Google primero.".to_string()
        } else {
            "Inicia sesión con Google primero.".to_string()
        }
    })?;
    let current = if service == "drive" {
        session.drive.clone()
    } else {
        session.youtube.clone()
    }
    .ok_or_else(|| {
        if service == "drive" {
            "Activa la sincronización con Google primero.".to_string()
        } else {
            "Inicia sesión con Google primero.".to_string()
        }
    })?;

    if let Some(expires_at) = current.expires_at {
        if expires_at > now_ms() + 60_000 {
            return Ok(current.access_token);
        }
    }
    let refresh_token = current
        .refresh_token
        .clone()
        .ok_or_else(|| "La sesión caducó. Vuelve a pulsar «Conectar».".to_string())?;

    let mut form: Vec<(&str, String)> = vec![
        ("client_id", session.client_id.clone()),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token".to_string()),
    ];
    if !session.client_secret.is_empty() {
        form.push(("client_secret", session.client_secret.clone()));
    }

    let response = state
        .client
        .post(TOKEN_URL)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("No se pudo renovar la sesión: {e}"))?;
    let ok = response.status().is_success();
    let tokens: Value = response.json().await.unwrap_or(Value::Null);
    if !ok {
        let detail = tokens
            .get("error_description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let error = tokens.get("error").and_then(|v| v.as_str()).unwrap_or("");
        let message = friendly_google_error(error);
        return Err(if detail.is_empty() {
            message
        } else {
            format!("{message} ({detail})")
        });
    }

    let access = tokens
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Google no devolvió un token de acceso.".to_string())?
        .to_string();
    let expires_in = tokens
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);

    if let Ok(mut guard) = state.auth.lock() {
        if let Some(session) = guard.as_mut() {
            let target = if service == "drive" {
                session.drive.as_mut()
            } else {
                session.youtube.as_mut()
            };
            if let Some(token) = target {
                token.access_token = access.clone();
                token.expires_at = Some(now_ms() + expires_in * 1000);
                if let Some(new_refresh) = tokens.get("refresh_token").and_then(|v| v.as_str()) {
                    token.refresh_token = Some(new_refresh.to_string());
                }
            }
            persist(session);
        }
    }
    Ok(access)
}

async fn google_api(
    state: &AppState,
    url: &str,
    method: reqwest::Method,
    body: Option<(String, Vec<u8>)>,
    service: &str,
) -> Result<reqwest::Response, String> {
    let token = access_token(state, service).await?;
    let mut request = state
        .client
        .request(method, url)
        .bearer_auth(token)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some((content_type, data)) = body {
        request = request
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(data);
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("No se pudo contactar con Google: {e}"))?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .and_then(|message| message.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        return Err(if detail.is_empty() {
            format!("Google devolvió {status}")
        } else {
            format!("Google devolvió {status}: {detail}")
        });
    }
    Ok(response)
}

async fn find_sync_file(state: &AppState) -> Result<Option<Value>, String> {
    let query = format!(
        "appProperties has {{ key='{APP_PROPERTY}' and value='{APP_PROPERTY}' }} and trashed = false"
    );
    let encoded: String =
        percent_encoding::utf8_percent_encode(&query, percent_encoding::NON_ALPHANUMERIC).collect();
    let url = format!(
        "https://www.googleapis.com/drive/v3/files?q={encoded}&fields=files(id,modifiedTime)&spaces=drive&pageSize=10"
    );
    let response = google_api(state, &url, reqwest::Method::GET, None, "drive").await?;
    let data: Value = response
        .json()
        .await
        .map_err(|e| format!("Respuesta de Drive inválida: {e}"))?;
    Ok(data
        .get("files")
        .and_then(|files| files.as_array())
        .and_then(|files| files.first())
        .cloned())
}

pub async fn read_sync(state: &AppState) -> Result<Value, String> {
    let session = clone_session(state)?;
    let Some(session) = session else {
        return Ok(Value::Null);
    };
    if session.drive.is_none() {
        return Ok(Value::Null);
    }
    let Some(file) = find_sync_file(state).await? else {
        return Ok(Value::Null);
    };
    let Some(id) = file.get("id").and_then(|v| v.as_str()) else {
        return Ok(Value::Null);
    };
    let url = format!("https://www.googleapis.com/drive/v3/files/{id}?alt=media");
    let response = google_api(state, &url, reqwest::Method::GET, None, "drive").await?;
    Ok(response.json::<Value>().await.unwrap_or(Value::Null))
}

pub async fn write_sync(state: &AppState, payload: Value) -> Result<Value, String> {
    let session = clone_session(state)?;
    let Some(session) = session else {
        return Ok(json!({ "skipped": true }));
    };
    if session.drive.is_none() {
        return Ok(json!({ "skipped": true }));
    }

    let file = find_sync_file(state).await?;
    let body = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;

    if let Some(file) = file.as_ref().and_then(|f| f.get("id")).and_then(|v| v.as_str()) {
        let url = format!(
            "https://www.googleapis.com/upload/drive/v3/files/{file}?uploadType=media"
        );
        google_api(
            state,
            &url,
            reqwest::Method::PATCH,
            Some(("application/json".to_string(), body)),
            "drive",
        )
        .await?;
        return Ok(json!({ "id": file }));
    }

    let mut random = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut random);
    let hex: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let boundary = format!("----LiteTube{hex}");
    let metadata = json!({
        "name": SYNC_FILE_NAME,
        "mimeType": "application/json",
        "appProperties": { "youtube-lite": APP_PROPERTY },
        "description": "Datos sincronizados por LiteTube (guardados, ajustes e historial)."
    });
    let metadata_text = serde_json::to_string(&metadata).map_err(|e| e.to_string())?;
    let payload_text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;

    let mut multipart = Vec::new();
    multipart.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata_text}\r\n"
        )
        .as_bytes(),
    );
    multipart.extend_from_slice(
        format!("--{boundary}\r\nContent-Type: application/json\r\n\r\n{payload_text}\r\n")
            .as_bytes(),
    );
    multipart.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let url = "https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart&fields=id";
    let response = google_api(
        state,
        url,
        reqwest::Method::POST,
        Some((format!("multipart/related; boundary={boundary}"), multipart)),
        "drive",
    )
    .await?;
    Ok(response.json::<Value>().await.unwrap_or(Value::Null))
}

pub async fn subscriptions(state: &AppState) -> Result<Vec<Value>, String> {
    let session = clone_session(state)?;
    let Some(session) = session else {
        return Err("Conecta tu cuenta de Google para importar suscripciones.".to_string());
    };
    if session.youtube.is_none() {
        return Err("Conecta tu cuenta de Google para importar suscripciones.".to_string());
    }

    let mut items = Vec::new();
    let mut page_token = String::new();
    for _ in 0..10 {
        let mut url =
            url::Url::parse("https://www.googleapis.com/youtube/v3/subscriptions")
                .map_err(|e| e.to_string())?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("part", "snippet");
            query.append_pair("mine", "true");
            query.append_pair("maxResults", "50");
            if !page_token.is_empty() {
                query.append_pair("pageToken", &page_token);
            }
        }
        let response =
            google_api(state, url.as_str(), reqwest::Method::GET, None, "youtube").await?;
        let data: Value = response
            .json()
            .await
            .map_err(|e| format!("Respuesta de YouTube inválida: {e}"))?;
        if let Some(list) = data.get("items").and_then(|v| v.as_array()) {
            for item in list {
                let snippet = item.get("snippet").unwrap_or(&Value::Null);
                let id = snippet
                    .pointer("/resourceId/channelId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let title = snippet
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let thumbnail = snippet
                    .pointer("/thumbnails/medium/url")
                    .or_else(|| snippet.pointer("/thumbnails/default/url"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                items.push(json!({
                    "id": id,
                    "title": title,
                    "thumbnail": thumbnail
                }));
            }
        }
        page_token = data
            .get("nextPageToken")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if page_token.is_empty() {
            break;
        }
    }
    Ok(items)
}
