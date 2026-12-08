#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod auth;
mod desktop;
mod dpapi;
mod download;
mod media;
mod piped;
mod state;
mod ytdlp;
mod youtube;

use std::net::TcpListener;
use std::sync::Arc;

/// Puerto fijo habitual. El origen (esquema + host + puerto) determina el
/// almacenamiento local del WebView, así que debe ser estable entre arranques:
/// si no, se perderían ajustes, guardados e historial en cada inicio.
const PORT: u16 = 47821;

fn main() {
    // El puerto se reserva antes de crear la ventana para que WebView2 cargue
    // directamente http://127.0.0.1:<puerto>/ sin carrera de arranque.
    // Si el puerto fijo está ocupado (otra instancia), se usa uno efímero.
    let listener = TcpListener::bind(("127.0.0.1", PORT))
        .or_else(|_| TcpListener::bind("127.0.0.1:0"))
        .expect("no se pudo reservar el puerto local");
    listener
        .set_nonblocking(true)
        .expect("no se pudo configurar el puerto local");
    let port = listener
        .local_addr()
        .expect("no se pudo leer el puerto local")
        .port();
    let state = Arc::new(state::AppState::new());

    tauri::Builder::default()
        .setup(move |app| {
            let router = api::router(state);
            tauri::async_runtime::spawn(async move {
                match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => {
                        if let Err(error) = axum::serve(listener, router).await {
                            eprintln!("servidor local: {error}");
                        }
                    }
                    Err(error) => eprintln!("servidor local: {error}"),
                }
            });

            let url = format!("http://127.0.0.1:{port}/");
            tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::External(url.parse()?),
            )
            .title("LiteTube")
            .inner_size(1280.0, 820.0)
            .min_inner_size(900.0, 600.0)
            .on_navigation(|target| {
                if target.scheme() == "http" || target.scheme() == "https" {
                    let local = matches!(
                        target.host_str(),
                        Some("127.0.0.1") | Some("localhost")
                    );
                    if !local {
                        let _ = open::that(target.as_str());
                    }
                    local
                } else {
                    true
                }
            })
            .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar LiteTube");
}
