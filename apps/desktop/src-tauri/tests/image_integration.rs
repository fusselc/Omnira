//! Phase 7 Step 7 Item 24: opt-in real-generation integration harness.
//!
//! # What Item 24 requires (runbook, paraphrased)
//!
//! Step 7 acceptance also requires an opt-in integration test that runs a
//! real generation when an environment variable points at a local image
//! model, skipped in CI, never downloading anything, and passing on both
//! the Vulkan and CPU variants. The alternatives are landing this harness
//! green locally on both variants (visibly skipped in CI) or recording a
//! signed deviation; until one exists, Step 7 acceptance stays open no
//! matter how the manual items fare. This file implements the harness;
//! `docs/evidence/phase7-step7-manual-checks.md` records whether a real
//! run happened.
//!
//! # What this harness proves that unit tests cannot
//!
//! Unit tests cover the progress parser against captured fixtures, the
//! argument builder, variant-attempt fallback policy with mocked outcomes,
//! and the IPC terminal guard with fake runners. None of them spawn the
//! real pinned worker. This harness additionally proves, end to end
//! through the supervisor path (`image_runtime::run_job`):
//!
//! - the real pinned `sd-cli` binary resolves from the dev slots, is
//!   spawned as a direct child into the Job Object with `CREATE_NO_WINDOW`,
//!   the Vulkan layer-isolation environment, a discrete argv (prompts via
//!   private `--prompt-file` files, `--disable-image-metadata` passed),
//!   and is never left running afterwards;
//! - a real checkpoint referenced in place (never copied/moved/modified)
//!   loads and samples on the requested variant — the outcome variant is
//!   asserted, so a silent pre-sampling fallback fails the test loudly
//!   instead of passing as the wrong variant;
//! - progress events parsed from live worker output are well-formed
//!   (`Loading` present — the supervisor emits it at spawn and the
//!   parser emits it once for the tensor-load bars — exact sampling
//!   steps `[1, 2]` for these 2-step requests, exactly one `Complete` on
//!   success; CPU only, step 1 must arrive >= 1000 ms before step 2 /
//!   `Complete`, guarding the F2 `ESC[K` coalescing regression);
//! - the output is a valid PNG of the requested dimensions with no
//!   prompt-bearing text chunks (`tEXt`/`zTXt`/`iTXt` absent);
//! - cancelling during sampling terminates the worker, removes any
//!   partial output, and returns exactly one `GenerationCancelled`;
//! - terminal exactness at supervisor level: each scenario performs one
//!   `run_job` call and asserts the single terminal that call produces
//!   (one `Ok` with one `Complete`, or one `GenerationCancelled` error
//!   with no `Complete`/`Saved`). The IPC-level exactly-one-terminal
//!   guard (`TerminalGuard` in `image_jobs.rs`) is covered by the fake-
//!   runner unit tests; the job manager is deliberately not driven here
//!   because `ImageJobManager` needs a `Storage` over the real database
//!   (and finalization would store the prompt in it). The harness never
//!   touches the database.
//!
//! # Gating semantics (fail-closed — read before running)
//!
//! - Every test is `#[ignore]`: default `cargo test --locked --lib`, the
//!   integration-test binary in a default run, and the CI (`windows-test`)
//!   `cargo test --locked --test image_integration` step (run without
//!   `--ignored`, for visibility) report them as ignored rather than
//!   executing them. The ignored count is visible via
//!   `cargo test --test image_integration -- --list`.
//! - Forcing a run with `--ignored` without meeting the prerequisites
//!   FAILS each test loudly: the gate prints a `SKIP ...` line with the
//!   reason and then panics with the same reason. It never returns a
//!   passing test for work that did not happen, so an `--ignored` run
//!   can never look green by accident.
//! - Prerequisites, checked in order, each fail-closed: Windows only;
//!   `OMNIRA_TEST_IMAGE_MODEL` set, an existing file whose header sniffs
//!   as SD 1.x (the harness is sized for SD 1.5 at 512x512); exactly one
//!   prompt source set to a non-empty neutral prompt — the primary route
//!   is `OMNIRA_TEST_IMAGE_PROMPT_FILE` (a TEMP file holding the prompt),
//!   with `OMNIRA_TEST_IMAGE_PROMPT` as the fallback;
//!   `%LOCALAPPDATA%` present; no
//!   `omnira.exe` process running; and, per variant, a resolved `sd-cli`
//!   whose `--version` exits 0 and reports the pinned commit `1f84309`.
//! - A missing binary, a wrong pinned commit, a missing model, a missing
//!   or ambiguous prompt source, or a running app all stop the run
//!   before anything is spawned.
//!
//! # Settings safety (the config-write problem)
//!
//! `run_job` records the working variant via `record_working_variant`,
//! which writes the real `%LOCALAPPDATA%\Omnira\config\settings.json`.
//! There is no test seam that avoids that write without changing the
//! production API, so the harness contains it instead: before each job
//! it backs up the exact settings bytes in memory, rewrites only
//! `preferred_image_runtime_variant` (other keys preserved) to force the
//! requested variant order, and restores the original bytes afterwards
//! (also on panic, via `Drop`), verifying byte-equality. When the forced
//! variant succeeds, `record_working_variant` itself is a no-op. The
//! database and WAL/SHM are never touched by this harness (no app
//! launch, no job manager); the operator protocol in
//! `docs/phase7-step7-runbook.md` Item P2 additionally hashes them
//! around a manual harness run.
//!
//! # Privacy and layout rules
//!
//! - No prompt text is hardcoded, printed, asserted on, or included in
//!   panic messages. The prompt comes only from the operator's
//!   environment at run time — primarily `OMNIRA_TEST_IMAGE_PROMPT_FILE`
//!   (a TEMP file holding the prompt), with `OMNIRA_TEST_IMAGE_PROMPT`
//!   as fallback (exactly one source may be set); only its length may
//!   be printed. Never put a distinctive runbook phrase in this repo.
//! - Prompt-temp cleanup is proven in-test by count only: before and
//!   after each scenario the harness counts `%TEMP%` directories named
//!   exactly `omnira-image-prompt-<uuid>` (the supervisor's naming) and
//!   asserts the after-count equals the before-count. It deletes
//!   nothing there.
//! - The checkpoint is referenced in place by absolute path from the
//!   environment variable; the harness never copies, moves, renames, or
//!   modifies it (header sniff reads only).
//! - Binaries resolve exactly as production does with no resource dir:
//!   `image_runtime::sd_binary_candidates(None, variant)` dev slots under
//!   `apps/desktop/src-tauri/binaries/sd-<variant>/` (the DLLs sit beside
//!   the exe, so no TEMP copy/junction of the ~90 MB slots is needed).
//! - Output PNGs go to a fresh `%TEMP%\omnira-image-harness-<uuid>\`
//!   directory that the test removes on every exit path.
//! - One job at a time: a process-wide lock serializes the tests even if
//!   invoked with `--test-threads` > 1 (the settings guard is global
//!   state), and each test bounds its job with a timeout that cancels
//!   first. The supervisor's Job Object and `kill_on_drop` are the
//!   backstops; the test additionally polls until no `sd-cli` remains.
//! - No network, no downloads, no new error codes, no contract changes.
//!
//! # How to run (maintainer machine only)
//!
//! ```powershell
//! # from apps/desktop/src-tauri, one job at a time:
//! $env:OMNIRA_TEST_IMAGE_MODEL = "<path-to-sd15.safetensors>"
//! $env:OMNIRA_TEST_IMAGE_PROMPT_FILE = "<temp-prompt-file-path>"  # primary route: TEMP file holding your neutral prompt; never commit it
//! # fallback only (exactly one prompt source may be set): $env:OMNIRA_TEST_IMAGE_PROMPT = "<your neutral prompt>"
//! cargo test --locked --test image_integration -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Expected wall time: Vulkan happy path ~15-30 s, CPU happy path
//! (2 steps) ~60-180 s, cancel scenario ~10-20 s; under 5 minutes total
//! on the Step 7 host. The third-party GPU consumers noted in the
//! runbook, if present, are never touched by this harness.

