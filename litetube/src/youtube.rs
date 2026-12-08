//! Normalización de datos de YouTube/Piped y elección de formatos.
//!
//! Todo el trabajo pesado lo hacen yt-dlp y Piped; aquí solo se transforma su
//! JSON al contrato que ya consume el frontend (el mismo que tenía server.js).

use std::collections::HashMap;

use serde_json::{json, Value};

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn number(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

fn or_default(v: &Value, key: &str, default: &str) -> String {
    let value = text(v.get(key));
    if value.is_empty() {
        default.to_string()
    } else {
        value
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

fn starts_with_ci(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .map(|head| head.eq_ignore_ascii_case(prefix))
        .unwrap_or(false)
}

fn is_https(value: &str) -> bool {
    value.eq_ignore_ascii_case("https") || value.eq_ignore_ascii_case("https:")
}

pub fn normalize_search_item(item: &Value, index: usize) -> Value {
    let id = text(item.get("id"));
    let thumbs = item.get("thumbnails").and_then(|v| v.as_array());
    let thumb = match thumbs {
        Some(list) if list.len() > 1 => text(list[1].get("url")),
        _ => {
            let direct = text(item.get("thumbnail"));
            if direct.is_empty() {
                format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
            } else {
                direct
            }
        }
    };
    let uploaded = item
        .get("uploaded")
        .cloned()
        .or_else(|| item.get("uploadedDate").cloned())
        .or_else(|| item.get("timestamp").cloned())
        .unwrap_or(Value::Null);
    let channel = {
        let primary = text(item.get("channel"));
        if primary.is_empty() {
            text(item.get("uploader"))
        } else {
            primary
        }
    };
    let channel_id = {
        let primary = text(item.get("channel_id"));
        if primary.is_empty() {
            text(item.get("uploader_id"))
        } else {
            primary
        }
    };
    json!({
        "id": id,
        "type": or_default(item, "_type", "video"),
        "title": or_default(item, "title", "Sin título"),
        "channel": channel,
        "channelId": channel_id,
        "duration": number(item.get("duration")),
        "views": number(item.get("view_count")),
        "published": uploaded,
        "thumbnail": thumb,
        "live": text(item.get("live_status")) == "is_live",
        "index": index
    })
}

pub fn normalize_format(f: &Value) -> Value {
    let vcodec = or_default(f, "vcodec", "none");
    let acodec = or_default(f, "acodec", "none");
    let container = {
        let value = text(f.get("container"));
        if value.is_empty() {
            or_default(f, "ext", "mp4")
        } else {
            value
        }
    };
    let probe = format!(
        "{} {} {}",
        text(f.get("ext")),
        vcodec,
        acodec
    );
    let low = format!("{container} {probe}").to_lowercase();
    let family = if low.contains("webm")
        || low.contains("opus")
        || low.contains("vp9")
        || low.contains("vp8")
    {
        "webm"
    } else {
        "mp4"
    };
    let size = {
        let exact = number(f.get("filesize"));
        if exact > 0.0 {
            exact
        } else {
            number(f.get("filesize_approx"))
        }
    };
    json!({
        "id": text(f.get("format_id")),
        "height": number(f.get("height")),
        "width": number(f.get("width")),
        "fps": number(f.get("fps")),
        "vcodec": vcodec,
        "acodec": acodec,
        "family": family,
        "size": size,
        "bitrate": number(f.get("tbr")),
        "protocol": text(f.get("protocol")),
        "note": text(f.get("format_note")),
        "language": text(f.get("language")),
        "url": text(f.get("url"))
    })
}

fn language_name(code: &str) -> Option<&'static str> {
    let base = code.split('-').next().unwrap_or(code).to_lowercase();
    let name = match base.as_str() {
        "es" => "español",
        "en" => "inglés",
        "pt" => "portugués",
        "fr" => "francés",
        "de" => "alemán",
        "it" => "italiano",
        "ja" => "japonés",
        "ko" => "coreano",
        "zh" => "chino",
        "ru" => "ruso",
        "ar" => "árabe",
        "hi" => "hindi",
        "id" => "indonesio",
        "tr" => "turco",
        "pl" => "polaco",
        "nl" => "neerlandés",
        "sv" => "sueco",
        "uk" => "ucraniano",
        "vi" => "vietnamita",
        "th" => "tailandés",
        _ => return None,
    };
    Some(name)
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn audio_label(f: &Value) -> String {
    let mut note = text(f.get("note")).trim().to_string();
    let lower = note.to_lowercase();
    for suffix in [", low", ", medium", ", high"] {
        if lower.ends_with(suffix) {
            note.truncate(note.len() - suffix.len());
            note = note.trim().to_string();
            break;
        }
    }
    let letters = note.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if letters >= 3 && note.contains('(') {
        return note;
    }
    let code = text(f.get("language"));
    if !code.is_empty() {
        if let Some(name) = language_name(&code) {
            return capitalize(name);
        }
        return code;
    }
    "Audio original".to_string()
}

pub fn collect_audio_tracks(formats: &[Value]) -> Vec<Value> {
    let mut tracks: HashMap<String, Value> = HashMap::new();
    for f in formats {
        let protocol = text(f.get("protocol"));
        let vcodec = text(f.get("vcodec"));
        let acodec = text(f.get("acodec"));
        if !is_https(&protocol) || vcodec != "none" || acodec.is_empty() || acodec == "none" {
            continue;
        }
        if text(f.get("family")) != "mp4" || !starts_with_ci(&acodec, "mp4a") {
            continue;
        }
        let language = text(f.get("language"));
        let note = text(f.get("note"));
        let key = if !language.is_empty() {
            language.clone()
        } else if !note.is_empty() {
            note
        } else {
            "original".to_string()
        };
        let bitrate = number(f.get("bitrate"));
        let replace = match tracks.get(&key) {
            None => true,
            Some(current) => bitrate > number(current.get("bitrate")),
        };
        if replace {
            tracks.insert(
                key,
                json!({
                    "id": text(f.get("id")),
                    "language": language,
                    "label": audio_label(f),
                    "bitrate": bitrate
                }),
            );
        }
    }
    let mut out: Vec<Value> = tracks.into_values().collect();
    out.sort_by(|a, b| {
        text(a.get("label"))
            .to_lowercase()
            .cmp(&text(b.get("label")).to_lowercase())
    });
    out
}

pub fn normalize_video(raw: &Value) -> Value {
    let formats: Vec<Value> = raw
        .get("formats")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter(|f| {
                    let url = text(f.get("url"));
                    url.starts_with("http://") || url.starts_with("https://")
                })
                .map(normalize_format)
                .collect()
        })
        .unwrap_or_default();
    let id = text(raw.get("id"));
    let audio_tracks = collect_audio_tracks(&formats);
    let live = text(raw.get("live_status")) == "is_live" || truthy(raw.get("is_live"));
    let channel = {
        let primary = text(raw.get("channel"));
        if primary.is_empty() {
            text(raw.get("uploader"))
        } else {
            primary
        }
    };
    json!({
        "id": id,
        "title": text(raw.get("title")),
        "description": text(raw.get("description")),
        "channel": channel,
        "channelId": text(raw.get("channel_id")),
        "channelUrl": text(raw.get("channel_url")),
        "duration": number(raw.get("duration")),
        "views": number(raw.get("view_count")),
        "likes": number(raw.get("like_count")),
        "published": text(raw.get("upload_date")),
        "thumbnail": format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),
        "keywords": raw.get("tags").cloned().unwrap_or_else(|| json!([])),
        "formats": formats,
        "audioTracks": audio_tracks,
        "live": live
    })
}

