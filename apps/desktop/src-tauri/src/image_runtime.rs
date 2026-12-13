//! Phase 7 Step 3: managed `sd-cli` supervisor (ADR 0002 D3/D5/D8).
//!
//! One short-lived `sd-cli` process per job, spawned as a direct child into
//! the existing kill-on-close Job Object with `CREATE_NO_WINDOW`, Vulkan
//! layer isolation, and a discrete argument vector (never a shell). Prompts
//! travel via private `--prompt-file` files that are deleted on every exit
//! path, and `--disable-image-metadata` keeps prompts out of saved PNGs.
//!
//! This module is Rust-core backend work only: it registers no IPC command
//! and touches no UI or storage (Steps 4-6 own those). Logs and errors are
//! prompt-free by construction — the request's `Debug` output redacts the
//! prompt fields and stderr is only ever used for bounded classification.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use crate::config;
use crate::errors::{AppError, ErrorCode};
use crate::logging;
use crate::process;
use crate::runtime;
use crate::types::ImageRuntimeVariant;

// ---------------------------------------------------------------------------
// Validation limits (Step 3 supervisor layer)
// ---------------------------------------------------------------------------

/// Smallest accepted width/height. Below the size any v1 architecture
/// (SD 1.x/2.x at 512, SDXL at 1024) can meaningfully sample.
pub const MIN_DIMENSION: u32 = 64;
/// Largest accepted width/height at the supervisor layer. Per-architecture
/// bounds (multiples of 64 and defaults) are applied by the registry/UI in
/// later steps; the supervisor only guarantees the pinned CLI can run.
pub const MAX_DIMENSION: u32 = 2048;
/// Dimensions must be multiples of 8 (the VAE latent factor of every v1
/// architecture; the spike's 512/1024 sizes satisfy this). The contract's
/// multiples-of-64 UI rule is stricter and lands with Steps 4/6.
pub const DIMENSION_MULTIPLE: u32 = 8;
/// Sample-step bounds accepted before spawn.
pub const MIN_STEPS: u32 = 1;
pub const MAX_STEPS: u32 = 100;
/// CFG scale bounds accepted before spawn (Turbo models use ~1, SD ~7).
pub const MIN_CFG_SCALE: f64 = 0.0;
pub const MAX_CFG_SCALE: f64 = 30.0;
/// Largest seed passed to `sd-cli` (`-s/--seed`, a C `int` in the pinned
/// build). Absent seeds are generated inside this range by the supervisor
/// so the seed actually used is known to the caller.
pub const MAX_SEED: i64 = i32::MAX as i64;
/// Sampling methods accepted by the pinned `sd-cli` build, taken verbatim
/// from its `--help` output for the pinned release. Anything else is
/// rejected before spawn instead of failing inside the worker.
pub const SAMPLER_ALLOWLIST: &[&str] = &[
    "euler",
    "euler_a",
    "heun",
    "dpm2",
    "dpm++2s_a",
    "dpm++2m",
    "dpm++2mv2",
    "ipndm",
    "ipndm_v",
    "lcm",
    "ddim_trailing",
    "tcd",
    "res_multistep",
    "res_2s",
    "er_sde",
    "euler_cfg_pp",
    "euler_a_cfg_pp",
    "euler_ge",
    "dpm++2m_sde",
    "dpm++2m_sde_bt",
    "lms",
];
/// Bounded stderr tail kept for failure classification (mirrors the chat
/// runtime's 4 KiB cap). Raw stderr is never logged or surfaced.
const STDERR_TAIL_BYTES: usize = 4096;
/// Sampling events are forwarded at most about 10 per second (contract
/// section 3); the final step always gets through.
const SAMPLING_EMIT_INTERVAL: Duration = Duration::from_millis(100);
/// Cancel target: the process is terminated and confirmed gone well inside
/// this bound (spike measured 284-660 ms).
const CANCEL_CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Request / outcome / events
// ---------------------------------------------------------------------------

/// One image generation request. The prompt fields never reach argv, logs,
/// errors, or `Debug` output (redacted below).
pub struct ImageGenerateRequest {
    /// Image model file, referenced in place. Existence is checked before
    /// spawn; header sniffing is Step 4 and deliberately not done here.
    pub model_path: PathBuf,
    pub prompt: String,
    pub negative_prompt: Option<String>,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg_scale: f64,
    /// `None` means the supervisor generates a random seed and reports the
    /// seed actually used in the outcome.
    pub seed: Option<i64>,
    /// `None` leaves `sd-cli`'s own default sampling method in place.
    pub sampler: Option<String>,
    /// Staging output path chosen by the core (Step 4 owns the layout).
    pub output_path: PathBuf,
}

impl std::fmt::Debug for ImageGenerateRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageGenerateRequest")
            .field("model_path", &self.model_path)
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
            .field("output_path", &self.output_path)
            .finish()
    }
}

/// Result of a completed job. Contains no prompt text.
#[derive(Debug, Clone)]
pub struct ImageJobOutcome {
    pub variant: ImageRuntimeVariant,
    /// The seed actually passed to `sd-cli` (generated when absent).
    pub seed: i64,
    pub output_path: PathBuf,
    pub duration: Duration,
}

/// Typed progress events emitted by the supervisor. Step 5 maps these onto
/// the `image-job:{job_id}` IPC event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageJobEvent {
    Loading,
    Sampling {
        step: u32,
        total: u32,
        /// ETA exactly as printed by `sd-cli` (`"mm:ss"`), when it printed one.
        eta: Option<String>,
    },
    Decoding,
    Saved,
    Complete,
}

/// Idempotent cancellation token for one job (mirrors `runtime::StartCancel`).
#[derive(Clone, Default)]
pub struct ImageJobCancel(Arc<AtomicBool>);

impl ImageJobCancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// Validation (before any spawn; error details never carry prompt text)
// ---------------------------------------------------------------------------

fn validation_error(detail: impl Into<String>) -> AppError {
    AppError::new_for_image(ErrorCode::GenerationFailed, Some(detail.into()))
}

fn validate_dimension(name: &str, value: u32) -> Result<(), AppError> {
    if value < MIN_DIMENSION || value > MAX_DIMENSION {
        return Err(validation_error(format!(
            "invalid generate request: {name}={value} outside {MIN_DIMENSION}..={MAX_DIMENSION}"
        )));
    }
    if value % DIMENSION_MULTIPLE != 0 {
        return Err(validation_error(format!(
            "invalid generate request: {name}={value} is not a multiple of {DIMENSION_MULTIPLE}"
        )));
    }
    Ok(())
}

