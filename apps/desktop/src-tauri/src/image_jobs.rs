//! Phase 7 Step 5: image job manager behind the IPC commands.
//!
//! The manager owns the one-active-job rule, the per-session variant-probe
//! cache, and the `image-job:{job_id}` event contract from
//! [docs/image-provider.md] section 9. Nothing here is reachable from the
//! webview except through the typed commands in `commands.rs`, and the
//! worker (`sd-cli`) is only ever reached through `image_runtime::run_job`:
//! the webview never talks to it (no socket, port, or key exists in per-job
//! mode, ADR 0002 D3/D4).
//!
//! Supervisor-to-IPC mapping: `Loading` -> `loading`, `Sampling` ->
//! `progress`. The supervisor's `Decoding`, `Saved`, and `Complete` events
//! have no contract kind and are dropped; `completed` is emitted only after
//! `finalize_staged_image` has written the stripped PNG and the `images`
//! row, so a `completed` event can never precede a readable image.
//!
//! Exactly-one-terminal: every job carries a RAII terminal guard. Normal
//! paths finish through it; if the job task panics or is aborted first,
//! the guard's `drop` emits exactly one `failed` event. The guard clears
//! the active slot before emitting, so a listener reacting to the terminal
//! event may immediately start the next job. Staging is removed on every
//! path (success via finalize, failure/cancel explicitly, panic via the
//! final `remove_job_staging_dir` in `finalize_staged_image`'s callers'
//! error paths and the abort drop below).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::task::JoinHandle;

use crate::errors::{AppError, ErrorCode};
use crate::image_runtime::{
    run_job, ImageGenerateRequest as SupervisorRequest, ImageJobCancel, ImageJobEvent,
    ImageJobOutcome,
};
use crate::image_storage::{
    create_image_job_staging_dir, image_job_staging_dir, resolve_image_file_path, NewImageRecord,
};
use crate::logging;
use crate::storage::{new_id, Storage};
use crate::types::{
    ImageArchitecture, ImageGenerateIpcRequest, ImageJobIpcEvent, ImageModelEntry,
    ImageModelStatus, ImageRuntimeStatus, ImageRuntimeVariant,
};

/// Ceiling for `image_read`, checked from file metadata *before* any bytes
/// are read. Generated PNGs are a few MiB (2048x2048 RGBA noise is ~17 MiB
/// uncompressed, less as PNG); 32 MiB is generous headroom while keeping a
/// hostile/corrupt file from being loaded whole into the webview as a
/// data URL.
pub const MAX_IMAGE_READ_BYTES: u64 = 32 << 20;

/// Bound for joining the active job task during app shutdown. The
/// window-event handler runs `shutdown()` under `block_on` on the UI
/// thread, so this is the documented worst-case UI-thread wait for the
/// image side (the supervisor's own cancel-confirm is 2s; a runner that
/// ignores its cancel token is aborted at this bound, and the Job
/// Object remains the backstop for the worker process itself).
pub const SHUTDOWN_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Step 6 per-architecture dimension rule (docs/image-provider.md
/// section 4): widths/heights are multiples of 64, bounded by the
/// general supervisor range below. The contract documents no narrower
/// numeric min/max per architecture -- only the multiples-of-64 rule and
/// the per-architecture defaults (`architecture_dimension_bounds`) -- so
/// the general range is retained for every v1 architecture rather than
/// inventing tighter limits.
pub const ARCHITECTURE_DIMENSION_MULTIPLE: u32 = 64;

/// Dimension bounds for one v1 architecture (Step 6, section 4). The
/// min/max are the supervisor's general range for every architecture;
/// only the default differs (512 for SD 1.x/2.x, 1024 for SDXL).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchitectureDimensionBounds {
    pub min_dimension: u32,
    pub max_dimension: u32,
    pub dimension_multiple: u32,
    pub default_dimension: u32,
}

pub fn architecture_dimension_bounds(
    architecture: ImageArchitecture,
) -> ArchitectureDimensionBounds {
    match architecture {
        ImageArchitecture::Sd1 => ArchitectureDimensionBounds {
            min_dimension: crate::image_runtime::MIN_DIMENSION,
            max_dimension: crate::image_runtime::MAX_DIMENSION,
            dimension_multiple: ARCHITECTURE_DIMENSION_MULTIPLE,
            default_dimension: 512,
        },
        ImageArchitecture::Sd2 => ArchitectureDimensionBounds {
            min_dimension: crate::image_runtime::MIN_DIMENSION,
            max_dimension: crate::image_runtime::MAX_DIMENSION,
            dimension_multiple: ARCHITECTURE_DIMENSION_MULTIPLE,
            default_dimension: 512,
        },
        ImageArchitecture::Sdxl => ArchitectureDimensionBounds {
            min_dimension: crate::image_runtime::MIN_DIMENSION,
            max_dimension: crate::image_runtime::MAX_DIMENSION,
            dimension_multiple: ARCHITECTURE_DIMENSION_MULTIPLE,
            default_dimension: 1024,
        },
    }
}

/// Reject a width/height outside the Step 6 per-architecture bounds.
/// Pure and prompt-free (the detail names only the field, value, and
/// architecture), so it can run before the slot claim, staging creation,
/// any spawn, and any event emission.
pub fn validate_dimensions_for_architecture(
    architecture: ImageArchitecture,
    width: u32,
    height: u32,
) -> Result<(), AppError> {
    let bounds = architecture_dimension_bounds(architecture);
    for (name, value) in [("width", width), ("height", height)] {
        if value < bounds.min_dimension || value > bounds.max_dimension {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some(format!(
                    "invalid generate request: {name}={value} outside {}..={} for architecture {}",
                    bounds.min_dimension,
                    bounds.max_dimension,
                    architecture.as_db_str()
                )),
            ));
        }
        if value % bounds.dimension_multiple != 0 {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some(format!(
                    "invalid generate request: {name}={value} is not a multiple of {} for architecture {}",
                    bounds.dimension_multiple,
                    architecture.as_db_str()
                )),
            ));
        }
    }
    Ok(())
}

/// Resolve a registry model for generation, mapping its read-time sniff
/// status onto the section 5 codes. Shared by the pre-claim peek and the
/// under-claim preparation in `start` so both enforce identical rules.
fn resolve_usable_image_model(
    storage: &Storage,
    model_id: &str,
) -> Result<ImageModelEntry, AppError> {
    let model = storage.get_image_model(model_id)?.ok_or_else(|| {
        AppError::new_for_image(
            ErrorCode::ModelFileMissing,
            Some("unknown image model id".into()),
        )
    })?;
    match model.status {
        ImageModelStatus::Ok => Ok(model),
        ImageModelStatus::Missing => Err(AppError::new_for_image(
            ErrorCode::ModelFileMissing,
            Some("image model file is missing".into()),
        )),
        ImageModelStatus::Invalid => Err(AppError::new_for_image(
            ErrorCode::ModelFormatInvalid,
            Some("image model file is invalid".into()),
        )),
        ImageModelStatus::Unsupported => Err(AppError::new_for_image(
            ErrorCode::ImageModelUnsupported,
            Some("image model architecture is unsupported".into()),
        )),
    }
}

/// Sink for IPC job events (the Tauri `app.emit` in production, a capture
/// vector in tests).
pub type ImageEventSink = Arc<dyn Fn(ImageJobIpcEvent) + Send + Sync>;
/// Builds the per-job sink once the job id is known (channel name).
pub type ImageSinkFactory = Arc<dyn Fn(String) -> ImageEventSink + Send + Sync>;

/// One variant-probe attempt (`image_runtime::probe_variant` in prod).
pub type ProbeFuture = Pin<Box<dyn Future<Output = Result<ImageRuntimeVariant, AppError>> + Send>>;
pub type ProbeFn = Arc<dyn Fn() -> ProbeFuture + Send + Sync>;

/// Everything one job run needs from the supervisor seam. Production wraps
/// `image_runtime::run_job`; tests inject fake outcomes (Step 3 style).
pub struct RunCtx {
    pub request: SupervisorRequest,
    pub cancel: ImageJobCancel,
    pub on_event: Arc<dyn Fn(ImageJobEvent) + Send + Sync>,
}
pub type RunFuture = Pin<Box<dyn Future<Output = Result<ImageJobOutcome, AppError>> + Send>>;
pub type RunnerFn = Arc<dyn Fn(RunCtx) -> RunFuture + Send + Sync>;

/// Dependencies shared by every job a manager starts.
#[derive(Clone)]
pub struct JobDeps {
    pub storage: Arc<Storage>,
    pub images_dir: PathBuf,
    pub staging_root: PathBuf,
    pub probe: ProbeFn,
    pub runner: RunnerFn,
}

/// Production runner: the real `sd-cli` supervisor.
pub fn production_runner(resource_dir: Option<PathBuf>) -> RunnerFn {
    Arc::new(move |ctx: RunCtx| {
        let resource_dir = resource_dir.clone();
        Box::pin(async move {
            run_job(resource_dir, &ctx.request, &ctx.cancel, ctx.on_event).await
        })
    })
}

/// Map one supervisor event onto the section 9 IPC event. `Decoding`,
/// `Saved`, and `Complete` deliberately map to `None` (dropped): the
/// contract has no encoding kind, and `completed` waits for finalize.
pub fn map_supervisor_event(event: &ImageJobEvent) -> Option<ImageJobIpcEvent> {
    match event {
        ImageJobEvent::Loading => Some(ImageJobIpcEvent::Loading),
        ImageJobEvent::Sampling { step, total, .. } => Some(ImageJobIpcEvent::Progress {
            step: *step,
            total: *total,
        }),
        ImageJobEvent::Decoding | ImageJobEvent::Saved | ImageJobEvent::Complete => None,
    }
}

fn variant_db_str(variant: ImageRuntimeVariant) -> &'static str {
    match variant {
        ImageRuntimeVariant::Vulkan => "vulkan",
        ImageRuntimeVariant::Cpu => "cpu",
    }
}

struct ActiveJob {
    job_id: String,
    model_id: String,
    cancel: ImageJobCancel,
    handle: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Inner {
    reconciled: bool,
    active: Option<ActiveJob>,
    /// Every job id ever claimed this session, including finished jobs.
    /// A finished id's `image-job:{id}` stream already carried its one
    /// terminal, so the id is burned for the rest of the session: reusing
    /// it would attach a new job to a stream a stale listener may still
    /// hold, and a delayed cancel for the old job would cancel the new
    /// one. Ids are inserted at claim time, so the active job's id is
    /// covered too.
    used_job_ids: std::collections::HashSet<String>,
    /// Set by `shutdown()`: new claims reject, and a `start()` still in
    /// its pre-spawn prep must not spawn into a tearing-down app.
    shutdown_requested: bool,
    probed_variant: Option<ImageRuntimeVariant>,
    last_probe_error: Option<AppError>,
}

/// Owns image-job state for one app session. Cheap to clone (shared inner
/// state); held in `AppState`.
#[derive(Clone)]
pub struct ImageJobManager {
    inner: Arc<Mutex<Inner>>,
    probe_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Default for ImageJobManager {
    fn default() -> Self {
        Self::new(false)
    }
}

impl ImageJobManager {
    /// `reconciled` is true only after startup reconciliation has run (see
    /// `lib.rs`: it runs synchronously before the builder exists, so in
    /// production every command is served already-reconciled).
    pub fn new(reconciled: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                reconciled,
                ..Inner::default()
            })),
            probe_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn mark_reconciled(&self) {
        self.lock().reconciled = true;
    }