#![cfg(windows)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use omnira_lib::errors::ErrorCode;
use omnira_lib::image_runtime::{
    run_job, sd_binary_candidates, ImageGenerateRequest, ImageJobCancel, ImageJobEvent,
};
use omnira_lib::image_storage::sniff_image_model;
use omnira_lib::types::{ImageArchitecture, ImageRuntimeVariant};

/// Pinned stable-diffusion.cpp commit (packaging pin `master-1218-1f84309`).
const PINNED_SD_COMMIT: &str = "1f84309";
const TEST_WIDTH: u32 = 512;
const TEST_HEIGHT: u32 = 512;
const TEST_CFG_SCALE: f64 = 7.0;
const TEST_SEED: i64 = 42;
const VULKAN_HAPPY_TIMEOUT: Duration = Duration::from_secs(240);
const CPU_HAPPY_TIMEOUT: Duration = Duration::from_secs(600);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(240);
/// Post-return bound for "worker confirmed gone" polls (counts only).
const NO_WORKER_POLL: Duration = Duration::from_secs(5);
/// Cancel must surface as the job result well inside this bound after the
/// token is set (supervisor target is 2 s incl. terminate-and-confirm).
const CANCEL_RETURN_BOUND: Duration = Duration::from_secs(5);
/// CPU-only F2 coalescing guard: step 1 must arrive at least this long
/// before step 2 (or `Complete` when no step-2 stamp exists).
const CPU_MIN_STEP_GAP: Duration = Duration::from_millis(1000);