pub fn has_direct_formats(video: &Value) -> bool {
    video
        .get("formats")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter().any(|f| {
                let protocol = text(f.get("protocol"));
                (protocol == "https" || protocol == "http")
                    && text(f.get("vcodec")) != "none"
                    && number(f.get("height")) > 0.0
            })
        })
        .unwrap_or(false)
}

pub fn has_muxed_hls(video: &Value) -> bool {
    video
        .get("formats")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter().any(|f| {
                text(f.get("protocol")).to_lowercase().contains("m3u8")
                    && text(f.get("vcodec")) != "none"
                    && text(f.get("acodec")) != "none"
            })
        })
        .unwrap_or(false)
}

pub fn normalize_piped_item(v: &Value, index: usize) -> Value {
    let url = text(v.get("url"));
    let mut id = url.rsplit('=').next().unwrap_or("").to_string();
    if id.is_empty() {
        id = text(v.get("videoId"));
    }
    let duration = number(v.get("duration")).max(0.0);
    let uploader_url = text(v.get("uploaderUrl"));
    let channel_id = uploader_url.rsplit('/').next().unwrap_or("").to_string();
    let uploaded = v
        .get("uploaded")
        .cloned()
        .or_else(|| v.get("uploadedDate").cloned())
        .unwrap_or(Value::Null);
    let thumb = {
        let direct = text(v.get("thumbnail"));
        if direct.is_empty() {
            format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
        } else {
            direct
        }
    };
    json!({
        "id": id,
        "type": "video",
        "title": or_default(v, "title", "Sin título"),
        "channel": text(v.get("uploaderName")),
        "channelId": channel_id,
        "duration": duration,
        "views": number(v.get("views")),
        "published": uploaded,
        "thumbnail": thumb,
        "live": truthy(v.get("live")) || number(v.get("duration")) < 0.0,
        "index": index
    })
}

