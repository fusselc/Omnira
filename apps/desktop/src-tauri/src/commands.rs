//! Typed Tauri IPC command surface. This is the ONLY functionality the
//! webview can reach (security layer 1, docs/local-security-boundary.md).
//! The frontend mirror of this contract is src/lib/ipc.ts.

use std::sync::Arc;

use tauri::{Emitter, Manager, State};

use crate::chat_proxy::{ChatRequestMessage, ChatStreams};
use crate::config;
use crate::diagnostics;
use crate::errors::{AppError, ErrorCode};
use crate::gguf;
use crate::image_jobs::{
    production_runner, read_image_data_url, ImageJobManager, JobDeps, ProbeFn,
};
use crate::logging;
use crate::paths;
use crate::runtime::{self, RuntimeManager};
use crate::storage::Storage;
use crate::types::{
    ChatEndpoint, Conversation, DiagnosticsSnapshot, ImageEntry, ImageGenerateIpcRequest,
    ImageJobIpcEvent, ImageModelEntry, ImageRuntimeStatus, Message, MessageRole, MessageStatus,
    ModelEntry, RuntimeState, RuntimeStatus, Settings,
};

pub struct AppState {
    pub storage: Arc<Storage>,
    pub runtime: RuntimeManager,
    pub chat_streams: ChatStreams,
    pub image_jobs: ImageJobManager,
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_settings() -> Settings {
    config::load()
}

#[tauri::command]
pub fn save_settings(settings: Settings) -> Result<(), AppError> {
    config::save(&settings)
}

/// Records the thread to reopen on next launch. Writing only this field avoids
/// overwriting settings the user changed elsewhere in the same session.
#[tauri::command]
pub fn set_last_conversation(id: Option<String>) -> Result<(), AppError> {
    let mut settings = config::load();
    if settings.last_conversation_id == id {
        return Ok(());
    }
    settings.last_conversation_id = id;
    config::save(&settings)
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn list_models(state: State<AppState>) -> Result<Vec<ModelEntry>, AppError> {
    state.storage.list_models()
}

/// Register a GGUF file in place. Sanity-checks the header (Decision 11)
/// before creating the registry entry.
#[tauri::command]
pub fn add_model(state: State<AppState>, path: String) -> Result<ModelEntry, AppError> {
    let file_path = std::path::PathBuf::from(&path);
    let info = gguf::inspect(&file_path)?;
    let size = std::fs::metadata(&file_path)?.len();
    let name = info.model_name.clone().unwrap_or_else(|| {
        file_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Model".to_string())
    });
    logging::info(
        "model.add",
        &format!(
            "gguf v{} ctx={:?}",
            info.version, info.trained_context_length
        ),
    );
    state
        .storage
        .add_model(&name, &path, size, info.trained_context_length)
}

/// Removes only the registry entry; never deletes the model file. If that
/// model is the one currently loaded, the engine is unloaded first so a
/// conversation can never keep generating against a model the user removed.
#[tauri::command]
pub async fn remove_model(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    if state.runtime.status().model_id.as_deref() == Some(id.as_str()) {
        logging::info("model.remove", "unloading the running engine first");
        if let Some(rt) = state.runtime.take_runtime() {
            runtime::stop(rt).await;
        }
    }
    logging::info("model.remove", "registry entry only");
    state.storage.remove_model(&id)
}

/// Renames the registry display name only; never renames the file on disk.
#[tauri::command]
pub fn rename_model(state: State<AppState>, id: String, name: String) -> Result<(), AppError> {
    logging::info("model.rename", "display name only");
    state.storage.rename_model(&id, &name)
}

// ---------------------------------------------------------------------------
// Conversations and messages
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn list_conversations(state: State<AppState>) -> Result<Vec<Conversation>, AppError> {
    state.storage.list_conversations()
}

#[tauri::command]
pub fn create_conversation(
    state: State<AppState>,
    title: String,
    model_id: Option<String>,
) -> Result<Conversation, AppError> {
    state
        .storage
        .create_conversation(&title, model_id.as_deref())
}

#[tauri::command]
pub fn rename_conversation(
    state: State<AppState>,
    id: String,
    title: String,
) -> Result<(), AppError> {
    state.storage.rename_conversation(&id, &title)
}

#[tauri::command]
pub fn set_conversation_model(
    state: State<AppState>,
    id: String,
    model_id: String,
) -> Result<(), AppError> {
    state.storage.set_conversation_model(&id, &model_id)
}

#[tauri::command]
pub fn delete_conversation(state: State<AppState>, id: String) -> Result<(), AppError> {
    state.storage.delete_conversation(&id)?;
    forget_last_conversation_if(|last| last == id);
    Ok(())
}

#[tauri::command]
pub fn clear_conversations(state: State<AppState>) -> Result<(), AppError> {
    logging::info("data.clear_conversations", "");
    state.storage.clear_conversations()?;
    forget_last_conversation_if(|_| true);
    Ok(())
}

/// Drops the remembered thread when its conversation no longer exists. A failed
/// settings write is not worth failing the deletion the user asked for.
fn forget_last_conversation_if(matches: impl Fn(&str) -> bool) {
    let mut settings = config::load();
    let should_clear = settings
        .last_conversation_id
        .as_deref()
        .is_some_and(matches);
    if should_clear {
        settings.last_conversation_id = None;
        let _ = config::save(&settings);
    }
}

#[tauri::command]
pub fn list_messages(
    state: State<AppState>,
    conversation_id: String,
) -> Result<Vec<Message>, AppError> {
    state.storage.list_messages(&conversation_id)
}

/// Persist a message (stream-boundary contract: user messages BEFORE
/// streaming; assistant messages on completion or interruption).
#[tauri::command]
pub fn add_message(
    state: State<AppState>,
    conversation_id: String,
    role: MessageRole,
    content: String,
    status: MessageStatus,
) -> Result<Message, AppError> {
    state
        .storage
        .add_message(&conversation_id, role, &content, status)
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn runtime_status(state: State<AppState>) -> RuntimeStatus {
    state.runtime.status()
}

/// Connection info for the direct chat path (host, port, session api-key,
/// context character budget).
#[tauri::command]
pub fn chat_endpoint(state: State<AppState>) -> Result<ChatEndpoint, AppError> {
    state.runtime.endpoint()
}

/// Start (or switch) the managed llama-server for a registered model.
/// One loaded model at a time: a running runtime is stopped first, except
/// when this model is already ready (or its start is already in flight).
#[tauri::command]
pub async fn start_runtime(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<RuntimeStatus, AppError> {
    let model = state.storage.get_model(&model_id)?.ok_or_else(|| {
        AppError::new(ErrorCode::ModelFileMissing, Some("unknown model id".into()))
    })?;

    // Re-verify the file at start time (it may have moved since registration).
    let model_path = std::path::PathBuf::from(&model.path);
    let info = gguf::inspect(&model_path)?;

    let settings = config::load();
    let resource_dir = app.path().resource_dir().ok();
    let override_path = settings.runtime_path_override.clone();
    let preferred = settings.preferred_runtime_variant;
    let path = model.path.clone();
    let started_id = model_id.clone();
    let trained = info.trained_context_length;

    let status = state
        .runtime
        .start_serialized(&model_id, move |token| async move {
            runtime::start_cancellable(
                resource_dir,
                override_path,
                preferred,
                path,
                started_id,
                trained,
                &token,
            )
            .await
        })
        .await?;

    if status.state == RuntimeState::Ready {
        if let Some(variant) = status.variant {
            let mut settings = config::load();
            if settings.preferred_runtime_variant != Some(variant) {
                settings.preferred_runtime_variant = Some(variant);
                let _ = config::save(&settings);
            }
        }
        let _ = state.storage.touch_model(&model_id);
    }
    Ok(status)
}

/// Unload the engine: aborts a load that is still in progress and kills a
/// running llama-server. Always leaves the runtime in `stopped`.
#[tauri::command]
pub async fn stop_runtime(state: State<'_, AppState>) -> Result<RuntimeStatus, AppError> {
    if let Some(rt) = state.runtime.take_runtime() {
        runtime::stop(rt).await;
    }
    Ok(state.runtime.status())
}

// ---------------------------------------------------------------------------
// Chat proxy path (architecture-level CORS fallback, design addendum 1)
// ---------------------------------------------------------------------------

/// Start a proxied chat stream. Chunks and the terminal status arrive as
/// Tauri events named `chat-stream:{stream_id}`.
#[tauri::command]
pub async fn chat_stream(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    stream_id: String,
    messages: Vec<ChatRequestMessage>,
) -> Result<(), AppError> {
    // No endpoint means `run_stream` never registers this id, so a Stop that
    // already arrived would strand its tombstone. Abandon it on the way out.
    let endpoint = match state.runtime.endpoint() {
        Ok(endpoint) => endpoint,
        Err(err) => {
            state.chat_streams.abandon(&stream_id);
            return Err(err);
        }
    };
    crate::chat_proxy::run_stream(
        app.clone(),
        &state.chat_streams,
        stream_id,
        endpoint.base_url,
        endpoint.api_key,
        messages,
    )
    .await;
    Ok(())
}

#[tauri::command]
pub fn chat_cancel(state: State<AppState>, stream_id: String) {
    state.chat_streams.cancel(&stream_id);
}

/// The frontend stopped this stream before `chat_stream` was ever invoked, so
/// no registration will consume its cancel tombstone. Drop it.
#[tauri::command]
pub fn chat_abandon_stream(state: State<AppState>, stream_id: String) {
    state.chat_streams.abandon(&stream_id);
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn diagnostics_snapshot(state: State<AppState>) -> DiagnosticsSnapshot {
    diagnostics::snapshot(&state.runtime, state.image_jobs.cached_status())
}

/// Redacted by default; `include_paths = true` is the explicit opt-in.
#[tauri::command]
pub fn diagnostics_export(state: State<AppState>, include_paths: bool) -> Result<String, AppError> {
    diagnostics::export(
        &state.runtime,
        state.image_jobs.cached_status(),
        include_paths,
        None,
    )
}

// ---------------------------------------------------------------------------
// Images (Create; Advanced Diagnostics reads only `image_runtime_status`)
// ---------------------------------------------------------------------------
//
// Thin wrappers over `ImageJobManager` + the Step 4 storage functions. The
// webview reaches the image subsystem only here; the `sd-cli` worker has
// no socket and is never contacted directly (ADR 0002 D3/D4). Job events
// are emitted as `image-job:{job_id}`, mirroring `chat-stream:{stream_id}`.

fn image_probe(app: &tauri::AppHandle) -> ProbeFn {
    let resource_dir = app.path().resource_dir().ok();
    Arc::new(move || {
        let resource_dir = resource_dir.clone();
        let preferred = config::load().preferred_image_runtime_variant;
        Box::pin(async move {
            crate::image_runtime::probe_variant(
                resource_dir,
                preferred,
                &crate::image_runtime::ImageJobCancel::default(),
            )
            .await
        })
    })
}

fn image_deps(app: &tauri::AppHandle, state: &State<'_, AppState>) -> JobDeps {
    JobDeps {
        storage: state.storage.clone(),
        images_dir: paths::images_dir(),
        staging_root: paths::image_staging_dir(),
        probe: image_probe(app),
        runner: production_runner(app.path().resource_dir().ok()),
    }
}

#[tauri::command]
pub async fn image_runtime_status(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<ImageRuntimeStatus, AppError> {
    state.image_jobs.status(&image_probe(&app)).await
}

#[tauri::command]
pub fn list_image_models(state: State<'_, AppState>) -> Result<Vec<ImageModelEntry>, AppError> {
    state.image_jobs.ensure_reconciled()?;
    state.storage.list_image_models()
}

#[tauri::command]
pub fn add_image_model(
    state: State<'_, AppState>,
    path: String,
) -> Result<ImageModelEntry, AppError> {
    state.image_jobs.ensure_reconciled()?;
    let entry = state.storage.add_image_model(&path)?;
    logging::info("image.model.add", "registered");
    Ok(entry)
}

/// Cancels an active job using this model first, then removes only the
/// registry row. Images generated with it and the model file are kept.
#[tauri::command]
pub fn remove_image_model(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.image_jobs.ensure_reconciled()?;
    if state.image_jobs.cancel_active_for_model(&id) {
        logging::info("image.model.remove", "cancelling active job using model");
    }
    state.storage.remove_image_model(&id)
}

#[tauri::command]
pub fn rename_image_model(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<(), AppError> {
    state.image_jobs.ensure_reconciled()?;
    state.storage.rename_image_model(&id, &name)
}

/// Starts a generation job in the background and returns its job id
/// immediately. Rejections are typed command errors; the job's outcome
/// arrives as `image-job:{job_id}` events ending in exactly one terminal.
#[tauri::command]
pub async fn image_generate(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    request: ImageGenerateIpcRequest,
) -> Result<String, AppError> {
    let sink_factory = {
        let app = app.clone();
        Arc::new(move |job_id: String| {
            let app = app.clone();
            let event_name = format!("image-job:{job_id}");
            Arc::new(move |event: ImageJobIpcEvent| {
                let _ = app.emit(&event_name, event);
            }) as crate::image_jobs::ImageEventSink
        }) as crate::image_jobs::ImageSinkFactory
    };
    let deps = image_deps(&app, &state);
    state.image_jobs.start(deps, request, sink_factory).await
}

/// Idempotent: unknown or already-finished job ids are a no-op success.
#[tauri::command]
pub fn image_cancel(state: State<'_, AppState>, job_id: String) -> Result<(), AppError> {
    state.image_jobs.ensure_reconciled()?;
    state.image_jobs.cancel(&job_id);
    Ok(())
}

#[tauri::command]
pub fn list_images(state: State<'_, AppState>) -> Result<Vec<ImageEntry>, AppError> {
    state.image_jobs.ensure_reconciled()?;
    state.storage.list_images(&paths::images_dir())
}

/// The only pixel path to the webview: a `data:image/png;base64,...` URL.
#[tauri::command]
pub fn image_read(state: State<'_, AppState>, id: String) -> Result<String, AppError> {
    state.image_jobs.ensure_reconciled()?;
    read_image_data_url(&state.storage, &paths::images_dir(), &id)
}

#[tauri::command]
pub fn delete_image(state: State<'_, AppState>, id: String) -> Result<(), AppError> {
    state.image_jobs.ensure_reconciled()?;
    state.storage.delete_image(&id, &paths::images_dir())
}

#[tauri::command]
pub fn clear_images(state: State<'_, AppState>) -> Result<(), AppError> {
    state.image_jobs.ensure_reconciled()?;
    // The real active flag: storage refuses while a job is running.
    state
        .storage
        .clear_images(&paths::images_dir(), state.image_jobs.is_active())
}
