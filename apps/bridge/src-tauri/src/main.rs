//! Calotype desktop app: starts the Bridge core and opens the window (ADR 011).
//!
//! The window is a client of the Bridge's local API like the Lightroom plugin; the only thing
//! it asks the shell for is where that API is and its token.

// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use calotype_bridge_core::Bridge;
use serde::Serialize;
use tauri::{Manager, State};

struct BridgeHandle(Bridge);

#[derive(Serialize)]
struct Endpoint {
    url: String,
    token: String,
}

#[tauri::command]
fn bridge_endpoint(bridge: State<'_, BridgeHandle>) -> Endpoint {
    Endpoint {
        url: format!("http://127.0.0.1:{}", bridge.0.addr.port()),
        token: bridge.0.state.config().token,
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    tauri::Builder::default()
        .setup(|app| {
            let data_dir = calotype_bridge_core::config::default_data_dir()?;
            let bridge = tauri::async_runtime::block_on(calotype_bridge_core::start(data_dir))?;
            app.manage(BridgeHandle(bridge));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![bridge_endpoint])
        .run(tauri::generate_context!())
        .expect("error while running Calotype");
}
