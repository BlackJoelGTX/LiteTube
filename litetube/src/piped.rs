//! Cliente de Piped con failover entre instancias.
//!
//! Piped da tendencias y metadatos de canal sin invocar a yt-dlp, que es la
//! parte más lenta. Si todas las instancias fallan, quien llama usa yt-dlp.

use std::time::Duration;

use serde_json::Value;

use crate::media::UA;

pub const INSTANCES: [&str; 4] = [
    "https://pipedapi.ducks.party",
    "https://api.piped.private.coffee",
    "https://pipedapi.leptons.xyz",
    "https://pipedapi.owo.si",
];

pub async fn fetch(client: &reqwest::Client, endpoint: &str) -> Result<Value, String> {
    let mut last = "Ninguna instancia de Piped disponible".to_string();
    for base in INSTANCES {
        let url = format!("{base}{endpoint}");
        let attempt = async {
            let response = client
                .get(&url)
                .header(reqwest::header::USER_AGENT, UA)
                .timeout(Duration::from_secs(7))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("HTTP {}", status.as_u16()));
            }
            response
                .json::<Value>()
                .await
                .map_err(|e| format!("Respuesta inesperada: {e}"))
        }
        .await;
        match attempt {
            Ok(value) => return Ok(value),
            Err(error) => last = error,
        }
    }
    Err(last)
}

pub async fn trending(
    client: &reqwest::Client,
    region: &str,
) -> Result<(Vec<Value>, &'static str), String> {
    let encoded: String =
        percent_encoding::utf8_percent_encode(region, percent_encoding::NON_ALPHANUMERIC).collect();
    let mut last = "Ninguna instancia disponible".to_string();
    for base in INSTANCES {
        let url = format!("{base}/trending?region={encoded}");
        let attempt = async {
            let response = client
                .get(&url)
                .header(reqwest::header::USER_AGENT, UA)
                .timeout(Duration::from_secs(7))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("HTTP {}", status.as_u16()));
            }
            let data = response
                .json::<Value>()
                .await
                .map_err(|e| format!("Respuesta inesperada: {e}"))?;
            match data {
                Value::Array(items) => Ok(items),
                _ => Err("Respuesta inesperada de Piped".to_string()),
            }
        }
        .await;
        match attempt {
            Ok(items) => return Ok((items, base)),
            Err(error) => last = error,
        }
    }
    Err(last)
}