/// Serializes the harness tests: the settings backup/restore guard is
/// process-global state, so parallel tests would race each other.
fn harness_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Fail-closed gate failure: print the reason, then fail the test. An
/// explicitly forced `--ignored` run without prerequisites is red,
/// never a silent or mediated pass.
fn fail_closed(reason: &str) -> ! {
    eprintln!("SKIP image_integration: {reason}");
    panic!("image_integration prerequisites not met (fail-closed, not a pass): {reason}");
}

/// Everything an operator must supply before any spawn happens. The
/// prompt is held only to build the request; it is never printed.
struct Ready {
    model_path: PathBuf,
    prompt: String,
}

fn settings_path() -> PathBuf {
    let local_app_data =
        std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| fail_closed("LOCALAPPDATA is not set"));
    PathBuf::from(local_app_data)
        .join("Omnira")
        .join("config")
        .join("settings.json")
}

/// Count running processes by image name (`tasklist` output lines only;
/// no PIDs or command lines are ever captured or shown).
fn count_processes(image_name: &str) -> Option<usize> {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image_name}"), "/NH"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
    Some(
        text.lines()
            .filter(|line| line.contains(image_name))
            .count(),
    )
}

/// Count supervisor prompt temp directories in `%TEMP%` by exact
/// production naming (`omnira-image-prompt-<canonical lowercase
/// hyphenated uuid>`, a real directory — mirroring the name
/// `image_runtime.rs` creates and `image_storage.rs` sweeps). Count
/// only: matching names are never printed and nothing in `%TEMP%` is
/// deleted here.
fn count_prompt_temp_dirs() -> usize {
    let entries = std::fs::read_dir(std::env::temp_dir())
        .expect("harness must be able to list %TEMP% for the prompt-temp count");
    let mut count = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(stem) = name.strip_prefix("omnira-image-prompt-") else {
            continue;
        };
        match uuid::Uuid::parse_str(stem) {
            Ok(u) if u.to_string() == stem => {}
            _ => continue,
        }
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
            count += 1;
        }
    }
    count
}

fn assert_prompt_temp_count_unchanged(before: usize) -> usize {
    let after = count_prompt_temp_dirs();
    assert_eq!(
        after, before,
        "supervisor prompt temp dir count must be unchanged after the scenario (counts only)"
    );
    after
}