/// Reject out-of-range requests before any file or process work. Pure
/// range/shape checks only — no model sniffing (Step 4) and no filesystem
/// access, so the rules are unit-testable without fixtures.
pub fn validate_request(request: &ImageGenerateRequest) -> Result<(), AppError> {
    if request.prompt.trim().is_empty() {
        return Err(validation_error(
            "invalid generate request: prompt is required",
        ));
    }
    validate_dimension("width", request.width)?;
    validate_dimension("height", request.height)?;
    if !(MIN_STEPS..=MAX_STEPS).contains(&request.steps) {
        return Err(validation_error(format!(
            "invalid generate request: steps={} outside {MIN_STEPS}..={MAX_STEPS}",
            request.steps
        )));
    }
    if !request.cfg_scale.is_finite()
        || !(MIN_CFG_SCALE..=MAX_CFG_SCALE).contains(&request.cfg_scale)
    {
        return Err(validation_error(format!(
            "invalid generate request: cfg_scale={} outside {MIN_CFG_SCALE}..={MAX_CFG_SCALE}",
            request.cfg_scale
        )));
    }
    if let Some(seed) = request.seed {
        if !(0..=MAX_SEED).contains(&seed) {
            return Err(validation_error(format!(
                "invalid generate request: seed={seed} outside 0..={MAX_SEED}"
            )));
        }
    }
    if let Some(sampler) = &request.sampler {
        if !SAMPLER_ALLOWLIST.contains(&sampler.as_str()) {
            return Err(validation_error(
                "invalid generate request: sampler is not supported by the pinned image runtime",
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Variant resolution
// ---------------------------------------------------------------------------

fn variant_dir_name(variant: ImageRuntimeVariant) -> &'static str {
    match variant {
        ImageRuntimeVariant::Vulkan => "sd-vulkan",
        ImageRuntimeVariant::Cpu => "sd-cpu",
    }
}

/// Candidate `sd-cli.exe` paths for a variant slot, in preference order:
/// bundled `runtimes/sd-<variant>/` resources first, then the dev
/// `binaries/sd-<variant>/` layout populated by the packaging fetch script.
/// Every candidate is the exe file itself — a slot holding only the tracked
/// `.gitkeep` placeholder never counts as installed (mirrors the chat
/// runtime's candidate extraction so tests stay deterministic on machines
/// with fetched binaries).
pub fn sd_binary_candidates(
    resource_dir: Option<&Path>,
    variant: ImageRuntimeVariant,
) -> Vec<PathBuf> {
    let dir_name = variant_dir_name(variant);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(res) = resource_dir {
        candidates.push(res.join("runtimes").join(dir_name).join("sd-cli.exe"));
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join(dir_name)
            .join("sd-cli.exe"),
    );
    candidates
}

fn resolve_sd_binary(
    resource_dir: Option<&Path>,
    variant: ImageRuntimeVariant,
) -> Result<PathBuf, AppError> {
    sd_binary_candidates(resource_dir, variant)
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| {
            AppError::new_for_image(
                ErrorCode::RuntimeMissing,
                Some(format!("no {} sd-cli.exe found", variant_dir_name(variant))),
            )
        })
}

/// Probe order: the recorded working variant first (mirroring the chat
/// runtime's recorded-preference rule), otherwise Vulkan then CPU.
pub fn image_variant_selection_order(
    preferred: Option<ImageRuntimeVariant>,
) -> Vec<ImageRuntimeVariant> {
    match preferred {
        Some(ImageRuntimeVariant::Cpu) => {
            vec![ImageRuntimeVariant::Cpu, ImageRuntimeVariant::Vulkan]
        }
        Some(ImageRuntimeVariant::Vulkan) | None => {
            vec![ImageRuntimeVariant::Vulkan, ImageRuntimeVariant::Cpu]
        }
    }
}

/// Record the working variant in config settings, mirroring how the chat
/// runtime persists `preferred_runtime_variant` after a successful start.
/// Best-effort: a failed write is logged (code only) and never fails a job
/// that already succeeded.
pub fn record_working_variant(variant: ImageRuntimeVariant) {
    let mut settings = config::load();
    if settings.preferred_image_runtime_variant == Some(variant) {
        return;
    }
    settings.preferred_image_runtime_variant = Some(variant);
    if let Err(e) = config::save(&settings) {
        logging::error(
            "image.config_record_failed",
            &format!("variant={variant:?} code={:?}", e.code),
        );
    }
}

// ---------------------------------------------------------------------------
// Variant attempts with fallback (mirrors runtime::run_variant_attempts)
// ---------------------------------------------------------------------------

enum VariantAttempt<T> {
    Success(T),
    Cancelled,
    /// `fallback` marks failures where trying the next variant is sensible
    /// (missing binary, spawn failure, Vulkan backend-init failure before
    /// sampling). The first error wins when every variant fails.
    Failed {
        error: AppError,
        fallback: bool,
    },
}

/// Try each variant in order until one succeeds. Extracted from `run_job`
/// so the fallback policy is testable with mocked per-variant outcomes
/// instead of real `sd-cli` processes.
async fn run_attempts<T, F, Fut>(
    order: Vec<ImageRuntimeVariant>,
    mut attempt: F,
) -> Result<T, AppError>
where
    F: FnMut(ImageRuntimeVariant) -> Fut,
    Fut: Future<Output = VariantAttempt<T>>,
{
    let mut first_failure: Option<AppError> = None;
    for variant in order {
        match attempt(variant).await {
            VariantAttempt::Success(outcome) => return Ok(outcome),
            VariantAttempt::Cancelled => {
                return Err(AppError::new_for_image(ErrorCode::GenerationCancelled, None));
            }
            VariantAttempt::Failed { error, fallback } => {
                if first_failure.is_none() {
                    first_failure = Some(error.clone());
                }
                if !fallback {
                    return Err(error);
                }
            }
        }
    }
    Err(first_failure.unwrap_or_else(|| {
        AppError::new_for_image(
            ErrorCode::RuntimeMissing,
            Some("no image runtime variant attempted".into()),
        )
    }))
}

/// Probe a variant by running the pinned binary with `--version` and
/// checking for a clean exit. Vulkan is tried before CPU unless CPU is the
/// recorded working variant; the first variant to answer is recorded in
/// config. No timeout is imposed beyond the caller's cancel token — a
/// version probe is fast, and generation itself has no stall timeout (a
/// cold first sampling step legitimately takes ~32 s in the spike).
pub async fn probe_variant(
    resource_dir: Option<PathBuf>,
    preferred: Option<ImageRuntimeVariant>,
    cancel: &ImageJobCancel,
) -> Result<ImageRuntimeVariant, AppError> {
    let order = image_variant_selection_order(preferred);
    let cancel = cancel.clone();
    let probed = run_attempts(order, |variant| {
        let resource_dir = resource_dir.clone();
        let cancel = cancel.clone();
        async move {
            let binary = match resolve_sd_binary(resource_dir.as_deref(), variant) {
                Ok(path) => path,
                Err(e) => {
                    return VariantAttempt::Failed {
                        error: e,
                        fallback: true,
                    }
                }
            };
            match spawn_and_wait_version(&binary, &cancel).await {
                Ok(()) => VariantAttempt::Success(variant),
                Err(VariantAttempt::Cancelled) => VariantAttempt::Cancelled,
                Err(VariantAttempt::Failed { error, fallback }) => {
                    VariantAttempt::Failed { error, fallback }
                }
                Err(VariantAttempt::Success(_)) => unreachable!("probe never succeeds here"),
            }
        }
    })
    .await?;
    record_working_variant(probed);
    logging::info("image.probe_ready", &format!("variant={probed:?}"));
    Ok(probed)
}

async fn spawn_and_wait_version(
    binary: &Path,
    cancel: &ImageJobCancel,
) -> Result<(), VariantAttempt<ImageRuntimeVariant>> {
    let mut cmd = Command::new(binary);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    runtime::apply_vulkan_layer_isolation(&mut cmd);
    #[cfg(windows)]
    cmd.creation_flags(runtime::CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| VariantAttempt::Failed {
        error: AppError::new_for_image(
            if e.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::RuntimeMissing
            } else {
                ErrorCode::RuntimeFailedToStart
            },
            Some(format!("image runtime probe spawn failed: {e}")),
        ),
        fallback: true,
    })?;
    if let Some(pid) = child.id() {
        if let Err(e) = process::supervise(pid) {
            kill_and_reap(&mut child).await;
            return Err(VariantAttempt::Failed {
                error: AppError::new_for_image(
                    ErrorCode::RuntimeFailedToStart,
                    Some(format!("job object assignment failed: {e}")),
                ),
                fallback: false,
            });
        }
    }
    loop {
        if cancel.is_cancelled() {
            kill_and_reap(&mut child).await;
            return Err(VariantAttempt::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(VariantAttempt::Failed {
                    error: AppError::new_for_image(
                        ErrorCode::RuntimeFailedToStart,
                        Some(format!("image runtime probe exited: {status}")),
                    ),
                    fallback: true,
                })
            }
            Ok(None) => tokio::time::sleep(Duration::from_millis(25)).await,
            Err(e) => {
                return Err(VariantAttempt::Failed {
                    error: AppError::new_for_image(
                        ErrorCode::RuntimeFailedToStart,
                        Some(format!("image runtime probe wait failed: {e}")),
                    ),
                    fallback: false,
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Argument construction (discrete argv, never a shell, never the prompt)
// ---------------------------------------------------------------------------

/// Build the `sd-cli` argument vector for one job. Prompts are referenced
/// only through their private files; `--disable-image-metadata` keeps the
/// prompt out of the saved PNG (ADR 0002 D8). Kept separate from spawning
/// so argv construction is unit-testable without a worker.
fn build_sd_args(
    model_path: &Path,
    prompt_file: &Path,
    negative_prompt_file: Option<&Path>,
    width: u32,
    height: u32,
    steps: u32,
    cfg_scale: f64,
    seed: i64,
    sampler: Option<&str>,
    output_path: &Path,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--model".into(),
        model_path.to_string_lossy().into_owned(),
        "--prompt-file".into(),
        prompt_file.to_string_lossy().into_owned(),
    ];
    if let Some(path) = negative_prompt_file {
        args.push("--negative-prompt-file".into());
        args.push(path.to_string_lossy().into_owned());
    }
    args.extend([
        "--width".into(),
        width.to_string(),
        "--height".into(),
        height.to_string(),
        "--steps".into(),
        steps.to_string(),
        "--cfg-scale".into(),
        cfg_scale.to_string(),
        "--seed".into(),
        seed.to_string(),
    ]);
    if let Some(sampler) = sampler {
        args.push("--sampling-method".into());
        args.push(sampler.to_string());
    }
    args.extend([
        "--output".into(),
        output_path.to_string_lossy().into_owned(),
        "--disable-image-metadata".into(),
    ]);
    args
}

// ---------------------------------------------------------------------------
// Prompt files (RAII: deleted on success, failure, and cancel alike)
// ---------------------------------------------------------------------------

/// Private per-job prompt files under the OS temp directory. The directory
/// is removed recursively on drop, so every exit path out of `run_job`
/// (success, failure, cancel, early return) deletes the prompt contents.
struct PromptFileGuard {
    dir: PathBuf,
    prompt_path: PathBuf,
    negative_path: Option<PathBuf>,
}

impl PromptFileGuard {
    fn create(prompt: &str, negative_prompt: Option<&str>) -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("omnira-image-prompt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let prompt_path = dir.join("prompt.txt");
        let written = std::fs::write(&prompt_path, prompt).and_then(|()| match negative_prompt {
            Some(text) if !text.is_empty() => {
                let path = dir.join("negative-prompt.txt");
                std::fs::write(&path, text)?;
                Ok(Some(path))
            }
            _ => Ok(None),
        });
        match written {
            Ok(negative_path) => Ok(Self {
                dir,
                prompt_path,
                negative_path,
            }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    fn negative_path(&self) -> Option<&Path> {
        self.negative_path.as_deref()
    }
}

impl Drop for PromptFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---------------------------------------------------------------------------
// Bounded stderr tail + failure classification (prompt-free)
// ---------------------------------------------------------------------------

/// Bounded tail of the worker's stderr, kept only to classify failures.
/// Oldest bytes are dropped past the cap, mirroring the chat runtime's
/// `StderrTail`. The text is never logged verbatim or surfaced to the user.
#[derive(Clone, Default)]
struct BoundedStderrTail {
    bytes: Arc<std::sync::Mutex<Vec<u8>>>,
}

impl BoundedStderrTail {
    fn attach(stderr: tokio::process::ChildStderr) -> (Self, tokio::task::JoinHandle<()>) {
        let tail = Self::default();
        let sink = tail.clone();
        let handle = tokio::spawn(async move {
            let mut stderr = stderr;
            let mut buf = [0u8; 1024];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => sink.push(&buf[..n]),
                }
            }
        });
        (tail, handle)
    }

    fn push(&self, chunk: &[u8]) {
        let mut bytes = self.bytes.lock().unwrap_or_else(|p| p.into_inner());
        bytes.extend_from_slice(chunk);
        if bytes.len() > STDERR_TAIL_BYTES {
            let excess = bytes.len() - STDERR_TAIL_BYTES;
            bytes.drain(..excess);
        }
    }

    fn text(&self) -> String {
        let bytes = self.bytes.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Prompt-free classification of a failed worker run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClassification {
    MissingRuntime,
    ModelLoadFailed,
    OutOfMemory,
    BackendInitFailed,
    OutputWriteFailed,
    Unknown,
}

/// Classify bounded stderr into a small enum. Matching is case-insensitive
/// substring checks in priority order (memory exhaustion first, then
/// backend init, then output writes, then model loading, then a missing
/// runtime/DLL). Callers map the result to exactly one taxonomy code and a
/// prompt-free detail string; the raw text never leaves this function.
pub fn classify_stderr(stderr_text: &str) -> FailureClassification {
    let text = stderr_text.to_lowercase();
    let contains = |needle: &str| text.contains(needle);

    let out_of_memory = [
        "out of memory",
        "outofmemory",
        // Verified on the pinned build during a 2048x2048 SDXL decode:
        // `Failed ggml_vk_create_buffer (No suitable memory type found:
        // ErrorOutOfDeviceMemory)`. The underscored form is the same
        // VkResult name as spelled in Vulkan headers/logs.
        "outofdevicememory",
        "out_of_device_memory",
        "cudamalloc failed",
        "vkallocatememory",
        "failed to allocate",
        "memory allocation failed",
        "insufficient memory",
        "not enough memory",
    ]
    .iter()
    .any(|needle| contains(needle));
    if out_of_memory {
        return FailureClassification::OutOfMemory;
    }

    let backend_init_failed = [
        "no vulkan device",
        "no device found",
        "no devices found",
        "device lost",
        "errordevicelost",
        "failed to create device",
        "vkcreatedevice",
        "failed to initialize vulkan",
        "vulkan initialization failed",
        "backend initialization failed",
        "failed to load backend",
        "load_backend: failed",
    ]
    .iter()
    .any(|needle| contains(needle))
        || (contains("vulkan") && (contains("error") || contains("failed")));
    if backend_init_failed {
        return FailureClassification::BackendInitFailed;
    }

    let output_write_failed = [
        "failed to save",
        "failed to write",
        "could not write",
        "cannot write",
        "permission denied",
        "no space left",
        "disk full",
    ]
    .iter()
    .any(|needle| contains(needle));
    if output_write_failed {
        return FailureClassification::OutputWriteFailed;
    }

    let model_load_failed = [
        "failed to load model",
        "could not load model",
        "cannot load model",
        "failed to load tensors",
        "failed to load the model",
        "invalid model",
        "corrupt model",
        "unsupported model",
        "failed to open model",
    ]
    .iter()
    .any(|needle| contains(needle));
    if model_load_failed {
        return FailureClassification::ModelLoadFailed;
    }

    let missing_runtime = [
        ".dll not found",
        "missing dll",
        "entry point not found",
        "executable not found",
        "cannot find the specified file",
    ]
    .iter()
    .any(|needle| contains(needle));
    if missing_runtime {
        return FailureClassification::MissingRuntime;
    }

    FailureClassification::Unknown
}

fn classification_to_error(
    classification: FailureClassification,
    variant: ImageRuntimeVariant,
    status: &std::process::ExitStatus,
    sampling_started: bool,
) -> (AppError, bool) {
    // Fallback to the next variant is reserved for backend-init failures
    // before sampling begins on Vulkan (contract section 3). Every other
    // failure is terminal for the job.
    let fallback = classification == FailureClassification::BackendInitFailed
        && !sampling_started
        && variant == ImageRuntimeVariant::Vulkan;
    let code = match classification {
        FailureClassification::MissingRuntime => ErrorCode::RuntimeMissing,
        FailureClassification::ModelLoadFailed => ErrorCode::ModelLoadFailed,
        // Memory exhaustion is memory exhaustion in every phase: a
        // decode-phase allocation failure (Step 7 Item 18) must not fall
        // through to a backend-init or generic code just because sampling
        // already finished.
        FailureClassification::OutOfMemory => ErrorCode::InsufficientMemory,
        // Backend-init is by definition pre-sampling. The generic
        // vulkan+error/failed compound can also match late decode-phase
        // failures (the healthy init lines share the 4 KiB tail), so a
        // post-sampling match is a generation failure, never a start
        // failure — and never a fallback candidate (`fallback` above
        // already requires `!sampling_started`).
        FailureClassification::BackendInitFailed if sampling_started => {
            ErrorCode::GenerationFailed
        }
        FailureClassification::BackendInitFailed => ErrorCode::RuntimeFailedToStart,
        FailureClassification::OutputWriteFailed => ErrorCode::OutputWriteFailed,
        FailureClassification::Unknown if sampling_started => ErrorCode::GenerationFailed,
        FailureClassification::Unknown => ErrorCode::UnknownRuntimeError,
    };
    let detail = format!(
        "sd-cli {variant:?} exited {status}; classification={classification:?}; \
         sampling_started={sampling_started}"
    );
    (AppError::new_for_image(code, Some(detail)), fallback)
}

// ---------------------------------------------------------------------------
// Progress parser (verbatim pinned-build fixtures from the spike evidence)
// ---------------------------------------------------------------------------

/// Incremental parser for `sd-cli` stdout: `\r`- or `\n`-delimited lines,
/// ANSI `[K` sequences, partial chunks split mid-line, and the two step
/// rates the pinned build prints (`3.15s/it` for the first step, then
/// `4.26it/s`). The `sampling started` line fixes the expected step total
/// (`steps=N`): only bars whose total equals it, seen before
/// `sample completed`, are sampling bars. That excludes the tensor-load
/// bars the pinned build prints after that line (lazy UNet loading,
/// `…/686 - …GB/s`, before the first step) and after sampling (VAE
/// loading, `140/140 - …MB/s`, before `vae_decode completed`), which the
/// pre-fix parser misreported as sampling (e.g. `sampling:140/686` on a
/// 2-step CPU run). Tensor-load bars before `sampling started` still map
/// to a single `Loading`. There is deliberately no stall timeout: a cold
/// first step takes ~32 s on the spike host and that is normal.
pub struct ProgressParser {
    pending: Vec<u8>,
    sampling_started: bool,
    sampling_total: Option<u32>,
    loading_emitted: bool,
    sample_completed: bool,
    complete_seen: bool,
}

impl Default for ProgressParser {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            sampling_started: false,
            sampling_total: None,
            loading_emitted: false,
            sample_completed: false,
            complete_seen: false,
        }
    }
}

impl ProgressParser {
    /// Feed one raw stdout chunk; returns events for every complete line
    /// the chunk completes. A trailing partial line stays buffered.
    pub fn feed_bytes(&mut self, chunk: &[u8]) -> Vec<ImageJobEvent> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n' || b == b'\r') {
            let segment: Vec<u8> = self.pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&segment[..segment.len() - 1]);
            events.extend(self.parse_segment(&line));
        }
        // Pinned-build progress bars are CR-prefixed and end with the
        // ANSI clear-to-EOL sequence (`ESC[K` / `[K`) but carry NO
        // trailing `\r`/`\n`: the next update's leading `\r` is what
        // closes the segment above. Emitting only on that delimiter
        // lags one step behind the worker (Step 7 F2: the last two bars
        // arrived coalesced with `sample completed`, and a 2-step job
        // never rendered Generating). A buffered segment that already
        // ends in `[K` is a complete bar update -- nothing further is
        // appended to it -- so parse it now. Partial bars and partial
        // ANSI sequences do not end in `[K` and stay buffered. An
        // eagerly parsed bar leaves only the following `\r`/`\n` as
        // empty segments, so it cannot be emitted twice.
        if self.pending.ends_with(b"[K") {
            let raw = String::from_utf8_lossy(&self.pending).into_owned();
            let cleaned = strip_ansi(&raw);
            if parse_progress_bar(cleaned.trim()).is_some() {
                self.pending.clear();
                events.extend(self.parse_segment(&raw));
            }
        }
        events
    }

    /// Flush any buffered partial line at end of stream.
    pub fn finish(&mut self) -> Vec<ImageJobEvent> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let line = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        self.parse_segment(&line)
    }

    pub fn sampling_started(&self) -> bool {
        self.sampling_started
    }

    pub fn complete_seen(&self) -> bool {
        self.complete_seen
    }

    fn loading_once(&mut self, events: &mut Vec<ImageJobEvent>) {
        if !self.loading_emitted {
            self.loading_emitted = true;
            events.push(ImageJobEvent::Loading);
        }
    }

    fn parse_segment(&mut self, raw: &str) -> Vec<ImageJobEvent> {
        let cleaned = strip_ansi(raw);
        let line = cleaned.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let mut events = Vec::new();

        if line.contains("sampling started") {
            self.sampling_started = true;
            if let Some(total) = parse_steps_total(line) {
                self.sampling_total = Some(total);
            }
            return events;
        }
        if line.contains("sample completed") {
            // Decoding is emitted exactly once, at the transition out of
            // sampling; later bars (VAE tensor loading) are not sampling.
            if !self.sample_completed {
                self.sample_completed = true;
                events.push(ImageJobEvent::Decoding);
            }
            return events;
        }
        if line.contains("save result image") {
            events.push(ImageJobEvent::Saved);
            return events;
        }
        if line.contains("images saved") {
            self.complete_seen = true;
            events.push(ImageJobEvent::Complete);
            return events;
        }
        if let Some((step, total, eta)) = parse_progress_bar(line) {
            if self.sample_completed {
                // Post-sampling bar (e.g. VAE loading `140/140 - …MB/s`
                // after `sample completed`): never Sampling again.
                return events;
            }
            if self.sampling_started {
                // `steps=N` from the `sampling started` line is
                // authoritative. Bars with any other total in this window
                // are tensor loads the worker performs after that line
                // but before the first step (e.g. `150/686 - …GB/s`):
                // ignore them rather than reporting a bogus step/total.
                if self.sampling_total == Some(total) {
                    events.push(ImageJobEvent::Sampling { step, total, eta });
                }
            } else {
                // Tensor-loading bar, e.g. `|####| 1/1 - 0.35MB/s`.
                self.loading_once(&mut events);
            }
            return events;
        }
        if line.contains("loading") {
            self.loading_once(&mut events);
        }
        events
    }
}

/// Strip ANSI CSI sequences (`ESC[K`, `ESC[...m`, ...) and the bare `[K`
/// suffix the spike evidence recorded when the escape was lost in capture.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ params... final-byte (@-~)
            if chars.next() == Some('[') {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out.replace("[K", "")
}

/// Parse `steps=20` out of the `sampling started` line.
fn parse_steps_total(line: &str) -> Option<u32> {
    let after = line.split("steps=").nth(1)?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Parse `<step>/<total> - <rate> [- ETA mm:ss]` out of a progress bar.
/// Returns `(step, total, eta)`. Tensor bars match too; the caller decides
/// whether sampling has begun.
fn parse_progress_bar(line: &str) -> Option<(u32, u32, Option<String>)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let Ok(step) = line[start..i].parse::<u32>() else {
            continue;
        };
        if i >= bytes.len() || bytes[i] != b'/' {
            continue;
        }
        i += 1;
        let total_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if total_start == i {
            continue;
        }
        let Ok(total) = line[total_start..i].parse::<u32>() else {
            continue;
        };
        if total == 0 || step > total || !line[i..].trim_start().starts_with("- ") {
            continue;
        }
        // The ETA is a leading `mm:ss` token. Real captures glue a `[W]`
        // host-memory warning directly after the ANSI sequence of the
        // first sampling bar (`… ETA 00:23\x1b[K[W] host memory …`), so
        // taking the rest of the line would leak that warning as the ETA.
        let eta = line
            .split("ETA ")
            .nth(1)
            .map(|rest| {
                rest.trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == ':')
                    .collect::<String>()
            })
            .filter(|value| !value.is_empty());
        return Some((step, total, eta));
    }
    None
}

// ---------------------------------------------------------------------------
// Job execution
// ---------------------------------------------------------------------------

/// Owned, prompt-carrying spec handed to one variant attempt. Kept private
/// so the public request type stays the only prompt-bearing surface.
struct JobSpec {
    model_path: PathBuf,
    prompt: String,
    negative_prompt: Option<String>,
    width: u32,
    height: u32,
    steps: u32,
    cfg_scale: f64,
    seed: i64,
    sampler: Option<String>,
    output_path: PathBuf,
}

async fn kill_and_reap(child: &mut Child) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Terminate the worker and confirm it is gone, bounded by the cancel
/// target. `kill_on_drop` remains the backstop if confirmation times out.
async fn terminate_and_confirm(child: &mut Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(CANCEL_CONFIRM_TIMEOUT, child.wait()).await;
}

/// Run one generation job to completion (or cancel), supervising a single
/// `sd-cli` process per variant attempt.
///
/// Vulkan is probed first (or the recorded working variant first), and a
/// Vulkan backend-init failure before sampling falls back once to CPU,
/// mirroring the chat runtime. The working variant is recorded in config
/// on success. `on_event` receives typed progress; sampling events are
/// throttled to about 10/second. No stall timeout is imposed — CPU SDXL
/// legitimately runs for tens of minutes on the spike host.
pub async fn run_job(
    resource_dir: Option<PathBuf>,
    request: &ImageGenerateRequest,
    cancel: &ImageJobCancel,
    on_event: Arc<dyn Fn(ImageJobEvent) + Send + Sync>,
) -> Result<ImageJobOutcome, AppError> {
    validate_request(request)?;
    if !request.model_path.is_file() {
        return Err(AppError::new_for_image(
            ErrorCode::ModelFileMissing,
            Some("image model file not found".into()),
        ));
    }
    let seed = match request.seed {
        Some(seed) => seed,
        None => rand::random_range(0..=MAX_SEED),
    };
    let spec = JobSpec {
        model_path: request.model_path.clone(),
        prompt: request.prompt.clone(),
        negative_prompt: request.negative_prompt.clone(),
        width: request.width,
        height: request.height,
        steps: request.steps,
        cfg_scale: request.cfg_scale,
        seed,
        sampler: request.sampler.clone(),
        output_path: request.output_path.clone(),
    };

    let preferred = config::load().preferred_image_runtime_variant;
    let order = image_variant_selection_order(preferred);
    let cancel = cancel.clone();
    let outcome = run_attempts(order, |variant| {
        let binary = resolve_sd_binary(resource_dir.as_deref(), variant);
        let spec = JobSpec {
            model_path: spec.model_path.clone(),
            prompt: spec.prompt.clone(),
            negative_prompt: spec.negative_prompt.clone(),
            width: spec.width,
            height: spec.height,
            steps: spec.steps,
            cfg_scale: spec.cfg_scale,
            seed: spec.seed,
            sampler: spec.sampler.clone(),
            output_path: spec.output_path.clone(),
        };
        let cancel = cancel.clone();
        let on_event = on_event.clone();
        async move {
            let binary = match binary {
                Ok(path) => path,
                Err(e) => {
                    return VariantAttempt::Failed {
                        error: e,
                        fallback: true,
                    }
                }
            };
            execute_on_variant(&spec, &binary, variant, &cancel, &*on_event).await
        }
    })
    .await?;

    record_working_variant(outcome.variant);
    logging::info(
        "image.job_completed",
        &format!(
            "variant={:?} seed={} output_bytes={}",
            outcome.variant,
            outcome.seed,
            std::fs::metadata(&outcome.output_path)
                .map(|m| m.len())
                .unwrap_or(0)
        ),
    );
    Ok(outcome)
}

async fn execute_on_variant(
    spec: &JobSpec,
    binary: &Path,
    variant: ImageRuntimeVariant,
    cancel: &ImageJobCancel,
    on_event: &(dyn Fn(ImageJobEvent) + Send + Sync),
) -> VariantAttempt<ImageJobOutcome> {
    let started = Instant::now();

    // Prompt files live for exactly this call: the RAII guard deletes them
    // on success, failure, cancel, and every early return below.
    let prompt_guard = match PromptFileGuard::create(&spec.prompt, spec.negative_prompt.as_deref())
    {
        Ok(guard) => guard,
        Err(e) => {
            return VariantAttempt::Failed {
                error: AppError::new_for_image(
                    ErrorCode::OutputWriteFailed,
                    Some(format!("prompt file write failed: {e}")),
                ),
                fallback: false,
            }
        }
    };

    if let Some(parent) = spec.output_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return VariantAttempt::Failed {
                error: AppError::new_for_image(
                    ErrorCode::OutputWriteFailed,
                    Some(format!("output directory create failed: {e}")),
                ),
                fallback: false,
            };
        }
    }
    if spec.output_path.is_dir() {
        return VariantAttempt::Failed {
            error: AppError::new_for_image(
                ErrorCode::OutputWriteFailed,
                Some("output path is a directory".into()),
            ),
            fallback: false,
        };
    }

    let args = build_sd_args(
        &spec.model_path,
        &prompt_guard.prompt_path,
        prompt_guard.negative_path(),
        spec.width,
        spec.height,
        spec.steps,
        spec.cfg_scale,
        spec.seed,
        spec.sampler.as_deref(),
        &spec.output_path,
    );

    logging::info(
        "image.job_spawn",
        &format!(
            "variant={variant:?} steps={} width={} height={}",
            spec.steps, spec.width, spec.height
        ),
    );
    let mut cmd = Command::new(binary);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    runtime::apply_vulkan_layer_isolation(&mut cmd);
    #[cfg(windows)]
    cmd.creation_flags(runtime::CREATE_NO_WINDOW);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return VariantAttempt::Failed {
                error: AppError::new_for_image(
                    if e.kind() == std::io::ErrorKind::NotFound {
                        ErrorCode::RuntimeMissing
                    } else {
                        ErrorCode::RuntimeFailedToStart
                    },
                    Some(format!("image runtime spawn failed: {e}")),
                ),
                // A variant that cannot spawn at all (missing DLL, bad
                // binary) is exactly what the CPU fallback exists for.
                fallback: variant == ImageRuntimeVariant::Vulkan,
            };
        }
    };
    if let Some(pid) = child.id() {
        if let Err(e) = process::supervise(pid) {
            kill_and_reap(&mut child).await;
            return VariantAttempt::Failed {
                error: AppError::new_for_image(
                    ErrorCode::RuntimeFailedToStart,
                    Some(format!("job object assignment failed: {e}")),
                ),
                fallback: false,
            };
        }
    }

    on_event(ImageJobEvent::Loading);

    let (stderr_tail, stderr_handle) = match child.stderr.take() {
        Some(stderr) => {
            let (tail, handle) = BoundedStderrTail::attach(stderr);
            (Some(tail), Some(handle))
        }
        None => (None, None),
    };

    // Stdout reader task -> channel, so the wait loop can poll the cancel
    // token between chunks without ever blocking on a silent worker.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(32);
    if let Some(mut stdout) = child.stdout.take() {
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }

    let mut parser = ProgressParser::default();
    let mut last_sampling_emit: Option<Instant> = None;
    let mut emit = |event: ImageJobEvent, parser: &ProgressParser| {
        if let ImageJobEvent::Sampling { step, total, .. } = &event {
            let is_final = step >= total;
            if !is_final {
                if let Some(last) = last_sampling_emit {
                    if last.elapsed() < SAMPLING_EMIT_INTERVAL {
                        return;
                    }
                }
            }
            last_sampling_emit = Some(Instant::now());
        }
        let _ = parser;
        on_event(event);
    };

    let mut cancelled = false;
    loop {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            Ok(Some(chunk)) => {
                for event in parser.feed_bytes(&chunk) {
                    emit(event, &parser);
                }
            }
            Ok(None) => break,
            Err(_) => continue,
        }
    }

    if cancelled || cancel.is_cancelled() {
        terminate_and_confirm(&mut child).await;
        if let Some(handle) = stderr_handle {
            let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
        }
        let _ = std::fs::remove_file(&spec.output_path);
        logging::info("image.job_cancelled", &format!("variant={variant:?}"));
        return VariantAttempt::Cancelled;
    }

    // Stdout hit EOF: reap the exit status, still honouring cancel so a
    // worker that closed its pipe but kept running cannot strand the job.
    let status = loop {
        if cancel.is_cancelled() {
            terminate_and_confirm(&mut child).await;
            let _ = std::fs::remove_file(&spec.output_path);
            return VariantAttempt::Cancelled;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => tokio::time::sleep(Duration::from_millis(25)).await,
            Err(e) => {
                return VariantAttempt::Failed {
                    error: AppError::new_for_image(
                        ErrorCode::RuntimeFailedToStart,
                        Some(format!("image runtime wait failed: {e}")),
                    ),
                    fallback: false,
                }
            }
        }
    };

    for event in parser.finish() {
        emit(event, &parser);
    }
    if let Some(handle) = stderr_handle {
        let _ = handle.await;
    }

    if !status.success() {
        let stderr_text = stderr_tail
            .as_ref()
            .map(|tail| tail.text())
            .unwrap_or_default();
        let classification = classify_stderr(&stderr_text);
        let (error, fallback) =
            classification_to_error(classification, variant, &status, parser.sampling_started());
        logging::error(
            "image.job_failed",
            &format!(
                "variant={variant:?} code={:?} classification={classification:?}",
                error.code
            ),
        );
        let _ = std::fs::remove_file(&spec.output_path);
        return VariantAttempt::Failed { error, fallback };
    }

    if !spec.output_path.is_file() {
        return VariantAttempt::Failed {
            error: AppError::new_for_image(
                ErrorCode::OutputWriteFailed,
                Some("image runtime exited successfully without producing output".into()),
            ),
            fallback: false,
        };
    }
    if !parser.complete_seen() {
        on_event(ImageJobEvent::Complete);
    }

    VariantAttempt::Success(ImageJobOutcome {
        variant,
        seed: spec.seed,
        output_path: spec.output_path.clone(),
        duration: started.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ImageRuntimeVariant::{Cpu, Vulkan};

    const SECRET_PROMPT: &str = "a secret purple elephant 42";
    const SECRET_NEGATIVE: &str = "blurry secret mutt 7";

    fn valid_request() -> ImageGenerateRequest {
        ImageGenerateRequest {
            model_path: PathBuf::from(r"C:\models\sd15.safetensors"),
            prompt: SECRET_PROMPT.to_string(),
            negative_prompt: Some(SECRET_NEGATIVE.to_string()),
            width: 512,
            height: 512,
            steps: 20,
            cfg_scale: 7.0,
            seed: Some(42),
            sampler: Some("euler_a".to_string()),
            output_path: PathBuf::from(r"C:\stage\job-1\out.png"),
        }
    }

    // -- Progress parser: verbatim spike fixtures (section 4) -------------

    #[test]
    fn parser_reads_s_it_first_step_then_it_s() {
        let mut parser = ProgressParser::default();
        parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=20 --- sampling.cpp:59\n");
        let events = parser.feed_bytes(
            b"  |==>                                               |  1/20 -   3.15s/it - ETA 00:59 [K\n",
        );
        assert_eq!(
            events,
            vec![ImageJobEvent::Sampling {
                step: 1,
                total: 20,
                eta: Some("00:59".to_string()),
            }]
        );
        let events = parser.feed_bytes(
            b"  |=====>                                            |  2/20 -   4.26it/s - ETA 00:30 [K\n",
        );
        assert_eq!(
            events,
            vec![ImageJobEvent::Sampling {
                step: 2,
                total: 20,
                eta: Some("00:30".to_string()),
            }]
        );
        // Final bar carries no ETA.
        let events = parser.feed_bytes(
            b"  |==================================================| 20/20 -   4.31it/s [K\n",
        );
        assert_eq!(
            events,
            vec![ImageJobEvent::Sampling {
                step: 20,
                total: 20,
                eta: None,
            }]
        );
    }

    #[test]
    fn parser_strips_ansi_csi_sequences() {
        let mut parser = ProgressParser::default();
        parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=20\n");
        let events = parser.feed_bytes(b"  |=====> | 8/20 - 4.63it/s - ETA 00:07 \x1b[K\n");
        assert_eq!(
            events,
            vec![ImageJobEvent::Sampling {
                step: 8,
                total: 20,
                eta: Some("00:07".to_string()),
            }]
        );
    }

    #[test]
    fn parser_handles_partial_chunks_split_mid_line() {
        let mut parser = ProgressParser::default();
        assert!(parser
            .feed_bytes(b"[I] sampling started: method=euler_a, steps=20\n")
            .is_empty());
        assert!(parser.feed_bytes(b"  |==> |  1/2").is_empty());
        let events = parser.feed_bytes(b"0 - 3.15s/it - ETA 00:59 [K\n");
        assert_eq!(
            events,
            vec![ImageJobEvent::Sampling {
                step: 1,
                total: 20,
                eta: Some("00:59".to_string()),
            }]
        );
    }

    #[test]
    fn parser_handles_carriage_return_delimited_bars() {
        let mut parser = ProgressParser::default();
        parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=20\r");
        let events = parser.feed_bytes(
            b"  |==> |  1/20 - 3.15s/it - ETA 00:59 [K\r  |=====> |  2/20 - 4.26it/s - ETA 00:30 [K\r",
        );
        assert_eq!(
            events,
            vec![
                ImageJobEvent::Sampling {
                    step: 1,
                    total: 20,
                    eta: Some("00:59".to_string()),
                },
                ImageJobEvent::Sampling {
                    step: 2,
                    total: 20,
                    eta: Some("00:30".to_string()),
                },
            ]
        );
    }

    #[test]
    fn parser_emits_cr_bar_when_chunk_ends_at_ansi_clear() {
        // Live pipe chunking (Step 7 F2): each pinned-build bar update
        // arrives as its own read ending in `ESC[K` with NO trailing
        // `\r` or `\n`; the delimiter that closes a bar is the NEXT
        // update's leading `\r`. The parser must emit a bar as soon as
        // its terminating `ESC[K` arrives instead of lagging one step
        // behind (previously a 2-step job showed no Generating state).
        let mut parser = ProgressParser::default();
        assert!(parser
            .feed_bytes(b"[I] sampling started: method=euler_a, steps=2 --- sampling.cpp:59\n")
            .is_empty());
        assert_eq!(
            parser.feed_bytes(b"\r  |=========================> | 1/2 - 23.19s/it - ETA 00:23\x1b[K"),
            vec![ImageJobEvent::Sampling {
                step: 1,
                total: 2,
                eta: Some("00:23".to_string()),
            }]
        );
        assert_eq!(
            parser.feed_bytes(b"\r  |==================================================| 2/2 - 20.56s/it\x1b[K"),
            vec![ImageJobEvent::Sampling {
                step: 2,
                total: 2,
                eta: None,
            }]
        );
        // The `\r\n` printed after the final bar, and the end-of-stream
        // flush, must not re-emit either bar.
        assert!(parser.feed_bytes(b"\r\n").is_empty());
        assert!(parser.finish().is_empty());
    }

    #[test]
    fn parser_does_not_emit_mid_bar_or_mid_ansi() {
        // A chunk boundary inside the bar text (partial ETA) or inside
        // the terminating ANSI sequence must not emit early.
        let mut parser = ProgressParser::default();
        parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=20\n");
        assert!(parser
            .feed_bytes(b"\r  |==> | 1/20 - 3.15s/it - ETA 00:5")
            .is_empty());
        assert!(parser.feed_bytes(b"9 \x1b").is_empty());
        assert_eq!(
            parser.feed_bytes(b"[K"),
            vec![ImageJobEvent::Sampling {
                step: 1,
                total: 20,
                eta: Some("00:59".to_string()),
            }]
        );
    }

    #[test]
    fn parser_distinguishes_tensor_load_bar_from_sampling() {
        let mut parser = ProgressParser::default();
        let events = parser.feed_bytes(
            b"[I] loading 1/1145 tensors from E:\\models\\v1-5.safetensors --- model_loader.cpp:1226\n  |##################################################| 1/1 -   0.35MB/s [K\n",
        );
        // Loading surfaces once even though two load lines arrive.
        assert!(events.contains(&ImageJobEvent::Loading));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ImageJobEvent::Sampling { .. })),
            "tensor bar must not become a sampling event: {events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| **e == ImageJobEvent::Loading)
                .count(),
            1
        );
    }

    #[test]
    fn parser_reads_decoding_saved_and_complete_lines() {
        let mut parser = ProgressParser::default();
        parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=20\n");
        let events = parser.feed_bytes(
            b"[I] sample completed in 8.96 s --- executor.cpp:249\n[I] vae_decode completed in 510.45 ms --- executor.cpp:249\n[I] save result image 0 to 'E:\\stage\\job\\out.png' (success) --- main.cpp:480\n[I] 1/1 images saved --- main.cpp:556\n",
        );
        assert_eq!(
            events,
            vec![
                ImageJobEvent::Decoding,
                ImageJobEvent::Saved,
                ImageJobEvent::Complete,
            ]
        );
        assert!(parser.complete_seen());
    }

    #[test]
    fn parser_flushes_trailing_partial_line_on_finish() {
        // A trailing bar without a terminator OR its ANSI clear (stream
        // ended mid-update) stays buffered until `finish()` -- bars
        // ending in `[K` now emit eagerly in `feed_bytes` (see
        // `parser_emits_cr_bar_when_chunk_ends_at_ansi_clear`).
        let mut parser = ProgressParser::default();
        parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=20\n");
        assert!(parser.feed_bytes(b"  |==| 20/20 - 4.31it/s").is_empty());
        assert_eq!(
            parser.finish(),
            vec![ImageJobEvent::Sampling {
                step: 20,
                total: 20,
                eta: None,
            }]
        );
    }

    // -- Progress parser: captured real stdout (2-step, 512x512 runs) ------
    //
    // Byte-verbatim stdout from direct pinned `sd-cli` runs (CPU and
    // Vulkan slots, `--steps 2`, neutral prompt file; the prompt never
    // appears in stdout). Full model/output paths are redacted to the
    // placeholders below; progress-bar bytes (including `\r`, `\x1b[K`,
    // and the `[W]` host-memory warning glued after the first step bar)
    // are unchanged. Both captures print `sampling started … steps=2`,
    // then `…/686` tensor-load bars, then the true `1/2`/`2/2` bars,
    // then a `140/140` VAE-load bar after `sample completed`.

    fn cpu_capture_fixture() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"[I] Detected model family: SD 1.x (v1-5-pruned-emaonly.safetensors) --- generation.cpp:139\n");
        bytes.extend_from_slice(b"[I] loading 1/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |##################################################| 1/1 -   0.17MB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 0.02s (read: 0.00s, memcpy: 0.00s, convert: 0.00s, copy_to_backend: 0.00s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"[I] flash attention auto: CPU -> on (CPU) --- flash_attn.cpp:77\n");
        bytes.extend_from_slice(b"[I] conv2d direct auto: CPU -> off (no implicit GEMM path) --- conv_direct.cpp:90\n");
        bytes.extend_from_slice(b"[I] conv3d direct auto: CPU -> off (no implicit GEMM path) --- conv_direct.cpp:90\n");
        bytes.extend_from_slice(b"[I] Diffusion model weights: 2155.33 MiB --- model_runtime.cpp:504\n");
        bytes.extend_from_slice(b"[I] Conditioner model weights: 469.44 MiB --- model_runtime.cpp:504\n");
        bytes.extend_from_slice(b"[I] using VAE for encoding / decoding --- component_builders.cpp:187\n");
        bytes.extend_from_slice(b"[I] VAE weights: 159.68 MiB --- model_runtime.cpp:504\n");
        bytes.extend_from_slice(b"[I] loading 196/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |########################################          | 154/196 -   1.07GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################################| 196/196 -   1.12GB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 0.41s (read: 0.28s, memcpy: 0.00s, convert: 0.00s, copy_to_backend: 0.00s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"[I] encode_prompt completed in 607.64 ms --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] encode_prompt completed in 198.79 ms --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] running in eps-prediction mode --- denoising_parameterization.cpp:55\n");
        bytes.extend_from_slice(b"[I] get_sigmas with discrete scheduler --- denoiser.hpp:1131\n");
        bytes.extend_from_slice(b"[I] sampling started: method=euler_a, steps=2 --- sampling.cpp:59\n");
        bytes.extend_from_slice(b"[I] loading 686/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |###########                                       | 150/686 - 645.13MB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |#################                                 | 233/686 -   1.38GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |#####################                             | 286/686 -   1.51GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |########################                          | 320/686 -   1.46GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |###############################                   | 418/686 -   1.46GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |###############################                   | 424/686 -   1.35GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################                | 462/686 -   1.37GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |#####################################             | 498/686 -   1.41GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |######################################            | 516/686 -   1.35GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |#########################################         | 552/686 -   1.30GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################################| 677/686 -   1.39GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################################| 686/686 -   1.29GB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 2.49s (read: 1.69s, memcpy: 0.00s, convert: 0.52s, copy_to_backend: 0.00s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"\r  |=========================>                        | 1/2 -  23.19s/it - ETA 00:23\x1b[K");
        bytes.extend_from_slice(b"[W] host memory precheck estimated 0 bytes available for 94375856 host bytes and 0 pending device commit bytes (latest available physical RAM 3674603520 bytes, process commit 1072185344 bytes). Trying allocation --- residency_capacity.cpp:254\n");
        bytes.extend_from_slice(b"\r  |==================================================| 2/2 -  20.56s/it\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] sample completed in 43.77 s --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] loading 140/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |##################################################| 140/140 - 934.60MB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 0.20s (read: 0.13s, memcpy: 0.00s, convert: 0.05s, copy_to_backend: 0.00s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"[I] vae_decode completed in 36.10 s --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] save result image 0 to 'E:\\stage\\job\\out.png' (success) --- main.cpp:480\n");
        bytes.extend_from_slice(b"[I] 1/1 images saved --- main.cpp:556\n");
        bytes
    }

    fn vulkan_capture_fixture() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"[I] Detected model family: SD 1.x (v1-5-pruned-emaonly.safetensors) --- generation.cpp:139\n");
        bytes.extend_from_slice(b"[I] loading 1/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |##################################################| 1/1 -   0.38MB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 0.01s (read: 0.00s, memcpy: 0.00s, convert: 0.00s, copy_to_backend: 0.00s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"[I] flash attention auto: Vulkan0 -> on (Vulkan NVIDIA RTX) --- flash_attn.cpp:89\n");
        bytes.extend_from_slice(b"[I] conv2d direct auto: Vulkan0 -> on (probe: im2col 0.356 ms, direct 0.271 ms) --- conv_direct.cpp:83\n");
        bytes.extend_from_slice(b"[I] conv3d direct auto: Vulkan0 -> on (probe: im2col 0.473 ms, direct 0.391 ms) --- conv_direct.cpp:83\n");
        bytes.extend_from_slice(b"[I] Diffusion model weights: 2155.33 MiB --- model_runtime.cpp:504\n");
        bytes.extend_from_slice(b"[I] Conditioner model weights: 469.44 MiB --- model_runtime.cpp:504\n");
        bytes.extend_from_slice(b"[I] using VAE for encoding / decoding --- component_builders.cpp:187\n");
        bytes.extend_from_slice(b"[I] VAE weights: 159.68 MiB --- model_runtime.cpp:504\n");
        bytes.extend_from_slice(b"[I] loading 196/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |###################################               | 136/196 - 965.44MB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################################| 196/196 -   1.02GB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 0.45s (read: 0.27s, memcpy: 0.00s, convert: 0.00s, copy_to_backend: 0.04s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"[I] encode_prompt completed in 496.69 ms --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] encode_prompt completed in 18.81 ms --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] running in eps-prediction mode --- denoising_parameterization.cpp:55\n");
        bytes.extend_from_slice(b"[I] get_sigmas with discrete scheduler --- denoiser.hpp:1131\n");
        bytes.extend_from_slice(b"[I] sampling started: method=euler_a, steps=2 --- sampling.cpp:59\n");
        bytes.extend_from_slice(b"[I] loading 686/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |########                                          | 106/686 - 278.11MB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##############                                    | 191/686 -   1.01GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |###################                               | 250/686 -   1.15GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |######################                            | 300/686 -   1.27GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |#########################                         | 337/686 -   1.33GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |###############################                   | 418/686 -   1.25GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################                | 456/686 -   1.36GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |#####################################             | 498/686 -   1.45GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |########################################          | 538/686 -   1.44GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |################################################  | 656/686 -   1.55GB/s\x1b[K");
        bytes.extend_from_slice(b"\r  |##################################################| 686/686 -   1.45GB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 2.21s (read: 1.31s, memcpy: 0.00s, convert: 0.39s, copy_to_backend: 0.23s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"\r  |=========================>                        | 1/2 -   2.74s/it\x1b[K");
        bytes.extend_from_slice(b"[W] host memory precheck estimated 0 bytes available for 76905200 host bytes and 0 pending device commit bytes (latest available physical RAM 6211207168 bytes, process commit 1022869504 bytes). Trying allocation --- residency_capacity.cpp:254\n");
        bytes.extend_from_slice(b"\r  |==================================================| 2/2 -   2.75it/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] sample completed in 3.11 s --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] loading 140/1145 tensors from E:\\models\\model.safetensors --- model_loader.cpp:1226\n");
        bytes.extend_from_slice(b"\r  |##################################################| 140/140 - 939.25MB/s\x1b[K");
        bytes.extend_from_slice(b"\r\n");
        bytes.extend_from_slice(b"[I] loading tensors completed, taking 0.20s (read: 0.08s, memcpy: 0.00s, convert: 0.03s, copy_to_backend: 0.02s) --- model_loader.cpp:1490\n");
        bytes.extend_from_slice(b"[I] vae_decode completed in 668.75 ms --- executor.cpp:249\n");
        bytes.extend_from_slice(b"[I] save result image 0 to 'E:\\stage\\job\\out.png' (success) --- main.cpp:480\n");
        bytes.extend_from_slice(b"[I] 1/1 images saved --- main.cpp:556\n");
        bytes
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
            .expect("fixture needle must be present")
    }

    /// Feed `capture` split at the given ascending byte offsets, then flush.
    fn replay_capture(capture: &[u8], splits: &[usize]) -> Vec<ImageJobEvent> {
        let mut parser = ProgressParser::default();
        let mut events = Vec::new();
        let mut prev = 0;
        for &split in splits {
            assert!(prev < split && split < capture.len(), "split out of order");
            events.extend(parser.feed_bytes(&capture[prev..split]));
            prev = split;
        }
        events.extend(parser.feed_bytes(&capture[prev..]));
        events.extend(parser.finish());
        events
    }

    /// The same capture must parse identically fed whole, one byte at a
    /// time (every boundary, including mid-ANSI), and split at awkward
    /// offsets: inside the first `/686` tensor bar, inside the first true
    /// `1/2` bar, and between `ESC`, `[`, and `K` of its ANSI sequence.
    fn replay_capture_all_chunkings(capture: &[u8]) -> Vec<ImageJobEvent> {
        let whole = replay_capture(capture, &[]);

        let mut parser = ProgressParser::default();
        let mut one_byte_at_a_time = Vec::new();
        for chunk in capture.chunks(1) {
            one_byte_at_a_time.extend(parser.feed_bytes(chunk));
        }
        one_byte_at_a_time.extend(parser.finish());
        assert_eq!(one_byte_at_a_time, whole, "1-byte chunking changed events");

        let tensor_bar = find_subslice(capture, b"/686 -");
        let first_step = find_subslice(capture, b"| 1/2 -");
        let esc = first_step + find_subslice(&capture[first_step..], b"\x1b[K");
        let awkward = replay_capture(
            capture,
            &[tensor_bar + 2, first_step + 3, esc + 1, esc + 2],
        );
        assert_eq!(awkward, whole, "awkward splits changed events");
        whole
    }

    fn assert_capture_events(events: &[ImageJobEvent]) {
        let sampling: Vec<(u32, u32)> = events
            .iter()
            .filter_map(|event| match event {
                ImageJobEvent::Sampling { step, total, .. } => Some((*step, *total)),
                _ => None,
            })
            .collect();
        assert_eq!(
            sampling,
            vec![(1, 2), (2, 2)],
            "only the true 1/2 and 2/2 step bars may surface: {events:?}"
        );
        for expected in [
            ImageJobEvent::Loading,
            ImageJobEvent::Decoding,
            ImageJobEvent::Saved,
            ImageJobEvent::Complete,
        ] {
            assert_eq!(
                events.iter().filter(|event| **event == expected).count(),
                1,
                "expected exactly one {expected:?}: {events:?}"
            );
        }
        let position = |needle: &ImageJobEvent| {
            events
                .iter()
                .position(|event| event == needle)
                .expect("event must be present")
        };
        let decoding = position(&ImageJobEvent::Decoding);
        assert!(
            !events[decoding..]
                .iter()
                .any(|event| matches!(event, ImageJobEvent::Sampling { .. })),
            "no Sampling after Decoding: {events:?}"
        );
        let first_sampling = events
            .iter()
            .position(|event| matches!(event, ImageJobEvent::Sampling { .. }))
            .expect("sampling must be present");
        assert!(position(&ImageJobEvent::Loading) < first_sampling);
        assert!(first_sampling < decoding);
        assert!(decoding < position(&ImageJobEvent::Saved));
        assert!(position(&ImageJobEvent::Saved) < position(&ImageJobEvent::Complete));
    }

    #[test]
    fn parser_replays_captured_cpu_stdout() {
        let events = replay_capture_all_chunkings(&cpu_capture_fixture());
        assert_capture_events(&events);
        let sampling: Vec<ImageJobEvent> = events
            .into_iter()
            .filter(|event| matches!(event, ImageJobEvent::Sampling { .. }))
            .collect();
        assert_eq!(
            sampling,
            vec![
                ImageJobEvent::Sampling {
                    step: 1,
                    total: 2,
                    eta: Some("00:23".to_string()),
                },
                ImageJobEvent::Sampling {
                    step: 2,
                    total: 2,
                    eta: None,
                },
            ]
        );
    }

    #[test]
    fn parser_replays_captured_vulkan_stdout() {
        let events = replay_capture_all_chunkings(&vulkan_capture_fixture());
        assert_capture_events(&events);
        let sampling: Vec<ImageJobEvent> = events
            .into_iter()
            .filter(|event| matches!(event, ImageJobEvent::Sampling { .. }))
            .collect();
        assert_eq!(
            sampling,
            vec![
                ImageJobEvent::Sampling {
                    step: 1,
                    total: 2,
                    eta: None,
                },
                ImageJobEvent::Sampling {
                    step: 2,
                    total: 2,
                    eta: None,
                },
            ]
        );
    }

    #[test]
    fn parser_capture_emits_first_step_as_soon_as_its_bar_arrives() {
        // Split the captured CPU stdout right after the first true 1/2
        // bar's `ESC[K` (where the live pipe delivers when step 1
        // completes): step 1 must already have been emitted, and feeding
        // the remainder must yield the usual full event sequence exactly
        // once.
        let capture = cpu_capture_fixture();
        let first_step = find_subslice(&capture, b"| 1/2 -");
        let esc = first_step + find_subslice(&capture[first_step..], b"\x1b[K");
        let split = esc + 3; // just past the `K` of `ESC[K`
        let mut parser = ProgressParser::default();
        let prefix_events = parser.feed_bytes(&capture[..split]);
        assert!(
            prefix_events.contains(&ImageJobEvent::Sampling {
                step: 1,
                total: 2,
                eta: Some("00:23".to_string()),
            }),
            "first step must emit when its bar arrives, before the rest: {prefix_events:?}"
        );
        assert!(
            !prefix_events
                .iter()
                .any(|e| matches!(e, ImageJobEvent::Sampling { step: 2, .. })),
            "second step has not arrived yet: {prefix_events:?}"
        );
        let mut events = prefix_events;
        events.extend(parser.feed_bytes(&capture[split..]));
        events.extend(parser.finish());
        assert_capture_events(&events);
    }

    #[test]
    fn parser_ignores_mismatched_and_post_sampling_bars() {
        let mut parser = ProgressParser::default();
        let mut events = Vec::new();
        // Tensor-load bar before sampling starts: the one Loading event.
        events.extend(parser.feed_bytes(
            b"  |##################################################| 1/1 -   0.35MB/s [K\n",
        ));
        events.extend(
            parser.feed_bytes(b"[I] sampling started: method=euler_a, steps=2 --- sampling.cpp:59\n"),
        );
        // Mismatched-total bars while sampling has started but before
        // `sample completed` (lazy tensor loading): ignored, and not
        // re-emitted as Loading either.
        assert!(parser
            .feed_bytes(b"  |#####| 140/686 - 5.2it/s [K\n")
            .is_empty());
        events.extend(parser.feed_bytes(b"  |=====> | 1/2 - 23.19s/it - ETA 00:23 [K\n"));
        assert!(parser
            .feed_bytes(b"  |##################################################| 686/686 - 1.29GB/s [K\n")
            .is_empty());
        events.extend(parser.feed_bytes(b"  |==================================================| 2/2 - 20.56s/it [K\n"));
        events.extend(parser.feed_bytes(b"[I] sample completed in 43.77 s --- executor.cpp:249\n"));
        // A repeated completion line must not emit Decoding twice.
        assert!(parser
            .feed_bytes(b"[I] sample completed in 43.77 s --- executor.cpp:249\n")
            .is_empty());
        // Post-sampling bars are ignored: no Sampling after Decoding.
        assert!(parser
            .feed_bytes(b"  |#####| 140/686 - 5.2it/s [K\n")
            .is_empty());
        assert!(parser
            .feed_bytes(b"  |##################################################| 140/140 - 934.60MB/s [K\n")
            .is_empty());
        events.extend(parser.feed_bytes(
            b"[I] vae_decode completed in 36.10 s --- executor.cpp:249\n[I] save result image 0 to 'E:\\stage\\job\\out.png' (success) --- main.cpp:480\n[I] 1/1 images saved --- main.cpp:556\n",
        ));
        assert_eq!(
            events,
            vec![
                ImageJobEvent::Loading,
                ImageJobEvent::Sampling {
                    step: 1,
                    total: 2,
                    eta: Some("00:23".to_string()),
                },
                ImageJobEvent::Sampling {
                    step: 2,
                    total: 2,
                    eta: None,
                },
                ImageJobEvent::Decoding,
                ImageJobEvent::Saved,
                ImageJobEvent::Complete,
            ]
        );
    }

    // -- Stderr classification ---------------------------------------------

    #[test]
    fn classify_missing_runtime() {
        assert_eq!(
            classify_stderr("sd-cli.exe: .dll not found (ggml-vulkan.dll)"),
            FailureClassification::MissingRuntime
        );
    }

    #[test]
    fn classify_model_load_failure() {
        assert_eq!(
            classify_stderr("[E] error: failed to load model 'C:\\m.safetensors'"),
            FailureClassification::ModelLoadFailed
        );
    }

    #[test]
    fn classify_out_of_memory() {
        assert_eq!(
            classify_stderr("ggml_vulkan: out of memory allocating tensor"),
            FailureClassification::OutOfMemory
        );
        assert_eq!(
            classify_stderr("CUDA error: cudaMalloc failed: out of memory"),
            FailureClassification::OutOfMemory
        );
    }

    #[test]
    fn classify_backend_init_failure() {
        assert_eq!(
            classify_stderr("ggml_vulkan: No devices found"),
            FailureClassification::BackendInitFailed
        );
        assert_eq!(
            classify_stderr("load_backend: failed to load Vulkan backend: device lost"),
            FailureClassification::BackendInitFailed
        );
    }

    #[test]
    fn classify_output_write_failure() {
        assert_eq!(
            classify_stderr("[E] failed to save image: permission denied"),
            FailureClassification::OutputWriteFailed
        );
    }

    #[test]
    fn classify_unknown_and_successful_backend_lines() {
        assert_eq!(
            classify_stderr("some unrecognised worker complaint"),
            FailureClassification::Unknown
        );
        // The spike's healthy stderr must not classify as a failure if it
        // is ever inspected.
        assert_eq!(
            classify_stderr(
                "ggml_vulkan: Found 2 Vulkan devices:\n\
                 load_backend: loaded Vulkan backend from C:\\sd\\ggml-vulkan.dll"
            ),
            FailureClassification::Unknown
        );
    }

    #[test]
    fn backend_init_failure_classifies_device_errors() {
        let text = "ggml_vulkan: vkCreateDevice failed: ErrorDeviceLost";
        assert_eq!(
            classify_stderr(text),
            FailureClassification::BackendInitFailed
        );
    }

    // -- Decode-phase OOM (Step 7 Item 18 / F5) -----------------------------
    //
    // Verbatim line from the pinned Vulkan build during a 2048x2048 SDXL
    // VAE decode on the Step 7 host (captured twice; the run completed via
    // the staging fallback, and the fatal Item 18 tail was never captured,
    // so only this verified substring is asserted). It contains no prompt
    // text and no path.

    const DECODE_OOM_LINE: &str = "[W] ggml: ggml_vulkan: Failed ggml_vk_create_buffer \
        (No suitable memory type found: ErrorOutOfDeviceMemory)";

    #[test]
    fn classify_decode_phase_out_of_device_memory() {
        // The verified line also matches the generic vulkan+failed
        // backend compound; memory exhaustion is checked first and wins.
        assert_eq!(
            classify_stderr(DECODE_OOM_LINE),
            FailureClassification::OutOfMemory
        );
        // The canonical VkResult spelling of the same failure.
        assert_eq!(
            classify_stderr("ggml_vulkan: VkResult VK_ERROR_OUT_OF_DEVICE_MEMORY"),
            FailureClassification::OutOfMemory
        );
        // The verified marker substrings carry no prompt or path text.
        for marker in ["ErrorOutOfDeviceMemory", "ggml_vk_create_buffer"] {
            assert!(DECODE_OOM_LINE.contains(marker));
            assert!(!marker.contains('\\'), "marker must not contain a path separator");
            assert!(!marker.contains(SECRET_PROMPT));
            assert!(!marker.contains(SECRET_NEGATIVE));
        }
    }

    // A failed exit status without spawning a real worker.
    #[cfg(windows)]
    fn failed_status() -> std::process::ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }

    #[cfg(unix)]
    fn failed_status() -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }

    #[test]
    fn classification_mapping_is_phase_aware() {
        let status = failed_status();

        // Decode-phase memory exhaustion: InsufficientMemory, no fallback
        // (a CPU re-run of a 2048 SDXL job would take extremely long).
        for sampling_started in [false, true] {
            let (error, fallback) = classification_to_error(
                FailureClassification::OutOfMemory,
                Vulkan,
                &status,
                sampling_started,
            );
            assert_eq!(error.code, ErrorCode::InsufficientMemory);
            assert!(!fallback, "OOM must never fall back (sampling={sampling_started})");
        }

        // Pre-sampling backend-init on Vulkan: start failure, CPU fallback.
        let (error, fallback) = classification_to_error(
            FailureClassification::BackendInitFailed,
            Vulkan,
            &status,
            false,
        );
        assert_eq!(error.code, ErrorCode::RuntimeFailedToStart);
        assert!(fallback);

        // The same backend markers after sampling began (decode): a
        // generation failure, never a start failure, never a fallback.
        let (error, fallback) = classification_to_error(
            FailureClassification::BackendInitFailed,
            Vulkan,
            &status,
            true,
        );
        assert_eq!(error.code, ErrorCode::GenerationFailed);
        assert!(!fallback);

        // Backend-init on CPU pre-sampling: start failure, nothing to fall
        // back to.
        let (error, fallback) = classification_to_error(
            FailureClassification::BackendInitFailed,
            Cpu,
            &status,
            false,
        );
        assert_eq!(error.code, ErrorCode::RuntimeFailedToStart);
        assert!(!fallback);

        // Unknown stays phase-split as before.
        let (error, _) = classification_to_error(
            FailureClassification::Unknown,
            Vulkan,
            &status,
            true,
        );
        assert_eq!(error.code, ErrorCode::GenerationFailed);
        let (error, _) = classification_to_error(
            FailureClassification::Unknown,
            Vulkan,
            &status,
            false,
        );
        assert_eq!(error.code, ErrorCode::UnknownRuntimeError);
    }

    #[test]
    fn classification_detail_never_echoes_stderr() {
        // The prompt-free detail is a fixed template (variant, status,
        // classification name, phase flag) — never raw worker text.
        let (error, _) = classification_to_error(
            classify_stderr(DECODE_OOM_LINE),
            Vulkan,
            &failed_status(),
            true,
        );
        assert_eq!(error.code, ErrorCode::InsufficientMemory);
        let detail = error.detail.expect("detail present");
        assert!(detail.contains("classification=OutOfMemory"));
        assert!(!detail.contains(SECRET_PROMPT));
        assert!(!detail.contains("ggml_vk_create_buffer"));
        assert!(!detail.contains("No suitable memory type"));
    }

    #[tokio::test]
    async fn decode_oom_failure_never_retries_on_cpu() {
        // Fake-harness version of Item 18: the Vulkan attempt fails in
        // decode with the verified OOM marker, sampling already started.
        // The CPU variant must not be attempted.
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let outcome: Result<ImageRuntimeVariant, AppError> =
            run_attempts(vec![Vulkan, Cpu], |variant| {
                let recorded = recorded.clone();
                async move {
                    recorded.lock().unwrap().push(variant);
                    let classification = classify_stderr(DECODE_OOM_LINE);
                    let (error, fallback) = classification_to_error(
                        classification,
                        variant,
                        &failed_status(),
                        true,
                    );
                    VariantAttempt::Failed { error, fallback }
                }
            })
            .await;
        assert_eq!(outcome.unwrap_err().code, ErrorCode::InsufficientMemory);
        assert_eq!(*calls.lock().unwrap(), vec![Vulkan]);
    }

    // -- Validation ---------------------------------------------------------

    #[test]
    fn validation_accepts_in_range_request() {
        validate_request(&valid_request()).unwrap();
    }

    #[test]
    fn validation_rejects_out_of_range_fields() {
        let mut req = valid_request();
        req.width = 500; // not a multiple of 8
        let err = validate_request(&req).unwrap_err();
        assert!(
            err.detail.unwrap().contains("width"),
            "detail names the field"
        );

        let mut req = valid_request();
        req.height = 4096; // above MAX_DIMENSION
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.height = 32; // below MIN_DIMENSION
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.steps = 0;
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.steps = MAX_STEPS + 1;
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.cfg_scale = f64::NAN;
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.cfg_scale = MAX_CFG_SCALE + 1.0;
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.seed = Some(-1);
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.seed = Some(MAX_SEED + 1);
        assert!(validate_request(&req).is_err());

        let mut req = valid_request();
        req.sampler = Some("not-a-sampler".to_string());
        assert!(validate_request(&req).is_err());
    }

    #[test]
    fn validation_rejects_blank_prompt_without_echoing_it() {
        let mut req = valid_request();
        req.prompt = "   ".to_string();
        let err = validate_request(&req).unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(!format!("{err}").contains(SECRET_PROMPT));
    }

    // -- Argv construction --------------------------------------------------

    #[test]
    fn argv_keeps_prompts_out_and_disables_metadata() {
        let prompt_file = PathBuf::from(r"C:\temp\omnira-image-prompt-x\prompt.txt");
        let negative_file = PathBuf::from(r"C:\temp\omnira-image-prompt-x\negative.txt");
        let req = valid_request();
        let args = build_sd_args(
            &req.model_path,
            &prompt_file,
            Some(&negative_file),
            req.width,
            req.height,
            req.steps,
            req.cfg_scale,
            req.seed.unwrap(),
            req.sampler.as_deref(),
            &req.output_path,
        );
        let joined = args.join(" ");
        assert!(!joined.contains(SECRET_PROMPT), "prompt leaked into argv");
        assert!(!joined.contains(SECRET_NEGATIVE));
        assert!(joined.contains("--prompt-file"));
        assert!(joined.contains("--negative-prompt-file"));
        assert!(joined.contains("--disable-image-metadata"));
        assert!(joined.contains("--model"));
        assert!(joined.contains("--sampling-method euler_a"));
        assert!(joined.contains("--seed 42"));
        assert!(!args.iter().any(|a| a == "-p" || a == "--prompt"));
    }

    #[test]
    fn argv_omits_optional_flags_when_absent() {
        let args = build_sd_args(
            Path::new(r"C:\m.safetensors"),
            Path::new(r"C:\t\prompt.txt"),
            None,
            512,
            512,
            20,
            7.0,
            42,
            None,
            Path::new(r"C:\t\out.png"),
        );
        let joined = args.join(" ");
        assert!(!joined.contains("--negative-prompt-file"));
        assert!(!joined.contains("--sampling-method"));
    }

    // -- Candidate paths ------------------------------------------------------

    #[test]
    fn gitkeep_only_sd_slot_is_not_an_installed_runtime() {
        let root =
            std::env::temp_dir().join(format!("omnira-sd-slot-probe-{}", uuid::Uuid::new_v4()));
        for variant in [Vulkan, Cpu] {
            let dir = root.join("runtimes").join(variant_dir_name(variant));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".gitkeep"), "").unwrap();
        }
        for variant in [Vulkan, Cpu] {
            let candidates = sd_binary_candidates(Some(&root), variant);
            assert!(
                candidates
                    .iter()
                    .all(|p| p.file_name().map(|n| n == "sd-cli.exe").unwrap_or(false)),
                "{variant:?} candidates must be exe paths, never the directory"
            );
            assert_eq!(
                candidates[0],
                root.join("runtimes")
                    .join(variant_dir_name(variant))
                    .join("sd-cli.exe")
            );
            assert!(
                !candidates[0].is_file(),
                "{variant:?} with only .gitkeep must not count as installed"
            );
            // Resolution past the bundled candidate depends on whether this
            // machine has fetched dev binaries, so only the bundled slot
            // (candidates[0], under the test root) is asserted here.
        }
        // Creating the exe flips the bundled candidate to installed.
        let exe = root.join("runtimes").join("sd-vulkan").join("sd-cli.exe");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(resolve_sd_binary(Some(&root), Vulkan).unwrap(), exe);
        std::fs::remove_dir_all(&root).unwrap();
    }

    // -- Prompt-file cleanup (RAII on every exit path) -----------------------

    #[test]
    fn prompt_files_deleted_after_success_scope() {
        let guard = PromptFileGuard::create(SECRET_PROMPT, Some(SECRET_NEGATIVE)).unwrap();
        let dir = guard.dir.clone();
        assert!(guard.prompt_path.is_file());
        assert_eq!(
            std::fs::read_to_string(&guard.prompt_path).unwrap(),
            SECRET_PROMPT
        );
        assert!(guard.negative_path().unwrap().is_file());
        drop(guard);
        assert!(!dir.exists(), "prompt dir must be gone after success");
    }

    #[test]
    fn prompt_files_deleted_after_failure_scope() {
        let dir = {
            let guard = PromptFileGuard::create(SECRET_PROMPT, None).unwrap();
            let dir = guard.dir.clone();
            assert!(guard.negative_path().is_none());
            // Simulated failure return path: guard still drops here.
            dir
        };
        assert!(!dir.exists(), "prompt dir must be gone after failure");
    }

    #[test]
    fn prompt_files_deleted_after_cancel_scope() {
        let cancel = ImageJobCancel::default();
        let dir = {
            let guard = PromptFileGuard::create(SECRET_PROMPT, Some(SECRET_NEGATIVE)).unwrap();
            let dir = guard.dir.clone();
            cancel.cancel();
            assert!(cancel.is_cancelled());
            dir
        };
        assert!(!dir.exists(), "prompt dir must be gone after cancel");
    }

    // -- Debug redaction ------------------------------------------------------

    #[test]
    fn request_debug_redacts_prompt_fields() {
        let debug = format!("{:?}", valid_request());
        assert!(!debug.contains(SECRET_PROMPT), "prompt leaked via Debug");
        assert!(!debug.contains(SECRET_NEGATIVE));
        assert!(debug.contains("<redacted>"));
    }

    // -- Fallback loop (mocked outcomes) --------------------------------------

    #[tokio::test]
    async fn fallback_vulkan_ok_never_touches_cpu() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let outcome: Result<ImageRuntimeVariant, AppError> =
            run_attempts(vec![Vulkan, Cpu], |variant| {
                let recorded = recorded.clone();
                async move {
                    recorded.lock().unwrap().push(variant);
                    match variant {
                        Vulkan => VariantAttempt::Success(Vulkan),
                        Cpu => panic!("CPU must not be attempted after Vulkan success"),
                    }
                }
            })
            .await;
        assert_eq!(outcome.unwrap(), Vulkan);
        assert_eq!(*calls.lock().unwrap(), vec![Vulkan]);
    }

    #[tokio::test]
    async fn fallback_vulkan_failure_retries_cpu() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let outcome: Result<ImageRuntimeVariant, AppError> =
            run_attempts(vec![Vulkan, Cpu], |variant| {
                let recorded = recorded.clone();
                async move {
                    recorded.lock().unwrap().push(variant);
                    match variant {
                        Vulkan => VariantAttempt::Failed {
                            error: AppError::new_for_image(
                                ErrorCode::RuntimeFailedToStart,
                                Some("no Vulkan device".into()),
                            ),
                            fallback: true,
                        },
                        Cpu => VariantAttempt::Success(Cpu),
                    }
                }
            })
            .await;
        assert_eq!(outcome.unwrap(), Cpu);
        assert_eq!(*calls.lock().unwrap(), vec![Vulkan, Cpu]);
    }

    #[tokio::test]
    async fn fallback_both_variants_failing_returns_first_error() {
        let outcome: Result<ImageRuntimeVariant, AppError> =
            run_attempts(vec![Vulkan, Cpu], |variant| async move {
                VariantAttempt::Failed {
                    error: AppError::new_for_image(
                        ErrorCode::RuntimeFailedToStart,
                        Some(format!("{variant:?} failed")),
                    ),
                    fallback: true,
                }
            })
            .await;
        assert_eq!(
            outcome.unwrap_err().detail.as_deref(),
            Some("Vulkan failed")
        );
    }

    #[tokio::test]
    async fn fallback_non_fallback_error_stops_immediately() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let outcome: Result<ImageRuntimeVariant, AppError> =
            run_attempts(vec![Vulkan, Cpu], move |variant| {
                let recorded = recorded.clone();
                async move {
                    recorded.lock().unwrap().push(variant);
                    VariantAttempt::Failed {
                        error: AppError::new_for_image(ErrorCode::ModelLoadFailed, Some("bad model".into())),
                        fallback: false,
                    }
                }
            })
            .await;
        assert_eq!(outcome.unwrap_err().code, ErrorCode::ModelLoadFailed);
        assert_eq!(*calls.lock().unwrap(), vec![Vulkan]);
    }

    #[tokio::test]
    async fn fallback_cancelled_stops_without_trying_cpu() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let outcome: Result<ImageRuntimeVariant, AppError> =
            run_attempts(vec![Vulkan, Cpu], move |variant| {
                let recorded = recorded.clone();
                async move {
                    recorded.lock().unwrap().push(variant);
                    VariantAttempt::Cancelled
                }
            })
            .await;
        assert_eq!(outcome.unwrap_err().code, ErrorCode::GenerationCancelled);
        assert_eq!(*calls.lock().unwrap(), vec![Vulkan]);
    }

    #[test]
    fn selection_order_prefers_recorded_variant() {
        assert_eq!(image_variant_selection_order(Some(Cpu)), vec![Cpu, Vulkan]);
        assert_eq!(
            image_variant_selection_order(Some(Vulkan)),
            vec![Vulkan, Cpu]
        );
        assert_eq!(image_variant_selection_order(None), vec![Vulkan, Cpu]);
    }
}
