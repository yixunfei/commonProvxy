mod api;
mod core;

use std::io;
use tauri::Manager;

use api::commands::{
    config_export, config_get, config_import, config_update, events_clear, events_list, init_state,
    nodes_change_ip, nodes_list, nodes_lock, nodes_ping, nodes_ping_batch, nodes_switch,
    nodes_test_auth, nodes_update_credential, rules_list, rules_reorder, rules_save, rules_test,
    runtime_start, runtime_status, runtime_stop, sources_add, sources_connect, sources_delete,
    sources_discover, sources_list, sources_refresh, sources_update,
};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let base_dir = app
                .path()
                .app_data_dir()
                .unwrap_or(
                    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                )
                .join("commonproxy");
            let state = init_state(base_dir).map_err(|e| {
                Box::new(io::Error::new(io::ErrorKind::Other, e.to_string()))
                    as Box<dyn std::error::Error>
            })?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            runtime_start,
            runtime_stop,
            runtime_status,
            nodes_list,
            nodes_switch,
            nodes_change_ip,
            nodes_lock,
            nodes_ping,
            nodes_ping_batch,
            sources_list,
            sources_discover,
            sources_refresh,
            sources_add,
            sources_update,
            sources_delete,
            sources_connect,
            nodes_update_credential,
            nodes_test_auth,
            rules_list,
            rules_save,
            rules_reorder,
            rules_test,
            events_list,
            events_clear,
            config_get,
            config_update,
            config_export,
            config_import
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
