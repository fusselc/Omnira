//! Shared IPC types. These structs define the typed command/event contract
//! with the frontend; src/lib/ipc.ts mirrors them one-to-one.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    Ok,
    Missing,
    Invalid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub file_size_bytes: u64,
    /// Trained context length from GGUF metadata, if known.
    pub trained_context_length: Option<u64>,
    pub last_used_at: Option<String>,
    pub added_at: String,
    pub status: ModelStatus,
}

// ---------------------------------------------------------------------------
// Image models and images (Phase 7 Step 4 storage layer; no IPC yet)
// ---------------------------------------------------------------------------

/// On-disk format of a registered image model (image-provider.md section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageModelFormat {
    Safetensors,
    Gguf,
}

impl ImageModelFormat {
    pub fn as_db_str(self) -> &'static str {
        match self {
            ImageModelFormat::Safetensors => "safetensors",
            ImageModelFormat::Gguf => "gguf",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "safetensors" => Some(ImageModelFormat::Safetensors),
            "gguf" => Some(ImageModelFormat::Gguf),
            _ => None,
        }
    }
}

/// Architecture of a single-file v1 image model (ADR 0002 D5). Turbo
/// variants map to their base architecture here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageArchitecture {
    #[serde(rename = "sd1")]
    Sd1,
    #[serde(rename = "sd2")]
    Sd2,
    #[serde(rename = "sdxl")]
    Sdxl,
}

impl ImageArchitecture {
    pub fn as_db_str(self) -> &'static str {
        match self {
            ImageArchitecture::Sd1 => "sd1",
            ImageArchitecture::Sd2 => "sd2",
            ImageArchitecture::Sdxl => "sdxl",
        }
    }

    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "sd1" => Some(ImageArchitecture::Sd1),
            "sd2" => Some(ImageArchitecture::Sd2),
            "sdxl" => Some(ImageArchitecture::Sdxl),
            _ => None,
        }
    }
}

/// Registry status computed at read time, mirroring `ModelStatus` for chat
/// plus `Unsupported` for a present file whose sniffed architecture is
/// outside v1 scope (image-provider.md section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageModelStatus {
    Ok,
    Missing,
    Invalid,
    Unsupported,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageModelEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub file_size_bytes: u64,
    pub format: ImageModelFormat,
    pub architecture: ImageArchitecture,
    pub last_used_at: Option<String>,
    pub added_at: String,
    pub status: ImageModelStatus,
}

/// Whether a stored image row's PNG file is present on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageStatus {
    Ok,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageEntry {
    pub id: String,
    pub model_id: Option<String>,
    pub prompt: String,
    pub negative_prompt: Option<String>,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg_scale: f64,
    pub seed: i64,
    pub sampler: String,
    pub runtime_variant: String,
    /// Relative to the images directory only; never an absolute path.
    pub file_name: String,
    pub file_size_bytes: u64,
    pub duration_ms: u64,
    pub created_at: String,
    pub status: ImageStatus,
}

// ---------------------------------------------------------------------------
// Conversations and messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub model_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    Complete,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub role: MessageRole,
    pub content: String,
    pub status: MessageStatus,
    pub created_at: String,
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeVariant {
    Cuda,
    Vulkan,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeState {
    Stopped,
    Starting,
    Ready,
    Error,
}

/// Snapshot of the managed runtime, for the status bar and Diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub state: RuntimeState,
    /// Name of the engine behind the runtime ("llama.cpp") while one is
    /// starting or running; `None` when nothing is loaded.
    pub engine_label: Option<String>,
    pub variant: Option<RuntimeVariant>,
    /// Whether CUDA was a candidate for the loaded runtime (binary present
    /// and NVIDIA GPU detected). Diagnostics only: lets the UI offer a
    /// "Try CUDA again" reset when Vulkan was recorded after a CUDA failure.
    pub cuda_available: bool,
    /// Runtime variant label for Diagnostics only, not measured GPU utilization.
    pub accelerator_label: Option<String>,
    /// Why the CPU fallback engaged, if it did. Diagnostics only.
    pub fallback_reason: Option<String>,
    /// Registry id of the loaded model when `ready`, or of the model being
    /// started when `starting`. `None` when stopped / error with nothing pending.
    pub model_id: Option<String>,
    pub port: Option<u16>,
    pub context_size: Option<u64>,
    pub last_error: Option<crate::errors::AppError>,
}

/// Working image-runtime variant recorded in config. Phase 7 ships only
/// Vulkan and CPU `sd-cli` variants (ADR 0002 D6); CUDA is deliberately not
/// a member so a hand-edited `"cuda"` value cannot deserialize into the
/// image preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageRuntimeVariant {
    Vulkan,
    Cpu,
}