fn pinned_binary(variant: ImageRuntimeVariant) -> PathBuf {
    let binary = sd_binary_candidates(None, variant)
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| {
            fail_closed(&format!(
                "no sd-cli.exe found for requested variant {variant:?} (dev slots under apps/desktop/src-tauri/binaries)"
            ))
        });
    let output = Command::new(&binary).arg("--version").output();
    let (ok, reports_pin) = match &output {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            (out.status.success(), text.contains(PINNED_SD_COMMIT))
        }
        Err(_) => (false, false),
    };
    if !ok || !reports_pin {
        fail_closed(&format!(
            "sd-cli for requested variant {variant:?} is not the pinned build (commit {PINNED_SD_COMMIT}): version_ok={ok} pin_reported={reports_pin}"
        ));
    }
    binary
}

fn load_prompt() -> String {
    let inline = std::env::var_os("OMNIRA_TEST_IMAGE_PROMPT");
    let file = std::env::var_os("OMNIRA_TEST_IMAGE_PROMPT_FILE");
    match (inline, file) {
        (Some(_), Some(_)) => fail_closed(
            "both OMNIRA_TEST_IMAGE_PROMPT_FILE (primary) and OMNIRA_TEST_IMAGE_PROMPT (fallback) are set; set exactly one",
        ),
        (None, None) => fail_closed(
            "no prompt supplied; set OMNIRA_TEST_IMAGE_PROMPT_FILE (primary) or OMNIRA_TEST_IMAGE_PROMPT (fallback) (prompt text must come from the operator environment, never from this repo)",
        ),
        (Some(value), None) => {
            let prompt = value.to_string_lossy().trim().to_string();
            if prompt.is_empty() {
                fail_closed("OMNIRA_TEST_IMAGE_PROMPT is empty or whitespace");
            }
            prompt
        }
        (None, Some(path)) => {
            let text = std::fs::read_to_string(PathBuf::from(path)).unwrap_or_else(|_| {
                fail_closed("OMNIRA_TEST_IMAGE_PROMPT_FILE cannot be read")
            });
            let prompt = text.trim().to_string();
            if prompt.is_empty() {
                fail_closed("OMNIRA_TEST_IMAGE_PROMPT_FILE is empty or whitespace");
            }
            prompt
        }
    }
}

fn gate(variant: ImageRuntimeVariant) -> Ready {
    let model_var = std::env::var_os("OMNIRA_TEST_IMAGE_MODEL")
        .unwrap_or_else(|| fail_closed("OMNIRA_TEST_IMAGE_MODEL is not set"));
    let model_path = PathBuf::from(model_var);
    if !model_path.is_file() {
        fail_closed("OMNIRA_TEST_IMAGE_MODEL does not point at an existing file");
    }
    let sniffed = sniff_image_model(&model_path).unwrap_or_else(|e| {
        fail_closed(&format!(
            "model header sniff failed with typed code {:?}; harness requires a supported SD 1.x checkpoint",
            e.code
        ))
    });
    match sniffed.architecture {
        ImageArchitecture::Sd1 => {}
        ImageArchitecture::Sd2 | ImageArchitecture::Sdxl => fail_closed(
            "model architecture is not SD 1.x; this harness is sized for SD 1.5 at 512x512",
        ),
    }
    let prompt = load_prompt();
    // Touch the real settings path computation (LOCALAPPDATA) before any
    // spawn so a missing variable fails here, not mid-job.
    let _ = settings_path();
    match count_processes("omnira.exe") {
        Some(0) => {}
        _ => fail_closed(
            "omnira.exe appears to be running (or the process count is unavailable); the harness must never run concurrently with the app because it temporarily rewrites preferred_image_runtime_variant",
        ),
    }
    let _ = pinned_binary(variant);
    eprintln!(
        "image_integration gate ok: variant={variant:?} model_present=true model_bytes={} prompt_chars={}",
        sniffed.file_size_bytes,
        prompt.chars().count()
    );
    Ready { model_path, prompt }
}

/// TEMP output directory for one job, removed on every exit path.
struct TempJobDir {
    path: PathBuf,
}

impl TempJobDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("omnira-image-harness-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("harness temp dir must be creatable");
        Self { path }
    }

    fn output_path(&self) -> PathBuf {
        self.path.join("out.png")
    }
}