    pub fn ensure_reconciled(&self) -> Result<(), AppError> {
        if self.lock().reconciled {
            Ok(())
        } else {
            Err(AppError::new_for_image(
                ErrorCode::BackendUnavailable,
                Some("image storage reconciliation has not completed".into()),
            ))
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn is_active(&self) -> bool {
        self.lock().active.is_some()
    }

    /// Instantly-rejecting claim used by `start`. Returns the job cancel
    /// token when the slot was taken.
    fn claim(&self, job_id: &str, model_id: &str) -> Result<ImageJobCancel, AppError> {
        let mut inner = self.lock();
        if !inner.reconciled {
            return Err(AppError::new_for_image(
                ErrorCode::BackendUnavailable,
                Some("image storage reconciliation has not completed".into()),
            ));
        }
        if inner.shutdown_requested {
            return Err(AppError::new_for_image(
                ErrorCode::BackendUnavailable,
                Some("image job manager is shutting down".into()),
            ));
        }
        if inner.used_job_ids.contains(job_id) {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("image job id already in use".into()),
            ));
        }
        if inner.active.is_some() {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("an image job is already active".into()),
            ));
        }
        inner.used_job_ids.insert(job_id.to_string());
        let cancel = ImageJobCancel::default();
        inner.active = Some(ActiveJob {
            job_id: job_id.to_string(),
            model_id: model_id.to_string(),
            cancel: cancel.clone(),
            handle: None,
        });
        Ok(cancel)
    }

    /// Read-only mirror of `claim`'s shutdown/used/active checks (same
    /// messages, same order after the reconciled check). Lets `start`
    /// run the variant probe, model resolution, and Step 6 bounds
    /// validation *before* taking the slot, preserving the established
    /// rejection precedence (active/shutdown, then probe, then model)
    /// while guaranteeing a bounds rejection never claims, stages, spawns,
    /// or emits. `claim` re-checks under the lock, closing the race.
    fn ensure_claim_eligible(&self, job_id: &str) -> Result<(), AppError> {
        let inner = self.lock();
        if inner.shutdown_requested {
            return Err(AppError::new_for_image(
                ErrorCode::BackendUnavailable,
                Some("image job manager is shutting down".into()),
            ));
        }
        if inner.used_job_ids.contains(job_id) {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("image job id already in use".into()),
            ));
        }
        if inner.active.is_some() {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("an image job is already active".into()),
            ));
        }
        Ok(())
    }

    /// Cross-namespace collision gate, run before the slot claim: the id
    /// must not name a job already used this session (active or finished),
    /// a staging entry already on disk under `images\.staging\<job_id>`,
    /// or an existing `images` row id. All three are read-only checks: a
    /// rejection here creates/removes nothing, emits nothing, spawns
    /// nothing, and leaves the active slot (and any existing staging
    /// directory) exactly as it was. `claim` re-checks the session set
    /// under the lock, closing the race between two concurrent starts.
    fn ensure_job_id_available(&self, deps: &JobDeps, job_id: &str) -> Result<(), AppError> {
        self.ensure_reconciled()?;
        {
            let inner = self.lock();
            if inner.used_job_ids.contains(job_id)
                || matches!(&inner.active, Some(a) if a.job_id == job_id)
            {
                return Err(AppError::new_for_image(
                    ErrorCode::GenerationFailed,
                    Some("image job id already in use".into()),
                ));
            }
        }
        let staging_dir = image_job_staging_dir(&deps.staging_root, job_id)?;
        if std::fs::symlink_metadata(&staging_dir).is_ok() {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("image job id already in use".into()),
            ));
        }
        if deps.storage.get_image(job_id, &deps.images_dir)?.is_some() {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("image job id already in use".into()),
            ));
        }
        Ok(())
    }

    fn release_claim(&self, job_id: &str) {
        self.clear_active(job_id);
    }

    fn clear_active(&self, job_id: &str) {
        let mut inner = self.lock();
        if matches!(&inner.active, Some(a) if a.job_id == job_id) {
            inner.active = None;
        }
    }

    fn invalidate_variant(&self, error: AppError) {
        let mut inner = self.lock();
        inner.probed_variant = None;
        inner.last_probe_error = Some(error);
    }

    fn note_variant_ok(&self, variant: ImageRuntimeVariant) {
        let mut inner = self.lock();
        inner.probed_variant = Some(variant);
        inner.last_probe_error = None;
    }

    /// Probe once per session; the successful variant is cached. Failures
    /// are not cached as success (the next caller re-probes), and a job
    /// that fails on the variant invalidates the cache (see
    /// `invalidate_variant`), so the next job re-probes.
    async fn ensure_variant(&self, probe: &ProbeFn) -> Result<ImageRuntimeVariant, AppError> {
        if let Some(variant) = self.lock().probed_variant {
            return Ok(variant);
        }
        let _gate = self.probe_lock.lock().await;
        if let Some(variant) = self.lock().probed_variant {
            return Ok(variant);
        }
        match probe().await {
            Ok(variant) => {
                self.note_variant_ok(variant);
                Ok(variant)
            }
            Err(e) => {
                self.lock().last_probe_error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// `image_runtime_status`: variant reporting lives here and nowhere
    /// else. Probes (once, cached) so Diagnostics can show the variant
    /// before the first job; a failed probe reports `available = false`
    /// with the normalized error instead of failing the command. An
    /// unreconciled manager (startup reconciliation failed) likewise
    /// answers Ok with `storage_reconciled = false` and a
    /// `BackendUnavailable` last error -- distinct from the
    /// reconciled-but-no-runtime shape -- and never probes.
    pub async fn status(&self, probe: &ProbeFn) -> Result<ImageRuntimeStatus, AppError> {
        if !self.lock().reconciled {
            let error = AppError::new_for_image(
                ErrorCode::BackendUnavailable,
                Some("image storage reconciliation has not completed".into()),
            );
            return Ok(ImageRuntimeStatus {
                storage_reconciled: false,
                available: false,
                variant: None,
                fallback_reason: error.detail.clone(),
                last_error: Some(error),
            });
        }
        match self.ensure_variant(probe).await {
            Ok(variant) => Ok(ImageRuntimeStatus {
                storage_reconciled: true,
                available: true,
                variant: Some(variant),
                fallback_reason: None,
                last_error: None,
            }),
            Err(e) => Ok(ImageRuntimeStatus {
                storage_reconciled: true,
                available: false,
                variant: None,
                fallback_reason: e.detail.clone(),
                last_error: Some(e),
            }),
        }
    }

    /// Last known status for diagnostics snapshots. Never probes: the
    /// Diagnostics screen polls snapshots, and failed probes are not
    /// cached, so probing here would spawn `sd-cli` on every poll. A
    /// runtime nobody has checked yet reads as `available = false` with
    /// no `last_error`.
    pub fn cached_status(&self) -> ImageRuntimeStatus {
        let (storage_reconciled, variant, probe_error) = {
            let inner = self.lock();
            (
                inner.reconciled,
                inner.probed_variant,
                inner.last_probe_error.clone(),
            )
        };
        let last_error = self.ensure_reconciled().err().or(probe_error);
        ImageRuntimeStatus {
            storage_reconciled,
            available: variant.is_some(),
            variant,
            fallback_reason: last_error.as_ref().and_then(|e| e.detail.clone()),
            last_error,
        }
    }

    /// Validate, spawn, and return the job id immediately. Rejections
    /// (active job, runtime unavailable, unknown/missing/unsupported
    /// model, invalid request, Step 6 per-architecture dimension bounds)
    /// return a typed error, spawn nothing, and emit no events; the
    /// active slot is released on every such path, and bounds validation
    /// runs before the slot is ever claimed.
    pub async fn start(
        &self,
        deps: JobDeps,
        request: ImageGenerateIpcRequest,
        sink_factory: ImageSinkFactory,
    ) -> Result<String, AppError> {
        let job_id = match &request.job_id {
            Some(id) => {
                let parsed = uuid::Uuid::parse_str(id).map_err(|_| {
                    AppError::new_for_image(
                        ErrorCode::GenerationFailed,
                        Some("invalid image job id".into()),
                    )
                })?;
                if parsed.to_string() != *id {
                    return Err(AppError::new_for_image(
                        ErrorCode::GenerationFailed,
                        Some("invalid image job id".into()),
                    ));
                }
                id.clone()
            }
            None => new_id(),
        };

        // Colliding ids (session-used, existing staging entry, existing
        // image row) reject here, before the claim, any spawn, any
        // staging creation, and before the sink factory exists.
        self.ensure_job_id_available(&deps, &job_id)?;

        // Step 6 pre-claim validation: claim eligibility (shutdown/
        // used/active, mirrored read-only), then model resolution, then
        // the per-architecture dimension bounds. A rejection here has
        // not claimed the slot, created staging, spawned anything, or
        // emitted any event. The peek is purely synchronous reads, so
        // the window where a concurrent shutdown cannot yet see this
        // start is bounded by one DB read -- and `claim` re-checks the
        // shutdown flag, so no spawn can slip into a tearing-down app.
        // The runtime probe gate stays under the claim below (Step 5
        // shutdown semantics unchanged); two concurrent starts may both
        // pass this peek, after which the real claim admits exactly one.
        self.ensure_claim_eligible(&job_id)?;
        let peek_model = resolve_usable_image_model(&deps.storage, &request.model_id)?;
        validate_dimensions_for_architecture(
            peek_model.architecture,
            request.width,
            request.height,
        )?;

        let cancel = self.claim(&job_id, &request.model_id)?;

        // Everything up to the spawn runs under the claim; any rejection
        // releases it so no half-started job can strand the slot.
        let prepared = async {
            // Runtime gate: no variant probed OK this session -> reject
            // with the probe's RuntimeMissing/RuntimeFailedToStart.
            self.ensure_variant(&deps.probe).await?;

            // Re-resolve under the claim (the peek was read-only) beside
            // the per-architecture bounds re-check, so the values used at
            // spawn time are the ones that were validated.
            let model = resolve_usable_image_model(&deps.storage, &request.model_id)?;
            validate_dimensions_for_architecture(
                model.architecture,
                request.width,
                request.height,
            )?;

            let staging_dir = image_job_staging_dir(&deps.staging_root, &job_id)?;
            let supervisor_request = SupervisorRequest {
                model_path: PathBuf::from(&model.path),
                prompt: request.prompt.clone(),
                negative_prompt: request.negative_prompt.clone(),
                width: request.width,
                height: request.height,
                steps: request.steps,
                cfg_scale: request.cfg_scale,
                seed: request.seed,
                sampler: request.sampler.clone(),
                output_path: staging_dir.join("output.png"),
            };
            crate::image_runtime::validate_request(&supervisor_request)?;
            let staging_dir = create_image_job_staging_dir(&deps.staging_root, &job_id)?;
            let supervisor_request = SupervisorRequest {
                output_path: staging_dir.join("output.png"),
                ..supervisor_request
            };
            Ok::<_, AppError>((model.id, staging_dir, supervisor_request))
        }
        .await;

        let (model_id, _staging_dir, supervisor_request) = match prepared {
            Ok(v) => v,
            Err(e) => {
                self.release_claim(&job_id);
                // A staging directory created before a later failure in
                // this block (none today past creation) would be swept by
                // startup reconciliation; validation runs before creation.
                return Err(e);
            }
        };

        // Shutdown during prep (slot claimed, handle not yet stored):
        // refuse the spawn instead of starting a worker into a
        // tearing-down app. This job's staging was created by prep
        // above and is ours alone (the claim is exclusive), so removing
        // it here cannot touch another job's staging. No sink/event
        // exists yet, matching every other pre-spawn rejection.
        if self.lock().shutdown_requested {
            remove_staging_dir(&deps.staging_root, &job_id);
            self.release_claim(&job_id);
            return Err(AppError::new_for_image(
                ErrorCode::GenerationCancelled,
                Some("image job manager is shutting down".into()),
            ));
        }

        let sink = sink_factory(job_id.clone());
        // Guards are constructed synchronously here, before the spawn: an
        // abort before the task's first poll drops the unstarted future,
        // and the guards must already exist for the terminal/staging
        // cleanup to run exactly once.
        let guard = TerminalGuard::new(self.clone(), job_id.clone(), sink.clone());
        let staging_cleanup = StagingCleanup {
            staging_root: deps.staging_root.clone(),
            job_id: job_id.clone(),
        };
        let exec = ExecutingJob {
            job_id: job_id.clone(),
            model_id,
            prompt: request.prompt.clone(),
            negative_prompt: request.negative_prompt.clone(),
            width: request.width,
            height: request.height,
            steps: request.steps,
            cfg_scale: request.cfg_scale,
            sampler: request.sampler.clone(),
            supervisor_request,
        };
        let handle = tokio::spawn(execute_job(
            self.clone(),
            deps,
            exec,
            cancel,
            sink,
            guard,
            staging_cleanup,
        ));
        {
            let mut inner = self.lock();
            if matches!(&inner.active, Some(a) if a.job_id == job_id) {
                if let Some(active) = inner.active.as_mut() {
                    active.handle = Some(handle);
                }
            }
        }
        Ok(job_id)
    }

    /// Idempotent: cancelling an unknown or already-finished job is a
    /// no-op success.
    pub fn cancel(&self, job_id: &str) {
        let inner = self.lock();
        if matches!(&inner.active, Some(a) if a.job_id == job_id) {
            if let Some(active) = inner.active.as_ref() {
                active.cancel.cancel();
            }
        }
    }

    /// Cancel the active job when it uses `model_id` (the
    /// `remove_image_model` seam). Returns whether a job was cancelled.
    pub fn cancel_active_for_model(&self, model_id: &str) -> bool {
        let inner = self.lock();
        match inner.active.as_ref() {
            Some(active) if active.model_id == model_id => {
                active.cancel.cancel();
                true
            }
            _ => false,
        }
    }

    /// App shutdown: flag the manager, cancel the active job, and
    /// confirm its task (and thus the supervised worker, which `run_job`
    /// reaps before returning) is gone -- bounded by
    /// `SHUTDOWN_JOIN_TIMEOUT`, then abort (the terminal guard emits
    /// exactly one `failed` and clears the slot on abort). The Job
    /// Object remains the backstop if this times out.
    ///
    /// A job still in pre-spawn prep has no handle yet: polling (lock
    /// released between polls, never held across an await) waits for
    /// either its handle to appear, the slot to clear at the pre-spawn
    /// shutdown check in `start`, or the deadline. Called from the
    /// window-event handler under `block_on`, so total time here is the
    /// UI-thread bound its caller documents.
    pub async fn shutdown(&self) {
        let target: Option<String> = {
            let mut inner = self.lock();
            inner.shutdown_requested = true;
            match inner.active.as_ref() {
                Some(active) => Some(active.job_id.clone()),
                None => None,
            }
        };
        let Some(target) = target else {
            return;
        };
        {
            let inner = self.lock();
            if matches!(&inner.active, Some(a) if a.job_id == target) {
                if let Some(active) = inner.active.as_ref() {
                    active.cancel.cancel();
                }
            }
        }
        let deadline = tokio::time::Instant::now() + SHUTDOWN_JOIN_TIMEOUT;
        loop {
            let handle = {
                let mut inner = self.lock();
                match inner.active.as_mut() {
                    Some(active) if active.job_id == target => active.handle.take(),
                    _ => None,
                }
            };
            if let Some(mut handle) = handle {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if tokio::time::timeout(remaining, &mut handle).await.is_err() {
                    logging::error("image.job_shutdown_timeout", "code=UnknownRuntimeError");
                    handle.abort();
                    let _ = handle.await;
                }
                break;
            }
            let still_active = {
                let inner = self.lock();
                matches!(&inner.active, Some(a) if a.job_id == target)
            };
            if !still_active {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                logging::error("image.job_shutdown_timeout", "code=UnknownRuntimeError");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

struct ExecutingJob {
    job_id: String,
    model_id: String,
    prompt: String,
    negative_prompt: Option<String>,
    width: u32,
    height: u32,
    steps: u32,
    cfg_scale: f64,
    sampler: Option<String>,
    supervisor_request: SupervisorRequest,
}

/// RAII exactly-one-terminal guard. `finish` (normal paths) and `drop`
/// (panic/abort) race through one atomic swap; the winner clears the
/// active slot, then emits. The slot is cleared *before* emitting so a
/// frontend listener that immediately starts the next job never sees a
/// stale active rejection.
struct TerminalGuard {
    manager: ImageJobManager,
    job_id: String,
    sink: ImageEventSink,
    emitted: Arc<AtomicBool>,
}

impl TerminalGuard {
    fn new(manager: ImageJobManager, job_id: String, sink: ImageEventSink) -> Self {
        Self {
            manager,
            job_id,
            sink,
            emitted: Arc::new(AtomicBool::new(false)),
        }
    }

    fn finish(&self, event: ImageJobIpcEvent) {
        if self.emitted.swap(true, Ordering::SeqCst) {
            return;
        }
        self.manager.clear_active(&self.job_id);
        (self.sink)(event);
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.emitted.swap(true, Ordering::SeqCst) {
            return;
        }
        // Task panicked or was aborted before any terminal path ran.
        logging::error("image.job_aborted", "code=UnknownRuntimeError");
        self.manager.clear_active(&self.job_id);
        (self.sink)(ImageJobIpcEvent::Failed {
            error: AppError::new_for_image(
                ErrorCode::UnknownRuntimeError,
                Some("image job ended unexpectedly".into()),
            ),
        });
    }
}

/// Removes the job staging directory on drop (panic/abort included), so
/// staging is cleaned on every exit path. On normal paths finalize or the
/// explicit cleanup already removed it and this is a no-op.
struct StagingCleanup {
    staging_root: PathBuf,
    job_id: String,
}

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        remove_staging_dir(&self.staging_root, &self.job_id);
    }
}

fn remove_staging_dir(staging_root: &Path, job_id: &str) {
    let Ok(dir) = image_job_staging_dir(staging_root, job_id) else {
        return;
    };
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_dir() && !m.file_type().is_symlink() => {
            let _ = std::fs::remove_dir_all(&dir);
        }
        _ => {}
    }
}

async fn execute_job(
    manager: ImageJobManager,
    deps: JobDeps,
    exec: ExecutingJob,
    cancel: ImageJobCancel,
    sink: ImageEventSink,
    guard: TerminalGuard,
    _staging_cleanup: StagingCleanup,
) {
    (sink)(ImageJobIpcEvent::Queued);

    let on_event: Arc<dyn Fn(ImageJobEvent) + Send + Sync> = {
        let sink = sink.clone();
        Arc::new(move |event: ImageJobEvent| {
            if let Some(ipc) = map_supervisor_event(&event) {
                sink(ipc);
            }
        })
    };

    let ctx = RunCtx {
        request: exec.supervisor_request,
        cancel: cancel.clone(),
        on_event,
    };
    let result = (deps.runner)(ctx).await;

    match result {
        Ok(outcome) => {
            if cancel.is_cancelled() {
                remove_staging_dir(&deps.staging_root, &exec.job_id);
                guard.finish(ImageJobIpcEvent::Cancelled);
                return;
            }
            let record = NewImageRecord {
                model_id: Some(exec.model_id.clone()),
                prompt: exec.prompt.clone(),
                negative_prompt: exec.negative_prompt.clone(),
                width: exec.width,
                height: exec.height,
                steps: exec.steps,
                cfg_scale: exec.cfg_scale,
                seed: outcome.seed,
                sampler: exec.sampler.clone().unwrap_or_else(|| "default".to_string()),
                runtime_variant: variant_db_str(outcome.variant).to_string(),
                duration_ms: outcome.duration.as_millis() as u64,
            };
            match deps.storage.finalize_staged_image(
                &deps.images_dir,
                &deps.staging_root,
                &exec.job_id,
                &outcome.output_path,
                &record,
            ) {
                Ok(entry) => {
                    if let Err(e) = deps.storage.touch_image_model(&exec.model_id) {
                        logging::error(
                            "image.model_touch_failed",
                            &format!("code={:?}", e.code),
                        );
                    }
                    manager.note_variant_ok(outcome.variant);
                    guard.finish(ImageJobIpcEvent::Completed {
                        image_id: entry.id,
                    });
                }
                Err(e) => guard.finish(ImageJobIpcEvent::Failed { error: e }),
            }
        }
        Err(e) => {
            remove_staging_dir(&deps.staging_root, &exec.job_id);
            if e.code == ErrorCode::GenerationCancelled || cancel.is_cancelled() {
                guard.finish(ImageJobIpcEvent::Cancelled);
            } else {
                if matches!(
                    e.code,
                    ErrorCode::RuntimeMissing | ErrorCode::RuntimeFailedToStart
                ) {
                    manager.invalidate_variant(e.clone());
                }
                guard.finish(ImageJobIpcEvent::Failed { error: e });
            }
        }
    }
    // Guard drop is a no-op here (terminal already emitted); on a panic
    // or abort above, drop emits the single `failed` instead, and the
    // staging cleanup guard removes the staging directory.
}

// ---------------------------------------------------------------------------
// image_read (the only pixel path to the webview)
// ---------------------------------------------------------------------------

/// Read one stored image as a `data:image/png;base64,...` URL. The row is
/// looked up first; a missing file is a typed `ModelFileMissing` (the row
/// is kept and surfaces as `missing` in `list_images`, never dropped). The
/// stored `file_name` is validated strictly inside `images\` (Step 4
/// rules), the entry must be a regular non-symlink file canonically inside
/// the images directory, and the size ceiling is enforced from metadata
/// before reading.
pub fn read_image_data_url(
    storage: &Storage,
    images_dir: &Path,
    id: &str,
) -> Result<String, AppError> {
    let entry = storage
        .get_image(id, images_dir)?
        .ok_or_else(|| {
            AppError::new_for_image(
                ErrorCode::ModelFileMissing,
                Some("unknown image id".into()),
            )
        })?;
    let path = resolve_image_file_path(images_dir, &entry.file_name)?;
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(_) => {
            return Err(AppError::new_for_image(
                ErrorCode::ModelFileMissing,
                Some("image file is missing".into()),
            ));
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(AppError::new_for_image(
            ErrorCode::OutputWriteFailed,
            Some("image file is not a regular file".into()),
        ));
    }
    let canon_dir = std::fs::canonicalize(images_dir).map_err(|_| {
        AppError::new_for_image(
            ErrorCode::OutputWriteFailed,
            Some("images directory unavailable".into()),
        )
    })?;
    let canon_file = std::fs::canonicalize(&path).map_err(|_| {
        AppError::new_for_image(
            ErrorCode::ModelFileMissing,
            Some("image file is missing".into()),
        )
    })?;
    if canon_file.parent() != Some(canon_dir.as_path()) {
        return Err(AppError::new_for_image(
            ErrorCode::OutputWriteFailed,
            Some("image file is outside the images directory".into()),
        ));
    }
    if meta.len() > MAX_IMAGE_READ_BYTES {
        return Err(AppError::new_for_image(
            ErrorCode::OutputWriteFailed,
            Some("image file exceeds the read size limit".into()),
        ));
    }
    let bytes = std::fs::read(&path).map_err(|_| {
        AppError::new_for_image(
            ErrorCode::ModelFileMissing,
            Some("image file is missing".into()),
        )
    })?;
    if bytes.len() as u64 > MAX_IMAGE_READ_BYTES {
        return Err(AppError::new_for_image(
            ErrorCode::OutputWriteFailed,
            Some("image file exceeds the read size limit".into()),
        ));
    }
    Ok(format!("data:image/png;base64,{}", base64_encode(&bytes)))
}

/// Standard-alphabet base64 with padding (no new dependency for one call
/// site). Verified against RFC 4648 vectors in tests.
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ImageRuntimeVariant::{Cpu, Vulkan};
    use std::sync::atomic::AtomicUsize;

    const SECRET_PROMPT: &str = "a secret purple elephant 42";
    const SECRET_NEGATIVE: &str = "blurry secret mutt 7";

    fn test_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "omnira-image-jobs-test-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn cleanup(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
    }

    struct Fixture {
        root: PathBuf,
        storage: Arc<Storage>,
        images_dir: PathBuf,
        staging_root: PathBuf,
        model_id: String,
        model_path: PathBuf,
    }

    fn safetensors_bytes(tensors: &[(&str, Vec<u64>)]) -> Vec<u8> {
        let mut obj = serde_json::Map::new();
        for (name, shape) in tensors {
            obj.insert(
                name.to_string(),
                serde_json::json!({ "dtype": "F32", "shape": shape, "data_offsets": [0, 0] }),
            );
        }
        let header = serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes
    }

    fn sd1_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            (
                "model.diffusion_model.input_blocks.0.0.weight",
                vec![320, 4, 3, 3],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                vec![320, 768],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_v.weight",
                vec![320, 768],
            ),
            (
                "cond_stage_model.transformer.text_model.embeddings.position_embedding.weight",
                vec![77, 768],
            ),
            (
                "first_stage_model.decoder.conv_out.weight",
                vec![3, 128, 3, 3],
            ),
        ]
    }

    fn sd2_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            (
                "model.diffusion_model.input_blocks.0.0.weight",
                vec![320, 4, 3, 3],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                vec![320, 1024],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_v.weight",
                vec![320, 1024],
            ),
            (
                "cond_stage_model.transformer.text_model.embeddings.position_embedding.weight",
                vec![77, 1024],
            ),
            (
                "first_stage_model.decoder.conv_out.weight",
                vec![3, 128, 3, 3],
            ),
        ]
    }

    fn sdxl_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            ("model.diffusion_model.input_blocks.0.0.weight", vec![320, 4, 3, 3]),
            ("model.diffusion_model.label_emb.0.0.weight", vec![1280, 2816]),
            (
                "model.diffusion_model.input_blocks.4.1.transformer_blocks.0.attn2.to_k.weight",
                vec![640, 2048],
            ),
            (
                "conditioner.embedders.1.model.token_embedding.weight",
                vec![49408, 1280],
            ),
            ("first_stage_model.decoder.conv_out.weight", vec![3, 128, 3, 3]),
        ]
    }

    fn flux_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            (
                "model.diffusion_model.double_blocks.0.img_attn.qkv.weight",
                vec![9216, 3072],
            ),
            ("vae.decoder.conv_out.weight", vec![3, 128, 3, 3]),
        ]
    }

    fn png_crc(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn png_chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&(data.len() as u32).to_be_bytes());
        b.extend_from_slice(typ);
        b.extend_from_slice(data);
        let mut crc_data = typ.to_vec();
        crc_data.extend_from_slice(data);
        b.extend_from_slice(&png_crc(&crc_data).to_be_bytes());
        b
    }

    fn synthetic_png(width: u32, height: u32) -> Vec<u8> {
        let mut b = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        b.extend(png_chunk(b"IHDR", &ihdr));
        b.extend(png_chunk(b"tEXt", b"parameters\x00injected secret chunk"));
        b.extend(png_chunk(b"IDAT", &[0x78, 0x9C, 0x63, 0x00, 0x00, 0x00, 0x02]));
        b.extend(png_chunk(b"IEND", &[]));
        b
    }

    fn fixture(label: &str) -> Fixture {
        let root = test_root(label);
        let images_dir = root.join("images");
        let staging_root = images_dir.join(".staging");
        std::fs::create_dir_all(&staging_root).unwrap();
        let storage = Arc::new(Storage::open_at(&root.join("test.db")).unwrap());
        let model_path = root.join("model.safetensors");
        std::fs::write(&model_path, safetensors_bytes(&sd1_tensors())).unwrap();
        let entry = storage
            .add_image_model(model_path.to_str().unwrap())
            .unwrap();
        Fixture {
            root,
            storage,
            images_dir,
            staging_root,
            model_id: entry.id,
            model_path,
        }
    }

    fn add_model_with_tensors(
        fx: &Fixture,
        name: &str,
        tensors: &[(&str, Vec<u64>)],
    ) -> ImageModelEntry {
        let path = fx.root.join(name);
        std::fs::write(&path, safetensors_bytes(tensors)).unwrap();
        fx.storage.add_image_model(path.to_str().unwrap()).unwrap()
    }

    fn ipc_request(model_id: &str) -> ImageGenerateIpcRequest {
        ImageGenerateIpcRequest {
            job_id: None,
            model_id: model_id.to_string(),
            prompt: SECRET_PROMPT.to_string(),
            negative_prompt: Some(SECRET_NEGATIVE.to_string()),
            width: 512,
            height: 512,
            steps: 20,
            cfg_scale: 7.0,
            seed: Some(42),
            sampler: Some("euler_a".to_string()),
        }
    }

    type Events = Arc<Mutex<Vec<ImageJobIpcEvent>>>;

    fn sink_factory(events: Events) -> ImageSinkFactory {
        Arc::new(move |_job_id: String| {
            let events = events.clone();
            Arc::new(move |ev: ImageJobIpcEvent| events.lock().unwrap().push(ev))
                as ImageEventSink
        })
    }

    fn probe_ok(calls: Arc<AtomicUsize>, variant: ImageRuntimeVariant) -> ProbeFn {
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(variant) })
        })
    }

    fn probe_err(calls: Arc<AtomicUsize>, code: ErrorCode) -> ProbeFn {
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Err(AppError::new_for_image(code, Some("probe failed".into())))
            })
        })
    }

    fn runner_success(calls: Arc<AtomicUsize>) -> RunnerFn {
        Arc::new(move |ctx: RunCtx| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                (ctx.on_event)(ImageJobEvent::Loading);
                (ctx.on_event)(ImageJobEvent::Sampling {
                    step: 1,
                    total: 20,
                    eta: Some("00:03".to_string()),
                });
                (ctx.on_event)(ImageJobEvent::Decoding);
                (ctx.on_event)(ImageJobEvent::Saved);
                (ctx.on_event)(ImageJobEvent::Complete);
                if let Some(parent) = ctx.request.output_path.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(
                    &ctx.request.output_path,
                    synthetic_png(ctx.request.width, ctx.request.height),
                )
                .unwrap();
                Ok(ImageJobOutcome {
                    variant: Cpu,
                    seed: ctx.request.seed.unwrap_or(42),
                    output_path: ctx.request.output_path.clone(),
                    duration: Duration::from_millis(12),
                })
            })
        })
    }

    fn runner_blocking(calls: Arc<AtomicUsize>) -> RunnerFn {
        Arc::new(move |ctx: RunCtx| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                (ctx.on_event)(ImageJobEvent::Loading);
                loop {
                    if ctx.cancel.is_cancelled() {
                        return Err(AppError::new_for_image(ErrorCode::GenerationCancelled, None));
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
        })
    }

    fn deps(fx: &Fixture, probe: ProbeFn, runner: RunnerFn) -> JobDeps {
        JobDeps {
            storage: fx.storage.clone(),
            images_dir: fx.images_dir.clone(),
            staging_root: fx.staging_root.clone(),
            probe,
            runner,
        }
    }

    fn kinds(events: &[ImageJobIpcEvent]) -> Vec<&'static str> {
        events
            .iter()
            .map(|e| match e {
                ImageJobIpcEvent::Queued => "queued",
                ImageJobIpcEvent::Loading => "loading",
                ImageJobIpcEvent::Progress { .. } => "progress",
                ImageJobIpcEvent::Completed { .. } => "completed",
                ImageJobIpcEvent::Cancelled => "cancelled",
                ImageJobIpcEvent::Failed { .. } => "failed",
            })
            .collect()
    }

    fn terminal_count(events: &[ImageJobIpcEvent]) -> usize {
        events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ImageJobIpcEvent::Completed { .. }
                        | ImageJobIpcEvent::Cancelled
                        | ImageJobIpcEvent::Failed { .. }
                )
            })
            .count()
    }

    async fn wait_terminal(events: &Events) -> Vec<ImageJobIpcEvent> {
        for _ in 0..500 {
            {
                let snapshot = events.lock().unwrap().clone();
                if terminal_count(&snapshot) >= 1 {
                    return snapshot;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job never emitted a terminal event: {:?}", events.lock().unwrap());
    }

    // -- unit: mapping, base64, Debug ----------------------------------------

    #[test]
    fn supervisor_mapping_drops_decoding_saved_complete() {
        assert_eq!(
            map_supervisor_event(&ImageJobEvent::Loading),
            Some(ImageJobIpcEvent::Loading)
        );
        assert_eq!(
            map_supervisor_event(&ImageJobEvent::Sampling {
                step: 3,
                total: 20,
                eta: Some("00:01".to_string()),
            }),
            Some(ImageJobIpcEvent::Progress { step: 3, total: 20 })
        );
        assert_eq!(map_supervisor_event(&ImageJobEvent::Decoding), None);
        assert_eq!(map_supervisor_event(&ImageJobEvent::Saved), None);
        assert_eq!(map_supervisor_event(&ImageJobEvent::Complete), None);
    }

    #[test]
    fn base64_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(
            base64_encode(&[137, 80, 78, 71, 13, 10, 26, 10]),
            "iVBORw0KGgo="
        );
    }

    #[test]
    fn ipc_request_debug_redacts_prompts() {
        let debug = format!("{:?}", ipc_request("model-1"));
        assert!(!debug.contains(SECRET_PROMPT), "prompt leaked via Debug");
        assert!(!debug.contains(SECRET_NEGATIVE));
        assert!(debug.contains("<redacted>"));
    }

    // -- start validation ------------------------------------------------------

    #[tokio::test]
    async fn reconcile_gate_rejects_until_marked() {
        let fx = fixture("gate");
        let manager = ImageJobManager::new(false);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::BackendUnavailable);
        assert!(!manager.is_active());

        manager.mark_reconciled();
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        let _ = job_id;
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn status_distinguishes_unreconciled_from_no_runtime() {
        // Unreconciled (startup reconcile failed): status answers Ok
        // with storage_reconciled=false + BackendUnavailable, probes
        // nothing, and carries no prompt/path content.
        let unreconciled = ImageJobManager::new(false);
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let st = unreconciled
            .status(&probe_err(probe_calls.clone(), ErrorCode::RuntimeMissing))
            .await
            .unwrap();
        assert!(!st.storage_reconciled);
        assert!(!st.available);
        assert_eq!(st.variant, None);
        let err = st.last_error.expect("unreconciled must carry its error");
        assert_eq!(err.code, ErrorCode::BackendUnavailable);
        assert!(!format!("{err}").contains(SECRET_PROMPT));
        assert_eq!(probe_calls.load(Ordering::SeqCst), 0, "never probes");

        // Reconciled but no runtime: storage_reconciled=true with the
        // probe's RuntimeMissing -- a distinguishable shape.
        let fx = fixture("status-no-runtime");
        let manager = ImageJobManager::new(true);
        let probe_calls2 = Arc::new(AtomicUsize::new(0));
        let st2 = manager
            .status(&probe_err(probe_calls2.clone(), ErrorCode::RuntimeMissing))
            .await
            .unwrap();
        assert!(st2.storage_reconciled);
        assert!(!st2.available);
        assert_eq!(
            st2.last_error.expect("probe error must surface").code,
            ErrorCode::RuntimeMissing
        );
        assert_eq!(probe_calls2.load(Ordering::SeqCst), 1);

        // Reconciled with a working variant.
        let st3 = manager
            .status(&probe_ok(Arc::new(AtomicUsize::new(0)), Cpu))
            .await
            .unwrap();
        assert!(st3.storage_reconciled);
        assert!(st3.available);
        assert_eq!(st3.variant, Some(Cpu));
        assert!(st3.last_error.is_none());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn cached_status_reports_the_last_probe_without_probing() {
        let unreconciled = ImageJobManager::new(false).cached_status();
        assert!(!unreconciled.storage_reconciled);
        assert!(!unreconciled.available);
        assert_eq!(
            unreconciled.last_error.expect("must carry its error").code,
            ErrorCode::BackendUnavailable
        );

        let manager = ImageJobManager::new(true);
        let unchecked = manager.cached_status();
        assert!(unchecked.storage_reconciled);
        assert!(!unchecked.available);
        assert_eq!(unchecked.variant, None);
        assert!(unchecked.last_error.is_none(), "unchecked is not a failure");

        let failed_calls = Arc::new(AtomicUsize::new(0));
        manager
            .status(&probe_err(failed_calls.clone(), ErrorCode::RuntimeMissing))
            .await
            .unwrap();
        for _ in 0..3 {
            let failed = manager.cached_status();
            assert!(!failed.available);
            assert_eq!(
                failed.last_error.expect("probe error must surface").code,
                ErrorCode::RuntimeMissing
            );
        }
        assert_eq!(failed_calls.load(Ordering::SeqCst), 1, "reads never probe");

        manager
            .status(&probe_ok(Arc::new(AtomicUsize::new(0)), Vulkan))
            .await
            .unwrap();
        let working = manager.cached_status();
        assert!(working.available);
        assert_eq!(working.variant, Some(Vulkan));
        assert!(working.last_error.is_none());
        assert!(working.fallback_reason.is_none());
    }

    #[tokio::test]
    async fn runtime_unavailable_rejects_and_spawns_nothing() {
        let fx = fixture("runtime-missing");
        let manager = ImageJobManager::new(true);
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_err(probe_calls.clone(), ErrorCode::RuntimeMissing),
                    runner_success(runner_calls.clone()),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::RuntimeMissing);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0);
        assert!(events.lock().unwrap().is_empty());
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn unknown_model_id_rejected() {
        let fx = fixture("unknown-model");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request("no-such-model"),
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ModelFileMissing);
        assert!(events.lock().unwrap().is_empty());
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn missing_model_file_rejected() {
        let fx = fixture("missing-file");
        std::fs::remove_file(&fx.model_path).unwrap();
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ModelFileMissing);
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn unsupported_architecture_rejected() {
        let fx = fixture("unsupported");
        // File replaced after registration with a FLUX header: the read-time
        // sniff now reports Unsupported.
        std::fs::write(&fx.model_path, safetensors_bytes(&flux_tensors())).unwrap();
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ImageModelUnsupported);
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn invalid_request_rejected_before_staging() {
        let fx = fixture("invalid-request");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req = ipc_request(&fx.model_id);
        req.width = 500; // not a multiple of 8
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(err.detail.unwrap_or_default().contains("width"));
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0);
        assert!(events.lock().unwrap().is_empty());
        let staging_children = std::fs::read_dir(&fx.staging_root).unwrap().count();
        assert_eq!(staging_children, 0, "no staging dir may be created");
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    // -- Step 6 per-architecture dimension bounds -------------------------

    #[test]
    fn architecture_bounds_table_matches_documented_sizes() {
        // Documented (section 4): multiples of 64; defaults 512 (SD 1.x/
        // 2.x) and 1024 (SDXL). No narrower per-architecture numeric
        // range is documented, so min/max stay the general 64..=2048.
        for (arch, default) in [
            (ImageArchitecture::Sd1, 512),
            (ImageArchitecture::Sd2, 512),
            (ImageArchitecture::Sdxl, 1024),
        ] {
            let bounds = architecture_dimension_bounds(arch);
            assert_eq!(bounds.min_dimension, 64, "{arch:?}");
            assert_eq!(bounds.max_dimension, 2048, "{arch:?}");
            assert_eq!(bounds.dimension_multiple, 64, "{arch:?}");
            assert_eq!(bounds.default_dimension, default, "{arch:?}");
        }
    }

    #[test]
    fn architecture_dimension_validation_boundaries_per_arch() {
        for arch in [
            ImageArchitecture::Sd1,
            ImageArchitecture::Sd2,
            ImageArchitecture::Sdxl,
        ] {
            let bounds = architecture_dimension_bounds(arch);
            // Boundary accepts: min, max, and the documented default.
            for ok in [64, bounds.default_dimension, 2048] {
                assert!(
                    validate_dimensions_for_architecture(arch, ok, ok).is_ok(),
                    "{arch:?} {ok} must be accepted"
                );
            }
            // Boundary rejects: below min, above max (multiple of 64),
            // non-multiples of 64 (incl. 72, which the supervisor's
            // multiples-of-8 floor alone would accept), and zero -- on
            // each axis, with the field named and no prompt text.
            for (w, h, field) in [
                (0, 512, "width"),
                (512, 0, "height"),
                (63, 512, "width"),
                (512, 63, "height"),
                (72, 512, "width"),
                (512, 72, "height"),
                (2112, 512, "width"),
                (512, 2112, "height"),
            ] {
                let err = validate_dimensions_for_architecture(arch, w, h).unwrap_err();
                assert_eq!(err.code, ErrorCode::GenerationFailed, "{arch:?} {w}x{h}");
                let detail = err.detail.clone().unwrap_or_default();
                assert!(detail.contains(field), "{arch:?} detail names {field}: {detail}");
                assert!(
                    detail.contains(arch.as_db_str()),
                    "{arch:?} detail names architecture: {detail}"
                );
                assert!(!format!("{err}").contains(SECRET_PROMPT));
            }
        }
    }

    #[tokio::test]
    async fn per_architecture_bounds_reject_before_claim_staging_spawn_and_events() {
        // SD1: width 72 passes the supervisor floor (multiple of 8) but
        // violates the Step 6 multiples-of-64 rule.
        let fx = fixture("arch-bounds-sd1");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req = ipc_request(&fx.model_id);
        req.width = 72;
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(err.detail.clone().unwrap_or_default().contains("width"));
        assert!(!format!("{err}").contains(SECRET_PROMPT));
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0, "nothing spawned");
        assert!(events.lock().unwrap().is_empty(), "no events emitted");
        assert_eq!(
            std::fs::read_dir(&fx.staging_root).unwrap().count(),
            0,
            "no staging dir may be created"
        );
        assert!(!manager.is_active(), "slot never claimed (or released)");

        // SDXL: height 1000 is not a multiple of 64.
        let sdxl = add_model_with_tensors(&fx, "sdxl.safetensors", &sdxl_tensors());
        assert_eq!(sdxl.architecture, ImageArchitecture::Sdxl);
        let mut req = ipc_request(&sdxl.id);
        req.width = 1024;
        req.height = 1000;
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(err.detail.clone().unwrap_or_default().contains("height"));
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0);
        assert!(events.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_dir(&fx.staging_root).unwrap().count(), 0);
        assert!(!manager.is_active());

        // SD2 at its documented default completes end to end.
        let sd2 = add_model_with_tensors(&fx, "sd2.safetensors", &sd2_tensors());
        assert_eq!(sd2.architecture, ImageArchitecture::Sd2);
        manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                ipc_request(&sd2.id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn client_supplied_job_id_must_be_canonical_uuid() {
        let fx = fixture("bad-job-id");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req = ipc_request(&fx.model_id);
        req.job_id = Some("../escape".to_string());
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                req,
                sink_factory(events),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    async fn wait_runner_started(calls: &Arc<AtomicUsize>) {
        for _ in 0..200 {
            if calls.load(Ordering::SeqCst) >= 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("runner never started");
    }

    #[tokio::test]
    async fn client_job_id_colliding_with_active_job_rejected() {
        let fx = fixture("job-id-active-collision");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let active_id = uuid::Uuid::new_v4().to_string();
        let mut req = ipc_request(&fx.model_id);
        req.job_id = Some(active_id.clone());
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        assert_eq!(job_id, active_id);
        wait_runner_started(&runner_calls).await;
        let staging_dir = fx.staging_root.join(&active_id);
        assert!(staging_dir.is_dir());

        // Same id as the active job: rejected before claim/spawn/staging,
        // no events on the new sink, active job untouched.
        let rejected_events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req2 = ipc_request(&fx.model_id);
        req2.job_id = Some(active_id.clone());
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(runner_calls.clone()),
                ),
                req2,
                sink_factory(rejected_events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1, "nothing spawned");
        assert!(rejected_events.lock().unwrap().is_empty());
        assert!(manager.is_active(), "active slot exactly as was");
        assert!(staging_dir.is_dir(), "active staging untouched");

        // Malformed id while a job is active: also rejected, slot untouched.
        let mut req3 = ipc_request(&fx.model_id);
        req3.job_id = Some("../escape".to_string());
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(runner_calls.clone()),
                ),
                req3,
                sink_factory(rejected_events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1);
        assert!(manager.is_active());

        manager.cancel(&active_id);
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        assert!(matches!(done.last(), Some(ImageJobIpcEvent::Cancelled)));
        assert!(rejected_events.lock().unwrap().is_empty());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn client_job_id_reuse_after_finish_rejected() {
        let fx = fixture("job-id-finished-reuse");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let finished_id = uuid::Uuid::new_v4().to_string();
        let mut req = ipc_request(&fx.model_id);
        req.job_id = Some(finished_id.clone());
        manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        assert!(!manager.is_active());
        assert_eq!(fx.storage.list_images(&fx.images_dir).unwrap().len(), 1);

        // Cancel of a finished or malformed id is a no-op (no events).
        manager.cancel(&finished_id);
        manager.cancel("../escape");
        manager.cancel("");

        // Reusing the finished id must reject before claim/spawn: its
        // `image-job:{id}` stream already carried a terminal.
        let rejected_events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req2 = ipc_request(&fx.model_id);
        req2.job_id = Some(finished_id.clone());
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req2,
                sink_factory(rejected_events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1, "nothing spawned");
        assert!(rejected_events.lock().unwrap().is_empty());
        assert!(!manager.is_active());
        assert_eq!(fx.storage.list_images(&fx.images_dir).unwrap().len(), 1);
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn client_job_id_naming_existing_staging_dir_rejected() {
        let fx = fixture("job-id-staging-collision");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let job_id = uuid::Uuid::new_v4().to_string();
        let planted = fx.staging_root.join(&job_id);
        std::fs::create_dir_all(&planted).unwrap();
        std::fs::write(planted.join("sentinel.txt"), b"keep me").unwrap();

        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req = ipc_request(&fx.model_id);
        req.job_id = Some(job_id.clone());
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0, "nothing spawned");
        assert!(events.lock().unwrap().is_empty());
        assert!(!manager.is_active());
        assert_eq!(
            std::fs::read(planted.join("sentinel.txt")).unwrap(),
            b"keep me",
            "rejected request must never delete another job's staging"
        );
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn client_job_id_naming_existing_image_row_rejected() {
        let fx = fixture("job-id-image-collision");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let entry = finalized_image(&fx);
        let entry_path = fx.images_dir.join(&entry.file_name);
        assert!(entry_path.is_file());

        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let mut req = ipc_request(&fx.model_id);
        req.job_id = Some(entry.id.clone());
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                req,
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0, "nothing spawned");
        assert!(events.lock().unwrap().is_empty());
        assert!(!manager.is_active());
        assert!(entry_path.is_file(), "existing image untouched");
        assert_eq!(fx.storage.list_images(&fx.images_dir).unwrap().len(), 1);
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn malformed_client_job_ids_rejected_before_claim() {
        let fx = fixture("job-id-malformed");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let valid = "123e4567-e89b-12d3-a456-426614174000";
        let malformed: Vec<String> = vec![
            valid.to_uppercase(),
            format!("{{{valid}}}"),
            valid.replace('-', ""),
            "../escape".to_string(),
            "a/b".to_string(),
            String::new(),
            "a".repeat(500),
        ];
        let mut all_events: Vec<Events> = Vec::new();
        for bad in &malformed {
            let events: Events = Arc::new(Mutex::new(Vec::new()));
            let mut req = ipc_request(&fx.model_id);
            req.job_id = Some(bad.clone());
            let err = manager
                .start(
                    deps(
                        &fx,
                        probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                        runner_success(runner_calls.clone()),
                    ),
                    req,
                    sink_factory(events.clone()),
                )
                .await
                .unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::GenerationFailed,
                "malformed id {bad:?} must reject typed"
            );
            assert!(
                err.detail.unwrap_or_default().contains("invalid image job id"),
                "malformed id {bad:?}"
            );
            manager.cancel(bad); // malformed cancel is a no-op
            all_events.push(events);
        }
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0, "nothing spawned");
        for events in &all_events {
            assert!(events.lock().unwrap().is_empty(), "no events emitted");
        }
        assert!(!manager.is_active());
        assert_eq!(
            std::fs::read_dir(&fx.staging_root).unwrap().count(),
            0,
            "no staging dir created"
        );

        // The slot is exactly as was: a valid job still starts and finishes.
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1);
        cleanup(&fx.root);
    }

    // -- job lifecycle ----------------------------------------------------------

    #[tokio::test]
    async fn success_finalizes_and_emits_completed_once() {
        let fx = fixture("success");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(
            kinds(&done),
            vec!["queued", "loading", "progress", "completed"]
        );
        assert_eq!(terminal_count(&done), 1);
        let image_id = match &done[3] {
            ImageJobIpcEvent::Completed { image_id } => image_id.clone(),
            other => panic!("expected completed, got {other:?}"),
        };
        // Finalized: image row + stripped file, staging gone, model touched.
        let images = fx.storage.list_images(&fx.images_dir).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].id, image_id);
        assert_eq!(images[0].status, crate::types::ImageStatus::Ok);
        let bytes = std::fs::read(fx.images_dir.join(&images[0].file_name)).unwrap();
        assert!(
            !bytes.windows(SECRET_PROMPT.len()).any(|w| w == SECRET_PROMPT.as_bytes()),
            "saved PNG must not contain the prompt"
        );
        assert!(
            !bytes.windows(8).any(|w| w == b"injected"),
            "text chunk must be stripped by finalize"
        );
        assert!(!fx.staging_root.join(&job_id).exists(), "staging removed");
        let model = fx.storage.get_image_model(&fx.model_id).unwrap().unwrap();
        assert!(model.last_used_at.is_some(), "last_used_at touched");
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn completed_emitted_only_after_final_file_exists() {
        // Supervisor Decoding/Saved/Complete are dropped by the mapping;
        // the one IPC terminal that completes must observe the finalized
        // row + file already on disk at emit time, never before.
        let fx = fixture("completed-ordering");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let observed: Arc<Mutex<Vec<(usize, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let factory: ImageSinkFactory = {
            let events = events.clone();
            let observed = observed.clone();
            let storage = fx.storage.clone();
            let images_dir = fx.images_dir.clone();
            Arc::new(move |_job_id: String| {
                let events = events.clone();
                let observed = observed.clone();
                let storage = storage.clone();
                let images_dir = images_dir.clone();
                Arc::new(move |ev: ImageJobIpcEvent| {
                    if matches!(ev, ImageJobIpcEvent::Completed { .. }) {
                        let listed = storage.list_images(&images_dir).unwrap();
                        let exists = listed
                            .first()
                            .map(|e| images_dir.join(&e.file_name).is_file())
                            .unwrap_or(false);
                        observed.lock().unwrap().push((listed.len(), exists));
                    }
                    events.lock().unwrap().push(ev);
                }) as ImageEventSink
            })
        };
        manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                factory,
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(
            kinds(&done),
            vec!["queued", "loading", "progress", "completed"],
            "Decoding/Saved must never surface as IPC events"
        );
        assert_eq!(terminal_count(&done), 1);
        assert_eq!(
            *observed.lock().unwrap(),
            vec![(1, true)],
            "at completed emit time the row and final file must exist"
        );
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn second_generate_while_active_rejected_and_spawns_nothing() {
        let fx = fixture("active-reject");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(runner_calls.clone()),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        // Let the spawned task actually start before asserting call counts
        // (on a current-thread runtime the spawn is only scheduled).
        for _ in 0..200 {
            if runner_calls.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1);
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(runner_calls.clone()),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(
            err.detail.unwrap_or_default().contains("already active")
        );
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1, "nothing spawned");
        manager.cancel(&job_id);
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        assert_eq!(kinds(&done).last(), Some(&"cancelled"));
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn cancel_and_failure_emit_exactly_one_terminal() {
        let fx = fixture("failure");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let runner: RunnerFn = Arc::new(move |ctx: RunCtx| {
            Box::pin(async move {
                (ctx.on_event)(ImageJobEvent::Loading);
                if let Some(parent) = ctx.request.output_path.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(&ctx.request.output_path, b"partial").unwrap();
                Err(AppError::new_for_image(
                    ErrorCode::ModelLoadFailed,
                    Some("fake load failure".into()),
                ))
            })
        });
        let job_id = manager
            .start(
                deps(&fx, probe_ok(Arc::new(AtomicUsize::new(0)), Cpu), runner),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(kinds(&done), vec!["queued", "loading", "failed"]);
        assert_eq!(terminal_count(&done), 1);
        match &done[2] {
            ImageJobIpcEvent::Failed { error } => {
                assert_eq!(error.code, ErrorCode::ModelLoadFailed);
                assert!(!format!("{error}").contains(SECRET_PROMPT));
            }
            other => panic!("expected failed, got {other:?}"),
        }
        assert!(!fx.staging_root.join(&job_id).exists(), "staging cleaned");
        assert!(fx
            .storage
            .list_images(&fx.images_dir)
            .unwrap()
            .is_empty());
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn cancel_idempotent_and_cancel_after_complete_noop() {
        let fx = fixture("cancel-idempotent");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(Arc::new(AtomicUsize::new(0))),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        manager.cancel(&job_id);
        manager.cancel(&job_id); // idempotent
        manager.cancel("unknown-job"); // unknown id: no-op
        let done = wait_terminal(&events).await;
        assert_eq!(kinds(&done), vec!["queued", "loading", "cancelled"]);
        assert_eq!(terminal_count(&done), 1);

        // Cancel after complete: no new events, still exactly one terminal.
        let count_after = events.lock().unwrap().len();
        manager.cancel(&job_id);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let snapshot = events.lock().unwrap().clone();
        assert_eq!(snapshot.len(), count_after);
        assert_eq!(terminal_count(&snapshot), 1);
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn panic_runner_emits_failed_once() {
        let fx = fixture("panic");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let runner: RunnerFn = Arc::new(move |ctx: RunCtx| {
            Box::pin(async move {
                (ctx.on_event)(ImageJobEvent::Loading);
                panic!("fake runner panic (no prompt here)");
            })
        });
        manager
            .start(
                deps(&fx, probe_ok(Arc::new(AtomicUsize::new(0)), Cpu), runner),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        match done.last() {
            Some(ImageJobIpcEvent::Failed { error }) => {
                assert_eq!(error.code, ErrorCode::UnknownRuntimeError);
            }
            other => panic!("expected failed terminal, got {other:?}"),
        }
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn aborted_task_emits_failed_once() {
        let fx = fixture("abort");
        let manager = ImageJobManager::new(true);
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let runner: RunnerFn = Arc::new(move |ctx: RunCtx| {
            Box::pin(async move {
                (ctx.on_event)(ImageJobEvent::Loading);
                // Ignores the cancel token entirely: only task abort ends it.
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            })
        });
        manager
            .start(
                deps(&fx, probe_ok(Arc::new(AtomicUsize::new(0)), Cpu), runner),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        // Wait until the handle is stored, then abort the task.
        let handle = {
            let mut found = None;
            for _ in 0..200 {
                {
                    let mut inner = manager.lock();
                    if let Some(active) = inner.active.as_mut() {
                        if let Some(h) = active.handle.take() {
                            found = Some(h);
                            break;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            found.expect("job handle must be stored")
        };
        handle.abort();
        let done = wait_terminal(&events).await;
        assert_eq!(terminal_count(&done), 1);
        assert!(
            matches!(done.last(), Some(ImageJobIpcEvent::Failed { .. })),
            "abort must surface as failed: {done:?}"
        );
        assert!(!manager.is_active());
        cleanup(&fx.root);
    }

    // -- shutdown -------------------------------------------------------------
    //
    // The window-destroyed handler in lib.rs calls `shutdown()` under a
    // `block_on` on the UI thread, so it must finish within its bound,
    // must not hold the slot lock while awaiting, and must leave exactly
    // one terminal emitted with the slot cleared. Fake runners stand in
    // for `sd-cli` phases: `runner_blocking` is loading, the sampling
    // runner is mid-sampling, the gated runner below has finished the
    // worker and is held just before finalize, and the gated probe is
    // the pre-spawn prep phase (slot claimed, handle not yet stored).

    async fn wait_handle_stored(manager: &ImageJobManager) {
        for _ in 0..200 {
            {
                let inner = manager.lock();
                if matches!(&inner.active, Some(a) if a.handle.is_some()) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("job handle never stored");
    }

    #[tokio::test]
    async fn shutdown_with_no_job_is_noop_and_idempotent() {
        let manager = ImageJobManager::new(true);
        manager.shutdown().await;
        manager.shutdown().await;
        assert!(!manager.is_active());
        // A later start is refused (shutting down), never spawned.
        let fx = fixture("shutdown-no-job");
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let err = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_success(runner_calls.clone()),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::BackendUnavailable);
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0);
        assert!(events.lock().unwrap().is_empty());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn shutdown_while_loading_cancels_clears_slot_and_staging() {
        let fx = fixture("shutdown-loading");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    runner_blocking(runner_calls.clone()),
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        wait_runner_started(&runner_calls).await;
        wait_handle_stored(&manager).await;

        let started = tokio::time::Instant::now();
        manager.shutdown().await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "shutdown must stay inside its bound: {:?}",
            started.elapsed()
        );
        let done = wait_terminal(&events).await;
        assert_eq!(kinds(&done), vec!["queued", "loading", "cancelled"]);
        assert_eq!(terminal_count(&done), 1);
        assert!(!manager.is_active(), "slot cleared");
        assert!(!fx.staging_root.join(&job_id).exists(), "staging removed");
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn shutdown_while_sampling_cancels_clears_slot_and_staging() {
        let fx = fixture("shutdown-sampling");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let sampling_runner: RunnerFn = {
            let runner_calls = runner_calls.clone();
            Arc::new(move |ctx: RunCtx| {
                runner_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    (ctx.on_event)(ImageJobEvent::Loading);
                    (ctx.on_event)(ImageJobEvent::Sampling {
                        step: 1,
                        total: 20,
                        eta: Some("00:03".to_string()),
                    });
                    loop {
                        if ctx.cancel.is_cancelled() {
                            return Err(AppError::new_for_image(
                                ErrorCode::GenerationCancelled,
                                None,
                            ));
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
            })
        };
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    sampling_runner,
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        wait_runner_started(&runner_calls).await;
        wait_handle_stored(&manager).await;

        manager.shutdown().await;
        let done = wait_terminal(&events).await;
        assert_eq!(
            kinds(&done),
            vec!["queued", "loading", "progress", "cancelled"]
        );
        assert_eq!(terminal_count(&done), 1);
        assert!(!manager.is_active(), "slot cleared");
        assert!(!fx.staging_root.join(&job_id).exists(), "staging removed");
        assert!(fx.storage.list_images(&fx.images_dir).unwrap().is_empty());
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn shutdown_after_worker_done_before_finalize_emits_one_terminal() {
        // Runner has written the staged PNG and is held just before
        // returning its outcome (the manager's finalize threshold).
        // Shutdown lands here: after the gate opens the outcome is Ok
        // but the cancel token is set, so the job must end cancelled
        // with no finalized image -- never a completed after shutdown,
        // never a second terminal.
        let fx = fixture("shutdown-finalizing");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());
        let gated_runner: RunnerFn = {
            let runner_calls = runner_calls.clone();
            let gate = gate.clone();
            Arc::new(move |ctx: RunCtx| {
                runner_calls.fetch_add(1, Ordering::SeqCst);
                let gate = gate.clone();
                Box::pin(async move {
                    (ctx.on_event)(ImageJobEvent::Loading);
                    (ctx.on_event)(ImageJobEvent::Decoding);
                    (ctx.on_event)(ImageJobEvent::Saved);
                    if let Some(parent) = ctx.request.output_path.parent() {
                        std::fs::create_dir_all(parent).unwrap();
                    }
                    std::fs::write(
                        &ctx.request.output_path,
                        synthetic_png(ctx.request.width, ctx.request.height),
                    )
                    .unwrap();
                    gate.notified().await;
                    Ok(ImageJobOutcome {
                        variant: Cpu,
                        seed: 42,
                        output_path: ctx.request.output_path.clone(),
                        duration: Duration::from_millis(1),
                    })
                })
            })
        };
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let job_id = manager
            .start(
                deps(
                    &fx,
                    probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                    gated_runner,
                ),
                ipc_request(&fx.model_id),
                sink_factory(events.clone()),
            )
            .await
            .unwrap();
        wait_runner_started(&runner_calls).await;
        wait_handle_stored(&manager).await;

        let shutdown_task = tokio::spawn({
            let manager = manager.clone();
            async move { manager.shutdown().await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.notify_one();
        shutdown_task.await.unwrap();

        let done = wait_terminal(&events).await;
        assert_eq!(kinds(&done), vec!["queued", "loading", "cancelled"]);
        assert_eq!(terminal_count(&done), 1);
        assert!(!manager.is_active(), "slot cleared");
        assert!(!fx.staging_root.join(&job_id).exists(), "staging removed");
        assert!(
            fx.storage.list_images(&fx.images_dir).unwrap().is_empty(),
            "cancelled during shutdown must not finalize"
        );
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn shutdown_during_prep_prevents_spawn_and_clears_slot() {
        // Slot claimed, probe still gated (handle not yet stored): the
        // old shutdown returned immediately here, after which start()
        // spawned the job into a tearing-down app. Shutdown must wait
        // (bounded) for prep to resolve, and the pre-spawn check must
        // refuse the spawn: no runner call, no events, no staging left,
        // slot cleared.
        let fx = fixture("shutdown-prep");
        let manager = ImageJobManager::new(true);
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());
        let gated_probe: ProbeFn = {
            let probe_calls = probe_calls.clone();
            let gate = gate.clone();
            Arc::new(move || {
                probe_calls.fetch_add(1, Ordering::SeqCst);
                let gate = gate.clone();
                Box::pin(async move {
                    gate.notified().await;
                    Ok(Cpu)
                })
            })
        };
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let model_id = fx.model_id.clone();
        let start_task = tokio::spawn({
            let manager = manager.clone();
            let deps = deps(
                &fx,
                gated_probe,
                runner_success(runner_calls.clone()),
            );
            let events = events.clone();
            async move {
                manager
                    .start(deps, ipc_request(&model_id), sink_factory(events))
                    .await
            }
        });
        for _ in 0..200 {
            if probe_calls.load(Ordering::SeqCst) >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(probe_calls.load(Ordering::SeqCst), 1, "prep reached probe");
        assert!(manager.is_active(), "slot claimed during prep");

        let shutdown_task = tokio::spawn({
            let manager = manager.clone();
            async move { manager.shutdown().await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !shutdown_task.is_finished(),
            "shutdown must wait for the claimed prep, not return early"
        );
        gate.notify_one();

        let err = start_task.await.unwrap().unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationCancelled);
        shutdown_task.await.unwrap();
        assert_eq!(runner_calls.load(Ordering::SeqCst), 0, "nothing spawned");
        assert!(events.lock().unwrap().is_empty(), "no events emitted");
        assert!(!manager.is_active(), "slot cleared");
        assert_eq!(
            std::fs::read_dir(&fx.staging_root).unwrap().count(),
            0,
            "prep staging cleaned up"
        );
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn probe_cached_once_and_reprobed_after_variant_failure() {
        let fx = fixture("probe-cache");
        let manager = ImageJobManager::new(true);
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let runner_calls = Arc::new(AtomicUsize::new(0));
        // First job fails on the variant (RuntimeFailedToStart): the probe
        // cache is invalidated, so the next job re-probes. Then succeeds.
        let switchable: RunnerFn = {
            let runner_calls = runner_calls.clone();
            Arc::new(move |ctx: RunCtx| {
                let n = runner_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        return Err(AppError::new_for_image(
                            ErrorCode::RuntimeFailedToStart,
                            Some("fake variant failure".into()),
                        ));
                    }
                    (ctx.on_event)(ImageJobEvent::Loading);
                    if let Some(parent) = ctx.request.output_path.parent() {
                        std::fs::create_dir_all(parent).unwrap();
                    }
                    std::fs::write(
                        &ctx.request.output_path,
                        synthetic_png(ctx.request.width, ctx.request.height),
                    )
                    .unwrap();
                    Ok(ImageJobOutcome {
                        variant: Vulkan,
                        seed: 42,
                        output_path: ctx.request.output_path.clone(),
                        duration: Duration::from_millis(1),
                    })
                })
            })
        };
        let mk_deps = |fx: &Fixture| {
            deps(
                fx,
                probe_ok(probe_calls.clone(), Cpu),
                switchable.clone(),
            )
        };

        let events1: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(mk_deps(&fx), ipc_request(&fx.model_id), sink_factory(events1.clone()))
            .await
            .unwrap();
        let done1 = wait_terminal(&events1).await;
        assert_eq!(terminal_count(&done1), 1);
        assert!(matches!(
            done1.last(),
            Some(ImageJobIpcEvent::Failed { error }) if error.code == ErrorCode::RuntimeFailedToStart
        ));
        assert_eq!(probe_calls.load(Ordering::SeqCst), 1);

        let events2: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(mk_deps(&fx), ipc_request(&fx.model_id), sink_factory(events2.clone()))
            .await
            .unwrap();
        assert_eq!(probe_calls.load(Ordering::SeqCst), 2, "re-probe after failure");
        let done2 = wait_terminal(&events2).await;
        assert_eq!(terminal_count(&done2), 1);
        assert!(matches!(
            done2.last(),
            Some(ImageJobIpcEvent::Completed { .. })
        ));

        // Third job: probe result is cached again (no third probe).
        let events3: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(mk_deps(&fx), ipc_request(&fx.model_id), sink_factory(events3.clone()))
            .await
            .unwrap();
        let _ = wait_terminal(&events3).await;
        assert_eq!(probe_calls.load(Ordering::SeqCst), 2, "probe cached after success");
        cleanup(&fx.root);
    }

    #[tokio::test]
    async fn remove_model_cancels_active_job_and_keeps_images() {
        let fx = fixture("remove-model");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let switchable: RunnerFn = {
            let runner_calls = runner_calls.clone();
            Arc::new(move |ctx: RunCtx| {
                let n = runner_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        // First call: succeed so an image exists.
                        if let Some(parent) = ctx.request.output_path.parent() {
                            std::fs::create_dir_all(parent).unwrap();
                        }
                        std::fs::write(
                            &ctx.request.output_path,
                            synthetic_png(ctx.request.width, ctx.request.height),
                        )
                        .unwrap();
                        return Ok(ImageJobOutcome {
                            variant: Cpu,
                            seed: 42,
                            output_path: ctx.request.output_path.clone(),
                            duration: Duration::from_millis(1),
                        });
                    }
                    (ctx.on_event)(ImageJobEvent::Loading);
                    loop {
                        if ctx.cancel.is_cancelled() {
                            return Err(AppError::new_for_image(ErrorCode::GenerationCancelled, None));
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
            })
        };
        let mk = |fx: &Fixture| {
            deps(
                fx,
                probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                switchable.clone(),
            )
        };

        let events1: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(mk(&fx), ipc_request(&fx.model_id), sink_factory(events1.clone()))
            .await
            .unwrap();
        let _ = wait_terminal(&events1).await;
        assert_eq!(fx.storage.list_images(&fx.images_dir).unwrap().len(), 1);

        let events2: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(mk(&fx), ipc_request(&fx.model_id), sink_factory(events2.clone()))
            .await
            .unwrap();
        assert!(manager.is_active());
        assert!(
            manager.cancel_active_for_model(&fx.model_id),
            "active job using the model must be cancelled"
        );
        assert!(!manager.cancel_active_for_model("other-model"));
        let done = wait_terminal(&events2).await;
        assert_eq!(terminal_count(&done), 1);
        assert!(matches!(done.last(), Some(ImageJobIpcEvent::Cancelled)));

        // Registry removal keeps images and never touches the model file.
        fx.storage.remove_image_model(&fx.model_id).unwrap();
        assert!(fx.storage.get_image_model(&fx.model_id).unwrap().is_none());
        assert_eq!(fx.storage.list_images(&fx.images_dir).unwrap().len(), 1);
        assert!(fx.model_path.is_file());
        cleanup(&fx.root);
    }

    // -- clear_images gate (storage seam the command passes through) ----------

    #[tokio::test]
    async fn clear_images_refused_while_active_then_allowed() {
        let fx = fixture("clear-gate");
        let manager = ImageJobManager::new(true);
        let runner_calls = Arc::new(AtomicUsize::new(0));
        let switchable: RunnerFn = {
            let runner_calls = runner_calls.clone();
            Arc::new(move |ctx: RunCtx| {
                let n = runner_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        if let Some(parent) = ctx.request.output_path.parent() {
                            std::fs::create_dir_all(parent).unwrap();
                        }
                        std::fs::write(
                            &ctx.request.output_path,
                            synthetic_png(ctx.request.width, ctx.request.height),
                        )
                        .unwrap();
                        return Ok(ImageJobOutcome {
                            variant: Cpu,
                            seed: 42,
                            output_path: ctx.request.output_path.clone(),
                            duration: Duration::from_millis(1),
                        });
                    }
                    loop {
                        if ctx.cancel.is_cancelled() {
                            return Err(AppError::new_for_image(ErrorCode::GenerationCancelled, None));
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
            })
        };
        let mk = |fx: &Fixture| {
            deps(
                fx,
                probe_ok(Arc::new(AtomicUsize::new(0)), Cpu),
                switchable.clone(),
            )
        };
        let events1: Events = Arc::new(Mutex::new(Vec::new()));
        manager
            .start(mk(&fx), ipc_request(&fx.model_id), sink_factory(events1.clone()))
            .await
            .unwrap();
        let _ = wait_terminal(&events1).await;

        let events2: Events = Arc::new(Mutex::new(Vec::new()));
        let job2 = manager
            .start(mk(&fx), ipc_request(&fx.model_id), sink_factory(events2.clone()))
            .await
            .unwrap();
        // Exactly what the clear_images command passes to storage.
        let err = fx
            .storage
            .clear_images(&fx.images_dir, manager.is_active())
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert_eq!(fx.storage.list_images(&fx.images_dir).unwrap().len(), 1);

        manager.cancel(&job2);
        let _ = wait_terminal(&events2).await;
        fx.storage
            .clear_images(&fx.images_dir, manager.is_active())
            .unwrap();
        assert!(fx.storage.list_images(&fx.images_dir).unwrap().is_empty());
        cleanup(&fx.root);
    }

    // -- image_read ---------------------------------------------------------------

    fn finalized_image(fx: &Fixture) -> crate::types::ImageEntry {
        let job_id = new_id();
        let staged_dir = create_image_job_staging_dir(&fx.staging_root, &job_id).unwrap();
        let staged = staged_dir.join("output.png");
        std::fs::write(&staged, synthetic_png(512, 512)).unwrap();
        let record = NewImageRecord {
            model_id: Some(fx.model_id.clone()),
            prompt: SECRET_PROMPT.to_string(),
            negative_prompt: None,
            width: 512,
            height: 512,
            steps: 20,
            cfg_scale: 7.0,
            seed: 42,
            sampler: "euler_a".to_string(),
            runtime_variant: "cpu".to_string(),
            duration_ms: 5,
        };
        fx.storage
            .finalize_staged_image(&fx.images_dir, &fx.staging_root, &job_id, &staged, &record)
            .unwrap()
    }

    #[test]
    fn image_read_returns_data_url() {
        let fx = fixture("read-ok");
        let entry = finalized_image(&fx);
        let url = read_image_data_url(&fx.storage, &fx.images_dir, &entry.id).unwrap();
        assert!(url.starts_with("data:image/png;base64,iVBORw0KGgo"), "PNG signature: {url}");
        cleanup(&fx.root);
    }

    #[test]
    fn image_read_unknown_id_and_missing_file() {
        let fx = fixture("read-missing");
        let entry = finalized_image(&fx);
        let err = read_image_data_url(&fx.storage, &fx.images_dir, "no-such-image").unwrap_err();
        assert_eq!(err.code, ErrorCode::ModelFileMissing);

        std::fs::remove_file(fx.images_dir.join(&entry.file_name)).unwrap();
        let err = read_image_data_url(&fx.storage, &fx.images_dir, &entry.id).unwrap_err();
        assert_eq!(err.code, ErrorCode::ModelFileMissing);
        // Row is flagged missing, never dropped.
        let listed = fx.storage.list_images(&fx.images_dir).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].status, crate::types::ImageStatus::Missing);
        cleanup(&fx.root);
    }

    #[test]
    fn image_read_refuses_traversal_file_name() {
        let fx = fixture("read-traversal");
        let entry = finalized_image(&fx);
        fx.storage
            .with(|c| {
                c.execute(
                    "UPDATE images SET file_name = '../evil.png' WHERE id = ?1",
                    rusqlite::params![entry.id],
                )?;
                Ok(())
            })
            .unwrap();
        let err = read_image_data_url(&fx.storage, &fx.images_dir, &entry.id).unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        cleanup(&fx.root);
    }

    #[test]
    fn image_read_refuses_oversize_before_reading() {
        let fx = fixture("read-oversize");
        let entry = finalized_image(&fx);
        let path = fx.images_dir.join(&entry.file_name);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(MAX_IMAGE_READ_BYTES + 1).unwrap();
        drop(f);
        let err = read_image_data_url(&fx.storage, &fx.images_dir, &entry.id).unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert!(err.detail.unwrap_or_default().contains("size"));
        cleanup(&fx.root);
    }
}
