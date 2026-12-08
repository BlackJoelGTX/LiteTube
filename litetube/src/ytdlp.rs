//! Invocación de yt-dlp (Python) con timeout y sin ventana de consola.
//!
//! yt-dlp se usa solo como extractor: resuelve la URL de YouTube y las
//! variantes H.264/AAC. La descarga, el muxing y el servidor son Rust.

use std::process::Stdio;
use std::time::Duration;

pub fn python() -> String {
    std::env::var("YTDLP_PYTHON").unwrap_or_else(|_| "python".to_string())
}

pub fn module() -> String {
    std::env::var("YTDLP_MODULE").unwrap_or_else(|_| "yt_dlp".to_string())
}

/// Ejecuta `python -m yt_dlp --no-warnings <args>` y devuelve stdout.
///
/// `kill_on_drop` + timeout: si yt-dlp se cuelga, el proceso hijo se mata al
/// descartarse el future, sin dejar procesos huérfanos.
pub async fn run(args: &[&str], timeout_secs: u64) -> Result<String, String> {
    let mut command = tokio::process::Command::new(python());
    command
        .arg("-m")
        .arg(module())
        .arg("--no-warnings")
        .args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let child = command
        .spawn()
        .map_err(|e| format!("No se pudo ejecutar yt-dlp: {e}"))?;

    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output())
        .await
        .map_err(|_| "yt-dlp tardó demasiado en responder".to_string())?
        .map_err(|e| format!("yt-dlp terminó con error: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let detail = lines
            .iter()
            .rev()
            .take(3)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        return Err(if detail.is_empty() {
            format!("yt-dlp falló ({})", output.status)
        } else {
            detail
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