impl Drop for TempJobDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Byte-exact backup/restore of the real settings file around the one
/// key `run_job` would otherwise rewrite permanently. Restoration runs
/// on `Drop` too, so a panicking assertion cannot strand a modified
/// settings file.
struct SettingsGuard {
    path: PathBuf,
    backup: Option<Vec<u8>>,
    restored: bool,
}

impl SettingsGuard {
    fn force_variant(variant: ImageRuntimeVariant) -> Self {
        let path = settings_path();
        let backup = std::fs::read(&path).ok();
        let mut value: serde_json::Value = match &backup {
            Some(bytes) => serde_json::from_slice(bytes).unwrap_or_else(|_| {
                fail_closed("existing settings.json is not valid JSON; refusing to rewrite it")
            }),
            None => serde_json::Value::Object(serde_json::Map::new()),
        };
        let object = value.as_object_mut().unwrap_or_else(|| {
            fail_closed("existing settings.json is not a JSON object; refusing to rewrite it")
        });
        let variant_key = match variant {
            ImageRuntimeVariant::Vulkan => "vulkan",
            ImageRuntimeVariant::Cpu => "cpu",
        };
        object.insert(
            "preferred_image_runtime_variant".to_string(),
            serde_json::Value::String(variant_key.to_string()),
        );
        let text = serde_json::to_string_pretty(&value).expect("settings value serializes");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("config dir must be creatable");
        }
        std::fs::write(&path, text).expect("forced settings write must succeed");
        Self {
            path,
            backup,
            restored: false,
        }
    }

    /// Restore and verify byte-equality. Returns false (never panics) so
    /// the `Drop` impl can call it during unwinding.
    fn restore(&mut self) -> bool {
        if self.restored {
            return true;
        }
        self.restored = true;
        let write_result = match &self.backup {
            Some(bytes) => std::fs::write(&self.path, bytes),
            None => match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            },
        };
        if write_result.is_err() {
            return false;
        }
        std::fs::read(&self.path).ok() == self.backup
    }
}

impl Drop for SettingsGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn request(ready: &Ready, output_path: PathBuf, steps: u32) -> ImageGenerateRequest {
    ImageGenerateRequest {
        model_path: ready.model_path.clone(),
        prompt: ready.prompt.clone(),
        negative_prompt: None,
        width: TEST_WIDTH,
        height: TEST_HEIGHT,
        steps,
        cfg_scale: TEST_CFG_SCALE,
        seed: Some(TEST_SEED),
        sampler: None,
        output_path,
    }
}

fn event_counts(events: &[ImageJobEvent]) -> (usize, usize, usize, usize) {
    let mut loading = 0;
    let mut complete = 0;
    let mut saved = 0;
    let mut sampling = 0;
    for event in events {
        match event {
            ImageJobEvent::Loading => loading += 1,
            ImageJobEvent::Sampling { .. } => sampling += 1,
            ImageJobEvent::Decoding => {}
            ImageJobEvent::Saved => saved += 1,
            ImageJobEvent::Complete => complete += 1,
        }
    }
    (loading, sampling, saved, complete)
}

fn assert_sampling_well_formed(events: &[ImageJobEvent], total: u32) {
    let mut previous = 0u32;
    let mut final_step = 0u32;
    let mut steps: Vec<u32> = Vec::new();
    for event in events {
        if let ImageJobEvent::Sampling {
            step,
            total: event_total,
            ..
        } = event
        {
            assert_eq!(
                *event_total, total,
                "sampling total must equal the requested steps"
            );
            assert!(
                *step >= previous,
                "sampling steps must be monotonic non-decreasing"
            );
            previous = *step;
            final_step = *step;
            steps.push(*step);
        }
    }
    assert_eq!(
        final_step, total,
        "final sampling step must reach the requested total"
    );
    // Exact sequence: for the harness's 2-step requests this is [1, 2].
    let expected_steps: Vec<u32> = (1..=total).collect();
    assert_eq!(
        steps, expected_steps,
        "sampling steps must equal the exact sequence steps={steps:?} total={total}"
    );
}

