//! Proxy de medios y utilidades comunes.

pub const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";

/// Whitelist para que el proxy no pueda usarse como repetidor abierto.
pub fn allowed_media_host(hostname: &str) -> bool {
    let host = hostname.to_lowercase();
    [
        "googlevideo.com",
        "googleapis.com",
        "ytimg.com",
        "youtube.com",
        "ggpht.com",
    ]
    .iter()
    .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}
