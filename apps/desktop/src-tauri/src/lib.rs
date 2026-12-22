mod chat_proxy;
mod commands;
mod config;
mod diagnostics;
pub mod errors;
pub mod gguf;
pub mod image_jobs;
pub mod image_runtime;
pub mod image_storage;
mod logging;
mod paths;
mod process;
pub mod runtime;
pub mod storage;
pub mod types;

use commands::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let process_started_at = std::time::SystemTime::now();
    paths::ensure_dirs().expect("failed to create Omnira data directories");
    logging::info("app.start", env!("CARGO_PKG_VERSION"));

    let storage = storage::Storage::open().expect("failed to open local database");

    // Image storage reconciliation runs synchronously here, before the
    // Tauri builder (and therefore any image command) exists, so image IPC
    // is never served against unreconciled state (image-provider.md
    // section 6). The age gate for the prompt-temp-dir sweep is the real
    // process start captured above. Only counts are logged (inside the
    // reconcile fn); a failure leaves the manager unreconciled so image
    // commands reject with a typed BackendUnavailable instead of serving.
    let image_reconciled = match storage.reconcile_image_storage(
        &paths::images_dir(),
        &paths::image_staging_dir(),
        &std::env::temp_dir(),
        process_started_at,
    ) {
        Ok(_) => true,
        Err(e) => {
            logging::error(
                "image.storage.reconcile_failed",
                &format!("code={:?}", e.code),
            );
            false
        }
    };
    let image_jobs = image_jobs::ImageJobManager::new(image_reconciled);
    let storage = std::sync::Arc::new(storage);
    match storage.rebind_orphaned_conversations_if_single_model() {
        Ok(Some(outcome)) if outcome.updated > 0 => {
            logging::info(
                "conversation.rebind",
                &format!(
                    "orphaned_count={} target_model_id={}",
                    outcome.updated, outcome.target_model_id
                ),
            );
        }
        Ok(_) => {}
        Err(e) => {
            logging::error(
                "conversation.rebind",
                &format!(
                    "code={:?} detail={}",
                    e.code,
                    e.detail.as_deref().unwrap_or("")
                ),
            );
        }
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            storage,
            runtime: runtime::RuntimeManager::default(),
            chat_streams: chat_proxy::ChatStreams::default(),
            image_jobs,
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::save_settings,
            commands::set_last_conversation,
            commands::list_models,
            commands::add_model,
            commands::remove_model,
            commands::rename_model,
            commands::list_conversations,
            commands::create_conversation,
            commands::rename_conversation,
            commands::set_conversation_model,
            commands::delete_conversation,
            commands::clear_conversations,
            commands::list_messages,
            commands::add_message,
            commands::runtime_status,
            commands::chat_endpoint,
            commands::start_runtime,
            commands::stop_runtime,
            commands::chat_stream,
            commands::chat_cancel,
            commands::chat_abandon_stream,
            commands::diagnostics_snapshot,
            commands::diagnostics_export,
            commands::image_runtime_status,
            commands::list_image_models,
            commands::add_image_model,
            commands::remove_image_model,
            commands::rename_image_model,
            commands::image_generate,
            commands::image_cancel,
            commands::list_images,
            commands::image_read,
            commands::delete_image,
            commands::clear_images,
        ])
        .on_window_event(|window, event| {
            // Shut down the managed runtime on app exit (normal path; the Job
            // Object covers crash/force-kill).
            if let tauri::WindowEvent::Destroyed = event {
                use tauri::Manager;
                let state: tauri::State<AppState> = window.state();
                // Cancel any active image job and confirm its task (and
                // thus the supervised worker) is gone; the Job Object is
                // the backstop on crash/force-kill. Chat is untouched.
                let image_jobs = state.image_jobs.clone();
                tauri::async_runtime::block_on(image_jobs.shutdown());
                if let Some(rt) = state.runtime.take_runtime() {
                    tauri::async_runtime::block_on(runtime::stop(rt));
                }
                logging::info("app.exit", "");
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