/// CPU-only timing guard (numbers only in the failure message). Guards
/// the F2 coalescing regression: bars ending in `ESC[K` must emit
/// immediately, not be held to the next CR.
fn assert_cpu_step_gap(recorded: &[(ImageJobEvent, Instant)]) {
    let stamp = |want_step: u32| {
        recorded.iter().find_map(|(event, at)| match event {
            ImageJobEvent::Sampling { step, .. } if *step == want_step => Some(*at),
            _ => None,
        })
    };
    let complete_stamp = recorded.iter().find_map(|(event, at)| match event {
        ImageJobEvent::Complete => Some(*at),
        _ => None,
    });
    let step1 = stamp(1);
    let end = stamp(2).or(complete_stamp);
    let gap_ms = match (step1, end) {
        (Some(start), Some(finish)) => finish.duration_since(start).as_millis(),
        _ => u128::MAX,
    };
    assert!(
        gap_ms >= CPU_MIN_STEP_GAP.as_millis(),
        "cpu sampling step gap_ms={gap_ms} min_gap_ms={} steps=[1,2]",
        CPU_MIN_STEP_GAP.as_millis()
    );
    eprintln!("image_integration cpu step gap_ms={gap_ms}");
}

/// Prompt-free PNG validation: signature, IHDR dimensions, chunk-type
/// inventory (names only), no prompt-bearing text chunks.
fn assert_valid_png(path: &Path, expected_width: u32, expected_height: u32) {
    let bytes = std::fs::read(path).expect("output PNG must be readable");
    assert!(
        bytes.len() > 8,
        "output PNG must be larger than the signature"
    );
    assert_eq!(
        &bytes[..8],
        b"\x89PNG\r\n\x1a\n",
        "PNG signature must match"
    );
    let mut offset = 8usize;
    let mut chunk_types: Vec<String> = Vec::new();
    let mut saw_idat = false;
    let mut saw_iend = false;
    while offset + 8 <= bytes.len() {
        let length = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let kind = String::from_utf8_lossy(&bytes[offset + 4..offset + 8]).into_owned();
        if offset + 12 + length > bytes.len() {
            panic!("PNG chunk overruns the file");
        }
        if kind == "IHDR" {
            assert!(length >= 8, "IHDR must carry width and height");
            let width = u32::from_be_bytes([
                bytes[offset + 8],
                bytes[offset + 9],
                bytes[offset + 10],
                bytes[offset + 11],
            ]);
            let height = u32::from_be_bytes([
                bytes[offset + 12],
                bytes[offset + 13],
                bytes[offset + 14],
                bytes[offset + 15],
            ]);
            assert_eq!(width, expected_width, "IHDR width must match the request");
            assert_eq!(
                height, expected_height,
                "IHDR height must match the request"
            );
        }
        saw_idat |= kind == "IDAT";
        saw_iend |= kind == "IEND";
        chunk_types.push(kind.clone());
        offset += 12 + length;
        if kind == "IEND" {
            break;
        }
    }
    assert!(saw_idat, "PNG must contain at least one IDAT chunk");
    assert!(saw_iend, "PNG must terminate with IEND");
    let unique: HashSet<&str> = chunk_types.iter().map(String::as_str).collect();
    for forbidden in ["tEXt", "zTXt", "iTXt"] {
        assert!(
            !unique.contains(forbidden),
            "saved PNG must carry no prompt-bearing text chunk"
        );
    }
    eprintln!(
        "image_integration png ok: bytes={} chunks={}",
        bytes.len(),
        chunk_types.join(",")
    );
}

async fn assert_no_sd_cli_remains() {
    let deadline = Instant::now() + NO_WORKER_POLL;
    loop {
        match count_processes("sd-cli.exe") {
            Some(0) => return,
            _ if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            other => panic!("sd-cli.exe must be gone after the job (remaining count: {other:?})"),
        }
    }
}