pub fn channel_meta(data: &Value, fallback_id: &str) -> Value {
    let id = {
        let value = text(data.get("id"));
        if value.is_empty() {
            fallback_id.to_string()
        } else {
            value
        }
    };
    json!({
        "id": id,
        "name": text(data.get("name")),
        "avatar": text(data.get("avatarUrl")),
        "banner": text(data.get("bannerUrl")),
        "subscribers": number(data.get("subscriberCount")),
        "description": text(data.get("description")),
        "verified": truthy(data.get("verified"))
    })
}

pub fn safe_filename(title: &str, suffix: &str) -> String {
    let mut clean = String::with_capacity(title.len());
    for ch in title.chars() {
        if matches!(
            ch,
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\r' | '\n'
        ) {
            clean.push('_');
        } else {
            clean.push(ch);
        }
    }
    let mut collapsed = String::new();
    for part in clean.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(part);
    }
    let mut base: String = collapsed.chars().take(80).collect();
    if base.is_empty() {
        base = "video".to_string();
    }
    format!("{base}{suffix}")
}

/* ------------------------------------------------------------------ */
/* Selección de formatos para descarga                                  */
/* ------------------------------------------------------------------ */

pub struct DownloadOptions {
    pub audio_only: bool,
    pub quality: u32,
    pub wanted_audio: String,
    pub format: String,
    pub no_audio: bool,
    pub max_bitrate: Option<f64>,
    pub name: String,
}

pub enum Plan {
    Single {
        url: String,
        filename: String,
        mime: &'static str,
    },
    Muxed {
        video: String,
        audio: String,
        filename: String,
    },
}