/// Snapshot of the image runtime (`image-provider.md` section 9). This is
/// the only image IPC surface that names a variant (Advanced Diagnostics
/// only); job events and image entries never carry process detail.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageRuntimeStatus {
    /// Startup image-storage reconciliation completed this session.
    /// `false` only when `reconcile_image_storage` failed at startup:
    /// image commands then reject with `BackendUnavailable`, but this
    /// status still answers so Diagnostics can show that distinct
    /// reason instead of a thrown command error. Prompt-free.
    pub storage_reconciled: bool,
    /// A variant probed successfully in this app session.
    pub available: bool,
    /// The working variant recorded for this session, if any.
    pub variant: Option<ImageRuntimeVariant>,
    /// Why the fallback engaged on the last probe failure, if known.
    pub fallback_reason: Option<String>,
    /// Last probe failure, normalized; `None` after a successful probe.
    pub last_error: Option<crate::errors::AppError>,
}

/// One `image_generate` request as sent by the webview (section 4/9). The
/// registry `model_id` is resolved to a file path in the Rust core; the
/// prompt travels only to the worker's private prompt files, never to argv,
/// logs, or errors. `job_id` is optional: when the client supplies a
/// canonical UUID it is used as-is (mirroring the client-generated
/// `chat-stream:{stream_id}` pattern, so the webview can subscribe to
/// `image-job:{job_id}` before invoking); otherwise the core generates one.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerateIpcRequest {
    #[serde(default)]
    pub job_id: Option<String>,
    pub model_id: String,
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: Option<String>,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg_scale: f64,
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default)]
    pub sampler: Option<String>,
}

impl std::fmt::Debug for ImageGenerateIpcRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageGenerateIpcRequest")
            .field("job_id", &self.job_id)
            .field("model_id", &self.model_id)
            .field("prompt", &"<redacted>")
            .field(
                "negative_prompt",
                &self.negative_prompt.as_ref().map(|_| "<redacted>"),
            )
            .field("width", &self.width)
            .field("height", &self.height)
            .field("steps", &self.steps)
            .field("cfg_scale", &self.cfg_scale)
            .field("seed", &self.seed)
            .field("sampler", &self.sampler)
            .finish()
    }
}

/// Job events on `image-job:{job_id}` (section 9). The supervisor's
/// `Decoding`/`Saved`/`Complete` events have no contract kind: they are
/// dropped by the IPC layer, and `completed` is emitted only after the
/// staged PNG has been finalized into `images\`. Carries no prompt text,
/// paths, ports, or process detail.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageJobIpcEvent {
    Queued,
    Loading,
    Progress { step: u32, total: u32 },
    Completed { image_id: String },
    Cancelled,
    Failed { error: crate::errors::AppError },
}

/// Connection info the frontend needs for the direct chat path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatEndpoint {
    pub base_url: String,
    pub api_key: String,
    /// Conservative character budget for conversation history
    /// (docs/chat-provider.md section 5).
    pub context_chars_budget: u64,
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Numeric preference at the settings boundary. Invalid edits should not
/// discard the rest of a user's settings or reach the engine as raw flags.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "serde_json::Value")]
pub struct ChatContext(u64);

impl Default for ChatContext {
    fn default() -> Self {
        Self(8192)
    }
}

impl From<serde_json::Value> for ChatContext {
    fn from(value: serde_json::Value) -> Self {
        match value.as_u64() {
            Some(n @ 2048..=131072) if n.is_power_of_two() => Self(n),
            _ => Self::default(),
        }
    }
}

impl ChatContext {
    pub(crate) fn for_model(self, trained: Option<u64>) -> u64 {
        let ceiling = trained.filter(|n| *n > 0).unwrap_or(Self::default().0);
        self.0.min(ceiling)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub chat_context_tokens: ChatContext,
    /// Optional custom runtime path override (Settings screen).
    pub runtime_path_override: Option<String>,
    /// Recorded working runtime variant from a previous run.
    pub preferred_runtime_variant: Option<RuntimeVariant>,
    /// Recorded working image runtime variant from a previous run.
    /// Defaulted so settings files written by earlier builds still
    /// deserialize (the container-level `#[serde(default)]` applies).
    pub preferred_image_runtime_variant: Option<ImageRuntimeVariant>,
    /// Whether the first-run flow has completed.
    pub onboarding_complete: bool,
    /// Conversation reopened on the next launch. Defaulted so settings files
    /// written by earlier builds still deserialize.
    #[serde(default)]
    pub last_conversation_id: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
            chat_context_tokens: ChatContext::default(),
            runtime_path_override: None,
            preferred_runtime_variant: None,
            preferred_image_runtime_variant: None,
            onboarding_complete: false,
            last_conversation_id: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsSnapshot {
    pub app_version: String,
    pub runtime: RuntimeStatus,
    pub data_dir: String,
    pub config_path: String,
    pub db_path: String,
    pub log_dir: String,
    pub recent_log_lines: Vec<String>,
    pub recent_errors: Vec<crate::errors::AppError>,
}