async fn run_happy_path(variant: ImageRuntimeVariant, steps: u32, timeout: Duration) {
    let _serial = harness_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let ready = gate(variant);
    let mut settings = SettingsGuard::force_variant(variant);
    let temp = TempJobDir::new();
    // Timestamped entries: the CPU timing guard reads these stamps; the
    // Vulkan path records them too but asserts nothing about timing.
    let events: Arc<Mutex<Vec<(ImageJobEvent, Instant)>>> = Arc::new(Mutex::new(Vec::new()));
    let collector = Arc::clone(&events);
    let on_event: Arc<dyn Fn(ImageJobEvent) + Send + Sync> = Arc::new(move |event| {
        collector
            .lock()
            .expect("event list lock")
            .push((event, Instant::now()))
    });
    let cancel = ImageJobCancel::default();
    let prompt_temp_before = count_prompt_temp_dirs();
    let started = Instant::now();
    let result = tokio::time::timeout(
        timeout,
        run_job(
            None,
            &request(&ready, temp.output_path(), steps),
            &cancel,
            on_event,
        ),
    )
    .await;
    let outcome = match result {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => panic!(
            "happy-path job must succeed on the requested variant; got typed code {:?}",
            e.code
        ),
        Err(_) => {
            cancel.cancel();
            assert_no_sd_cli_remains().await;
            panic!(
                "happy-path job exceeded its timeout ({}s); cancel was issued and no worker remains",
                timeout.as_secs()
            );
        }
    };
    let wall = started.elapsed();
    match outcome.variant {
        ImageRuntimeVariant::Vulkan => assert_eq!(
            variant,
            ImageRuntimeVariant::Vulkan,
            "outcome variant must be the requested Vulkan (a CPU fallback must fail loudly, not pass as Vulkan)"
        ),
        ImageRuntimeVariant::Cpu => assert_eq!(
            variant,
            ImageRuntimeVariant::Cpu,
            "outcome variant must be the requested CPU (a Vulkan success must fail loudly, not pass as CPU)"
        ),
    }
    assert_eq!(outcome.seed, TEST_SEED, "fixed test seed must be reported");
    let stamped = events.lock().expect("event list lock").clone();
    let recorded: Vec<ImageJobEvent> = stamped.iter().map(|(event, _at)| event.clone()).collect();
    let (loading, sampling, saved, complete) = event_counts(&recorded);
    assert!(loading >= 1, "at least one Loading event");
    assert!(sampling >= 1, "at least one Sampling event");
    assert!(saved <= 1, "at most one Saved event");
    assert_eq!(
        complete, 1,
        "exactly one Complete terminal-equivalent event"
    );
    assert_sampling_well_formed(&recorded, steps);
    // CPU only: no timing assertion on the Vulkan path.
    if matches!(variant, ImageRuntimeVariant::Cpu) {
        assert_cpu_step_gap(&stamped);
    }
    let output_size = std::fs::metadata(&outcome.output_path)
        .expect("output must exist")
        .len();
    assert!(output_size > 0, "output PNG must be non-empty");
    assert_valid_png(&outcome.output_path, TEST_WIDTH, TEST_HEIGHT);
    assert_no_sd_cli_remains().await;
    let restored = settings.restore();
    assert!(
        restored,
        "settings.json must be byte-identical after the harness preconditioning is undone"
    );
    let prompt_temp_after = assert_prompt_temp_count_unchanged(prompt_temp_before);
    eprintln!(
        "image_integration happy path ok: variant={:?} steps={} wall_ms={} output_bytes={} events_loading={} events_sampling={} events_saved={} events_complete={} prompt_temp_before={} prompt_temp_after={}",
        outcome.variant,
        steps,
        wall.as_millis(),
        output_size,
        loading,
        sampling,
        saved,
        complete,
        prompt_temp_before,
        prompt_temp_after
    );
}

#[tokio::test]
#[ignore = "opt-in Item 24 harness: requires OMNIRA_TEST_IMAGE_MODEL + prompt env + pinned sd-cli; see file header"]
async fn happy_path_vulkan() {
    run_happy_path(ImageRuntimeVariant::Vulkan, 2, VULKAN_HAPPY_TIMEOUT).await;
}