fn pick_audio(formats: &[Value], wanted: &str, family: &str, max_bitrate: Option<f64>) -> Option<Value> {
    let limit = max_bitrate.unwrap_or(f64::INFINITY);
    let mut audios: Vec<&Value> = formats
        .iter()
        .filter(|f| {
            let protocol = text(f.get("protocol"));
            let acodec = text(f.get("acodec"));
            is_https(&protocol)
                && text(f.get("vcodec")) == "none"
                && !acodec.is_empty()
                && acodec != "none"
                && number(f.get("bitrate")) <= limit
        })
        .collect();

    if !wanted.is_empty() {
        let chosen: Vec<&Value> = audios
            .iter()
            .copied()
            .filter(|f| text(f.get("id")) == wanted || text(f.get("language")) == wanted)
            .collect();
        if !chosen.is_empty() {
            audios = chosen;
        }
    }

    let preferred: Vec<&Value> = if family == "webm" {
        audios
            .iter()
            .copied()
            .filter(|f| {
                text(f.get("family")) == "webm" || {
                    let codec = text(f.get("acodec")).to_lowercase();
                    codec.contains("opus") || codec.contains("vorbis")
                }
            })
            .collect()
    } else {
        audios
            .iter()
            .copied()
            .filter(|f| {
                text(f.get("family")) == "mp4" && starts_with_ci(&text(f.get("acodec")), "mp4a")
            })
            .collect()
    };
    if !preferred.is_empty() {
        audios = preferred;
    }

    audios
        .into_iter()
        .max_by(|a, b| {
            number(a.get("bitrate"))
                .partial_cmp(&number(b.get("bitrate")))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
}

fn pick_video(formats: &[Value], max_height: u32, family: &str) -> Option<Value> {
    let videos: Vec<&Value> = formats
        .iter()
        .filter(|f| {
            let protocol = text(f.get("protocol"));
            is_https(&protocol)
                && text(f.get("vcodec")) != "none"
                && number(f.get("height")) > 0.0
                && number(f.get("height")) <= max_height as f64
        })
        .collect();

    let sort = |a: &&Value, b: &&Value| {
        let height = number(b.get("height"))
            .partial_cmp(&number(a.get("height")))
            .unwrap_or(std::cmp::Ordering::Equal);
        height.then_with(|| {
            number(b.get("bitrate"))
                .partial_cmp(&number(a.get("bitrate")))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    };

    if family == "webm" {
        let mut webm: Vec<&Value> = videos
            .iter()
            .copied()
            .filter(|f| {
                text(f.get("family")) == "webm"
                    && !text(f.get("acodec")).is_empty()
                    && text(f.get("acodec")) != "none"
            })
            .collect();
        webm.sort_by(sort);
        return webm.first().map(|v| (*v).clone());
    }

    let mut h264: Vec<&Value> = videos
        .iter()
        .copied()
        .filter(|f| starts_with_ci(&text(f.get("vcodec")), "avc1") || starts_with_ci(&text(f.get("vcodec")), "h264"))
        .collect();
    let mut all = videos;
    let source = if h264.is_empty() { &mut all } else { &mut h264 };
    source.sort_by(sort);
    source.first().map(|v| (*v).clone())
}

/// Convierte la petición de descarga en un plan concreto (una pista o dos).
pub fn build_plan(info: &Value, opts: &DownloadOptions) -> Result<Plan, String> {
    let formats: Vec<Value> = info
        .get("formats")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let title = {
        let value = text(info.get("title"));
        if value.is_empty() {
            text(info.get("id"))
        } else {
            value
        }
    };

    let filename_for = |ext: &str, suffix: &str| -> String {
        let wanted = opts.name.trim();
        if wanted.is_empty() {
            safe_filename(&title, &format!("{suffix}{ext}"))
        } else {
            let mut base = wanted.to_string();
            for ending in [".mp4", ".m4a", ".webm"] {
                if base.to_lowercase().ends_with(ending) {
                    let len = base.len() - ending.len();
                    base.truncate(len);
                    break;
                }
            }
            safe_filename(&base, ext)
        }
    };

    if opts.audio_only {
        let family = if opts.format == "webm" { "webm" } else { "mp4" };
        let audio = pick_audio(&formats, &opts.wanted_audio, family, opts.max_bitrate)
            .ok_or_else(|| "No hay audio disponible en ese formato o calidad".to_string())?;
        let ext = if family == "webm" { ".webm" } else { ".m4a" };
        let mime = if family == "webm" { "audio/webm" } else { "audio/mp4" };
        let kbps = number(audio.get("bitrate")).round() as i64;
        return Ok(Plan::Single {
            url: text(audio.get("url")),
            filename: filename_for(ext, &format!("-{kbps}kbps")),
            mime,
        });
    }

    if opts.format == "webm" {
        let video = pick_video(&formats, opts.quality, "webm")
            .ok_or_else(|| "No hay WebM con audio en esa calidad".to_string())?;
        let height = number(video.get("height")).round() as i64;
        return Ok(Plan::Single {
            url: text(video.get("url")),
            filename: filename_for(".webm", &format!("-{height}p")),
            mime: "video/webm",
        });
    }

    let video = pick_video(&formats, opts.quality, "mp4")
        .ok_or_else(|| "No hay vídeo disponible en esa calidad".to_string())?;
    let height = number(video.get("height")).round() as i64;
    let filename = filename_for(".mp4", &format!("-{height}p"));

    if opts.no_audio {
        return Ok(Plan::Single {
            url: text(video.get("url")),
            filename,
            mime: "video/mp4",
        });
    }

    match pick_audio(&formats, &opts.wanted_audio, "mp4", opts.max_bitrate) {
        None => Ok(Plan::Single {
            url: text(video.get("url")),
            filename,
            mime: "video/mp4",
        }),
        Some(audio) => Ok(Plan::Muxed {
            video: text(video.get("url")),
            audio: text(audio.get("url")),
            filename,
        }),
    }
}