#[tokio::test]
#[ignore = "opt-in Item 24 harness: requires OMNIRA_TEST_IMAGE_MODEL + prompt env + pinned sd-cli; see file header"]
async fn happy_path_cpu() {
    run_happy_path(ImageRuntimeVariant::Cpu, 2, CPU_HAPPY_TIMEOUT).await;
}

#[tokio::test]
#[ignore = "opt-in Item 24 harness: requires OMNIRA_TEST_IMAGE_MODEL + prompt env + pinned sd-cli; see file header"]
async fn cancel_during_sampling() {
    let _serial = harness_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let variant = ImageRuntimeVariant::Vulkan;
    let ready = gate(variant);
    let mut settings = SettingsGuard::force_variant(variant);
    let temp = TempJobDir::new();
    let output_path = temp.output_path();
    let cancel = ImageJobCancel::default();
    let cancel_in_cb = cancel.clone();
    let events: Arc<Mutex<Vec<ImageJobEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let cancel_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let collector = Arc::clone(&events);
    let cancel_recorder = Arc::clone(&cancel_at);
    let on_event: Arc<dyn Fn(ImageJobEvent) + Send + Sync> = Arc::new(move |event| {
        let is_sampling = matches!(event, ImageJobEvent::Sampling { .. });
        collector.lock().expect("event list lock").push(event);
        if is_sampling {
            let mut slot = cancel_recorder.lock().expect("cancel instant lock");
            if slot.is_none() {
                // First sampling event only: later events find the
                // slot already stamped and leave the token untouched.
                *slot = Some(Instant::now());
                drop(slot);
                cancel_in_cb.cancel();
            }
        }
    });
    let prompt_temp_before = count_prompt_temp_dirs();
    let started = Instant::now();
    let result = tokio::time::timeout(
        CANCEL_TIMEOUT,
        run_job(
            None,
            &request(&ready, output_path.clone(), 20),
            &cancel,
            on_event,
        ),
    )
    .await;
    let wall = started.elapsed();
    let error = match result {
        Ok(Err(e)) => e,
        Ok(Ok(_)) => panic!("a job cancelled at the first sampling step must not complete"),
        Err(_) => {
            cancel.cancel();
            assert_no_sd_cli_remains().await;
            panic!(
                "cancel-scenario job exceeded its timeout ({}s); cancel was issued and no worker remains",
                CANCEL_TIMEOUT.as_secs()
            );
        }
    };
    assert_eq!(
        error.code,
        ErrorCode::GenerationCancelled,
        "cancel during sampling must surface exactly one GenerationCancelled terminal"
    );
    let recorded = events.lock().expect("event list lock").clone();
    let (loading, sampling, saved, complete) = event_counts(&recorded);
    assert!(loading >= 1, "at least one Loading event before cancel");
    assert!(
        sampling >= 1,
        "cancel must have been issued from a Sampling event"
    );
    assert_eq!(saved, 0, "no Saved event on the cancel path");
    assert_eq!(complete, 0, "no Complete event on the cancel path");
    assert!(
        !output_path.exists(),
        "no partial output file may remain after cancel"
    );
    let cancel_return = cancel_at
        .lock()
        .expect("cancel instant lock")
        .map(|at| at.elapsed());
    assert!(
        matches!(cancel_return, Some(elapsed) if elapsed <= CANCEL_RETURN_BOUND),
        "job result must return within the cancel bound after the token is set"
    );
    assert_no_sd_cli_remains().await;
    let restored = settings.restore();
    assert!(
        restored,
        "settings.json must be byte-identical after the harness preconditioning is undone"
    );
    let prompt_temp_after = assert_prompt_temp_count_unchanged(prompt_temp_before);
    eprintln!(
        "image_integration cancel ok: code={:?} wall_ms={} cancel_return_ms={} events_loading={} events_sampling={} events_saved={} events_complete={} prompt_temp_before={} prompt_temp_after={}",
        error.code,
        wall.as_millis(),
        cancel_return.map(|d| d.as_millis()).unwrap_or(u128::MAX),
        loading,
        sampling,
        saved,
        complete,
        prompt_temp_before,
        prompt_temp_after
    );
}
