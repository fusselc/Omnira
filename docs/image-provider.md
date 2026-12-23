# ImageProvider -- Phase 7 Provider Contract

**Status:** Phase 7 is **In progress (Create hidden)**. The contract is
implemented on `main` behind a hidden dev-only Create route. The Create screen
must not become an active visible screen until the Phase 7 done criteria in
[roadmap.md](roadmap.md) pass. The runtime decision is recorded in
[ADR 0002](adr/0002-image-provider-worker.md); the ordered work is in
[phase7-implementation-plan.md](phase7-implementation-plan.md). The Step 8 notes below describe the
unmerged Windows acceptance candidate, not the shipped product.

Phase 7 defines one new provider abstraction, **ImageProvider**, with one
implementation: **SdCliImageProvider** (stable-diffusion.cpp `sd-cli`, one
process per job). It does not change [ChatProvider](chat-provider.md), and it
does not add attachments or image understanding to Chat.

## 1. Responsibilities

An ImageProvider describes:

- Provider name and version (including the pinned stable-diffusion.cpp build)
- Runtime variant probe (the image equivalent of a health check)
- Supported model formats (v1: single-file `.safetensors` and
  stable-diffusion.cpp-compatible `.gguf`; architectures SD 1.x, SD 2.x, SDXL)
- Generate behavior (text-to-image, one job at a time)
- Progress reporting
- Cancellation behavior
- Structured error reporting against the taxonomy below

The provider owns spawn/supervise/progress/cancel/error-reporting for its
worker. The Rust core owns the image model registry, output storage, SQLite,
config, and IPC.

## 2. Lifecycle

```
Idle -> Probe Variant -> Queued -> Loading -> Sampling (progress) -> Encoding
    -> Completed | Cancelled | Failed -> Idle
```

- **Probe Variant** runs once per app session (and again after a failed probe or
  a variant failure). There is no in-app control to retry Vulkan once CPU is
  recorded; the chat "Try GPU acceleration again" button does not affect images.
  It replaces `/health` polling,
  because per-job mode has no long-lived server.
- **Loading** starts at spawn and ends at the first parsed progress line.
- **Encoding** covers VAE decode, file write, metadata stripping, and the move
  out of staging. Step 5 IPC mapping: the supervisor's `Decoding`, `Saved`,
  and `Complete` events have no section 9 contract kind and are dropped;
  the frontend stays in its last `progress` state through encoding and the
  single `completed` event fires only after finalization succeeds. No
  encoding kind was invented. The Create screen covers this
  window UI-only: once the reducer sees the final progress step
  (`step == total`, still `running`), it derives a `finishing` flag and
  the screen shows an indeterminate "Finishing..." with no percentage
  and no time estimate until the terminal event (see section 9 Step 6
  notes).

State transitions surface to the frontend as typed events so the UI can show
plain-language status ("Loading model...", "Generating...", "Running locally").

## 3. SdCliImageProvider specifics

### Spawn and supervision

- The worker is a **direct child** of the Tauri process, spawned by the Rust
  core and assigned to the existing Windows Job Object
  (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) at spawn time. Force-killing Omnira
  kills the worker.
- Created with `CREATE_NO_WINDOW`, null stdin, and piped stdout/stderr. No
  console is ever visible. No `cmd.exe` wrapper.
- The child environment sets the same Vulkan loader layer filters as
  `llama-server` (see [packaging-process-model.md](packaging-process-model.md)
  section 1), never written to the global environment.
- Output path is a per-job staging directory chosen by the core (section 6).
- The prompt and negative prompt are written to private per-job temp files
  and passed with `--prompt-file` / `--negative-prompt-file` (both verified
  in the spike); the prompt never appears in the process argument vector.
  The files are deleted on every exit path (success, failure, cancel) via
  an RAII guard in the supervisor.
- The worker is always spawned with `--disable-image-metadata`, so saved
  PNGs embed no prompt text (ADR 0002 D8; verified in the spike).
- The worker opens **no listening socket**. There is no port and no API key in
  per-job mode.

### Variant probe ("health gating")

- Order: Vulkan, then CPU (AVX2). Phase 6 CUDA routing for Chat has landed;
  CUDA for the image worker still follows the Phase 6 distribution decision
  (ADR 0002 D6) and is not fetched today.
- The probe runs the pinned binary with `--version` and checks the exit
  status. A variant that fails to start, or whose first real job fails
  before sampling with a device/backend error, falls back once to the next
  variant. The working variant is recorded in config as
  `preferred_image_runtime_variant`, mirroring the chat runtime's
  `preferred_runtime_variant` (a recorded CPU preference is tried first,
  then Vulkan). Only the bundled `runtimes/sd-<variant>/sd-cli.exe` and dev
  `binaries/sd-<variant>/sd-cli.exe` candidates count; a slot holding only
  `.gitkeep` is not an installed runtime.
- A successful Vulkan probe does not prove a GPU is in use. On a computer with
  no Vulkan driver, the pinned Vulkan `sd-cli` starts and computes on the CPU
  without failing, so no fallback happens and the variant stays `vulkan`.
  Advanced Diagnostics says this next to the variant.
- Generation is not offered (`image_generate` rejects with `RuntimeMissing` or
  `RuntimeFailedToStart`) until a variant has probed successfully.

### Concurrency

- **One active image job at a time.** A second `image_generate` while a job is
  active is rejected; the UI disables the action.
- Image and chat may coexist. Starting an image job does **not** unload the
  chat model. If the worker fails with memory exhaustion, the error maps to
  `InsufficientMemory` at any phase (sampling or decode); its image-surface
  suggested action covers both causes: unload the chat model if it is
  running, or try a smaller image size (see
  [design-principles.md](design-principles.md) section 3).
- A large job under VRAM pressure can instead finish many times slower with
  no error (Step 7 finding F4). An in-app warning is later work and is not
  implemented. The Step 8 candidate's static timing note is not a memory
  check, a warning triggered by load, or a reason to unload chat.

### Progress

- The Step 3 supervisor (`image_runtime.rs`) parses the pinned `sd-cli`
  output into typed events: `loading`, `sampling {step, total, eta}`,
  `decoding`, `saved`, and `complete`. Step 5 maps these onto the section 9
  IPC event. Sampling events are forwarded throttled to at most about 10
  per second (the final step always gets through).
- Progress arrives as `\r`-delimited ANSI bars (`ESC[K` or a bare `[K` left
  in captures) at two rates: `3.15s/it` for the first step, then `it/s`.
  The parser is incremental (partial chunks split mid-line are buffered).
  The `steps=N` total on the `sampling started` line is authoritative:
  only bars whose total equals it, before `sample completed`, are
  sampling bars. Tensor-load bars also occur after `sampling started`
  (lazy loading, `…/686`) and after `sample completed` (VAE loading,
  `140/140`); those are ignored as sampling (pre-start tensor bars map
  to the single `loading` event), and `decoding` is emitted exactly once
  at `sample completed`. There is no stall timeout: a cold first step
  legitimately takes ~32 s on the spike host, and CPU generations run for
  minutes.
- All other stdout is discarded unread. stderr is kept only as a bounded
  (4 KiB, oldest dropped) tail for classifying failures into a small enum
  (missing runtime, model load failure, out of memory, backend-init
  failure, output-write failure, unknown), and it is never logged verbatim
  because it may echo the prompt (section 8).
- The progress parser is covered by fixture tests using the spike's
  verbatim lines per pinned build; a format change fails CI, not users.

### Cancellation

- `image_cancel` terminates the worker process. The target is that the
  process is gone and the job is `cancelled` within **2 seconds** (the
  supervisor terminates the process and confirms exit, bounded by 2 s; the
  spike measured 284-660 ms).
- The job's staging directory is removed. No partial image is kept.
- The per-job prompt files are deleted on cancel (and on every other exit
  path) by the supervisor's RAII guard.
- Cancellation during **Loading** behaves the same way. Cancelling is
  idempotent: setting the cancel token more than once is a no-op.

### Future server mode (not shipped)

`sd-server` may replace per-job mode only under the conditions in ADR 0002 D3.
If it does, it inherits every `llama-server` rule: spawned with an explicit
`127.0.0.1` bind, a reserved loopback port (port-race retry up to 3 attempts),
a per-session secret generated in memory and never persisted or logged,
`/health`-style gating, and `UnauthorizedLocalRequest` for rejected requests.
The webview still never talks to the worker (ADR 0002 D4); the key stays in the
Rust core.

## 4. Generate request

v1 request fields (validated in the Rust core before spawn):

| Field | Notes |
|---|---|
| `model_id` | Image model registry id; must exist, be present on disk, and be a supported architecture |
| `prompt` | Required, non-empty |
| `negative_prompt` | Optional |
| `width`, `height` | Multiples of 64 within 64..=2048 for every v1 architecture (Step 6, enforced in the Rust core before the job claim/staging/spawn and mirrored in the Create form hints and the mock backend); defaults: 512 for SD 1.x/2.x, 1024 for SDXL. No narrower numeric per-architecture min/max is documented anywhere (contract, ADR 0002, or spike evidence), so the general 64..=2048 range is retained for all architectures rather than inventing tighter limits -- see the Step 6 notes in section 9 |
| `steps` | Bounded (supervisor: 1..=100); architecture-specific defaults (Turbo variants use few steps) |
| `cfg_scale` | Bounded (supervisor: 0..=30, finite) |
| `seed` | Optional; random when absent (generated by the supervisor inside `0..=i32::MAX` so the used seed is known), and the used seed is recorded |
| `sampler` | Restricted to an allowlist supported by the pinned build (the supervisor carries the pinned build's `--help` sampling-method list) |

Arguments are passed to `sd-cli` as a discrete argument vector, never through
a shell. Prompts travel via `--prompt-file` / `--negative-prompt-file`
(verified in the spike) and `--disable-image-metadata` is always passed,
which resolves the ADR 0002 tradeoff about the prompt appearing in the
process command line: it never does.

## 5. Error taxonomy

Image errors use the same shared taxonomy as [chat-provider.md](chat-provider.md)
section 6: every user-facing failure maps to exactly one code, carrying an
internal code, a friendly message, a suggested action, technical detail for
Advanced Diagnostics, and a log entry. The two Phase 7 codes below were
introduced in the Rust taxonomy (and `docs/design-principles.md`) by the
Step 3 supervisor PR; their friendly copy lives in `errors.rs` and is
mirrored in `src/lib/ipc.ts`. Out-of-range generate requests rejected by
supervisor validation before spawn map to `GenerationFailed` with the
offending field named in the prompt-free detail. Friendly copy is
surface-aware: image-path errors use the image-surface wording in
[design-principles.md](design-principles.md) section 3 for the codes whose
shared copy names chat concepts (one code, one copy per surface; the chat
surface is unchanged). Failure classification is phase-aware: a
backend-init classification only applies before sampling begins (it maps
to `RuntimeFailedToStart` and permits the one Vulkan-to-CPU fallback);
after sampling begins the same markers map to `GenerationFailed` with no
fallback, while memory-exhaustion markers map to `InsufficientMemory` in
every phase.

**Device lost during sampling (Step 7 finding F5)** without a recognized
memory error stays `GenerationFailed` with no CPU fallback. A lost device can
also mean a driver reset or a fault, so
reporting it as memory would sometimes be wrong. The image-surface action for
`GenerationFailed` suggests a smaller image size, which covers the memory case.
Out-of-memory markers that the worker prints only to stdout are still not
classified. F5 remains partly verified: the original fatal decode output was
not captured. See the [maintainer decisions](evidence/phase7-step7-manual-checks.md#maintainer-decisions-2026-12-23).

| Code | Meaning in image context | Normalized by |
|---|---|---|
| `RuntimeMissing` | Bundled `sd-cli` variant not found | Rust core |
| `RuntimeFailedToStart` | No variant probed successfully, spawn failed, or backend-init failure before sampling began | Rust core |
| `ModelFileMissing` | Registered image model file moved or deleted | Rust core |
| `ModelFormatInvalid` | Header sniff failed (not safetensors/GGUF, corrupt, or excluded format such as `.ckpt`) | Rust core |
| `ImageModelUnsupported` | Valid file, but the architecture is outside v1 scope (for example FLUX, SD3) | Rust core |
| `ModelLoadFailed` | Worker started but could not load the model | Rust core |
| `InsufficientMemory` | Worker failed with GPU or system memory exhaustion | Rust core |
| `GenerationCancelled` | User cancelled the job | Rust core |
| `GenerationFailed` | Worker failed after sampling began | Rust core |
| `OutputWriteFailed` | Output could not be written, stripped, or moved (disk full, permissions) | Rust core |
| `BackendUnavailable` | Rust core or image subsystem not reachable when expected | Rust core |
| `UnauthorizedLocalRequest` | Server mode only (not shipped) | Rust core |
| `UnknownRuntimeError` | Anything unclassified | Rust core |

Unlike chat, there is no frontend streaming module: all image errors are
normalized in the Rust core and delivered as typed command errors or
`failed` events.

## 6. Output storage

Under `%LOCALAPPDATA%\Omnira\` (see
[data-ownership-and-storage.md](data-ownership-and-storage.md)):

| Path | Contents |
|---|---|
| `images\<image_id>.png` | Finished images, owned by Omnira |
| `images\.staging\<job_id>\` | Per-job worker output; never shown to the user |

Write order for a completed job:

1. The worker writes into `images\.staging\<job_id>\`.
2. The core validates the PNG signature and dimensions, removes embedded
   generation metadata (ADR 0002 D8), and writes the final file to
   `images\<image_id>.png`.
3. The core inserts the `images` row in a transaction.
4. The staging directory is removed.

**Startup reconciliation** (before any image IPC is served):

- Delete everything under `images\.staging\`.
- Delete files in `images\` that have no `images` row.
- Rows whose file is missing are reported as missing in the gallery (shown,
  never silently dropped) and can be deleted by the user.

Image model files are **referenced in place**, never copied, moved, or
modified.

Step 4 implementation notes (Rust core storage in `image_storage.rs`; Step 5
startup wiring: reconciliation runs synchronously in `lib.rs` before the
Tauri builder exists -- with the real process start time captured at entry
as the prompt-sweep age gate -- so no image command can be served against
unreconciled state; see section 9 notes):

- The completion pipeline validates the staged PNG chunk-by-chunk (signature,
  CRCs, IHDR dimensions nonzero and matching the request, at least one IDAT,
  terminating IEND, no trailing bytes) and rewrites it keeping only
  render-needed chunks (`IHDR`, `PLTE`, `IDAT`, `IEND`, `gAMA`, `cHRM`,
  `sRGB`, `iCCP`, `tRNS`, CRCs recomputed). All other ancillary chunks are
  stripped -- notably `tEXt`/`zTXt`/`iTXt` (prompt-bearing), `tIME`, `eXIf`,
  and `pHYs` -- even though the worker is already spawned with
  `--disable-image-metadata` (defense in depth, ADR 0002 D8). Write order is
  staged file -> stripped final file (`create_new`) -> `images` row in a
  transaction -> staging removal; any pre-commit failure deletes the created
  final file and the job staging directory and returns `OutputWriteFailed`,
  leaving no partial in `images\`.
- Startup reconciliation also sweeps stale supervisor prompt temp directories
  (`%TEMP%\omnira-image-prompt-<uuid>\`, created by `image_runtime.rs`):
  only exact-name real directories older than process start are removed.
  The repo has no single-instance guard (no single-instance plugin or named
  mutex), so the age restriction protects a concurrent live instance.
  Symlinks/reparse points and regular files with matching names are never
  touched; only counts are logged.

## 7. SQLite additions

Added to `data\omnira.db` with the same `CREATE TABLE IF NOT EXISTS` pattern
the existing schema uses, so opening an existing database is non-destructive.
Jobs are in-memory only; there is no persisted job table.

```sql
CREATE TABLE IF NOT EXISTS image_models (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    file_size_bytes INTEGER NOT NULL,
    format TEXT NOT NULL CHECK (format IN ('safetensors', 'gguf')),
    architecture TEXT NOT NULL CHECK (architecture IN ('sd1', 'sd2', 'sdxl')),
    added_at TEXT NOT NULL,
    last_used_at TEXT
);

CREATE TABLE IF NOT EXISTS images (
    id TEXT PRIMARY KEY,
    model_id TEXT,
    prompt TEXT NOT NULL,
    negative_prompt TEXT,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    steps INTEGER NOT NULL,
    cfg_scale REAL NOT NULL,
    seed INTEGER NOT NULL,
    sampler TEXT NOT NULL,
    runtime_variant TEXT NOT NULL,
    file_name TEXT NOT NULL,
    file_size_bytes INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_images_created ON images(created_at);
```

- The image registry is separate from the chat `models` table, so chat
  registry behavior is untouched.
- `images.model_id` deliberately has no foreign key: removing an image model
  keeps the images that were generated with it.
- `file_name` is relative to `images\`; absolute paths are never stored for
  outputs.

Step 4 header-sniffing heuristics (header bytes only, bounded):

- Rejected outright with `ModelFormatInvalid`: `.ckpt` / `.pt` / `.pth` by
  extension, and zip/pickle magic under any name (pickle is never loaded).
- Safetensors: the 8-byte little-endian header length must be non-zero,
  <= 16 MiB, and within the file (checked before allocation); the JSON header
  must hold 1..=10000 tensors with sane shapes. FLUX (`double_blocks.` /
  `single_blocks.`), SD3 (`joint_blocks.`), or Qwen/modelspect-named files,
  and valid safetensors with no LDM `input_blocks.` structure (diffusers /
  multi-component layouts), map to `ImageModelUnsupported`. SDXL is detected
  by a second text encoder (`conditioner.embedders.1.`), the pooled embedding
  (`label_emb.` / `add_embedding.`), a 2048 cross-attention context dimension,
  or modelspec naming SDXL. Otherwise SD 1.x vs 2.x is decided by the
  cross-attention context dimension (`attn2.to_k`/`to_v` shape: 768 -> SD 1.x,
  1024 -> SD 2.x; all candidates must agree), with text-embedding shapes and
  modelspec as fallbacks. Turbo variants map to their base architecture.
- GGUF: metadata plus tensor names/shapes (tensor data never read; dimension
  matching is order-insensitive because GGUF stores dims innermost-first),
  using the same FLUX/SD3/SDXL/context signals. A valid LLM GGUF (for example
  `general.architecture = "llama"`) with no diffusion signals is rejected with
  `ImageModelUnsupported` -- the chosen code: the file is a valid GGUF, its
  architecture is simply outside v1 image scope. No diffusion signal and no
  architecture metadata at all is `ModelFormatInvalid`.

## 8. Deletion flows

| Action | Effect |
|---|---|
| Delete image | Delete the `images` row, then the file. If the file delete fails, the next startup reconciliation removes it. |
| Clear all images | Same as above for every row, then remove any remaining files under `images\`. Blocked while a job is active (the Step 4 storage function takes an explicit `image_job_active` flag for the Step 5 IPC layer to enforce). |
| Remove image model | Remove the `image_models` row only. The model file is never deleted; images generated with it are kept. |
| Uninstall | Unchanged: user data under `%LOCALAPPDATA%\Omnira\` is preserved unless the user opts to remove it. |

Delete and clear also run the [SQLite purge](data-ownership-and-storage.md#6-deletion-and-retention-mvp).
In the Step 8 candidate, Settings shows the images location read-only and
says that prompts are saved with each image in the local database.

## 9. IPC contract

Commands follow the existing snake_case naming; the job event follows the
existing `chat-stream:{stream_id}` pattern.

### Commands

| Command | Returns | Notes |
|---|---|---|
| `image_runtime_status` | Status, working variant, fallback reason | Variant shown only in Advanced Diagnostics |
| `list_image_models` | Image model entries with status (ok / missing / invalid / unsupported) | |
| `add_image_model(path)` | Image model entry | Header sniff before insert; in place only |
| `remove_image_model(id)` | `()` | Registry row only; cancels an active job using that model |
| `rename_image_model(id, name)` | `()` | Display name only |
| `image_generate(request)` | `job_id` | Rejects if a job is active or validation fails |
| `image_cancel(job_id)` | `()` | Idempotent |
| `list_images` | Image metadata, newest first | No pixel data |
| `image_read(id)` | `data:image/png;base64,...` | The only path pixels take to the webview |
| `delete_image(id)` | `()` | |
| `clear_images` | `()` | |

### Event: `image-job:{job_id}`

A discriminated union on `kind`:

| `kind` | Payload |
|---|---|
| `queued` | -- |
| `loading` | -- |
| `progress` | `step`, `total` |
| `completed` | `image_id` |
| `cancelled` | -- |
| `failed` | Normalized error (section 5) |

Every job ends with exactly one of `completed`, `cancelled`, or `failed`.
Frontend handlers switch exhaustively on `kind` with a `never` check in the
default branch.

Step 5 implementation notes (Rust core in `image_jobs.rs` + `commands.rs`;
nothing visible calls these commands until the Step 6 hidden route):

- **One active job.** A second `image_generate` while a job is active is
  rejected with a typed `GenerationFailed` ("an image job is already
  active") and spawns nothing. Image jobs never touch the chat runtime:
  starting one does not unload the chat model, and chat is unaffected.
- **Generate order.** Claim the single slot, probe-gate, resolve
  `model_id` (unknown id -> `ModelFileMissing`), check the file and its
  read-time sniff status (`Missing` -> `ModelFileMissing`, `Invalid` ->
  `ModelFormatInvalid`, `Unsupported` -> `ImageModelUnsupported`),
  supervisor `validate_request`, create the per-job staging directory,
  spawn `run_job` in the background, return `job_id` immediately. Every
  rejection releases the slot and emits no events. The background task
  emits `queued`, maps supervisor `Loading`/`Sampling` to
  `loading`/`progress`, drops `Decoding`/`Saved`/`Complete`, and emits
  `completed{image_id}` only after `finalize_staged_image` succeeds (and
  `last_used_at` is touched). Staging is removed on every path.
- **Probe session state.** The variant is probed once per app session
  (serialized, then cached) and `image_runtime_status` reports the cached
  variant; generation rejects with the probe's `RuntimeMissing` /
  `RuntimeFailedToStart` until a variant probes OK. A job failing with
  `RuntimeMissing`/`RuntimeFailedToStart` invalidates the cache, so the
  next generate (or status) re-probes. The variant appears only in
  `image_runtime_status`, never in job events (the `images` row's recorded
  `runtime_variant` metadata from Step 4 is unchanged).
- **Optional client `job_id`.** The section 4 request may carry an
  optional `job_id` (canonical UUID); when supplied it is used and
  returned as-is -- mirroring the client-generated `chat-stream:{stream_id}`
  pattern so the webview can subscribe before invoking -- otherwise the
  core generates one. The return value is always the effective job id.
- **Exactly one terminal.** A RAII terminal guard is constructed before
  the background spawn; normal paths finish through it, and a panic or
  task abort before any terminal path emits exactly one `failed` from
  `drop`. The guard clears the active slot before emitting, so a listener
  may start the next job immediately. `image_cancel` is idempotent,
  including unknown and already-finished ids.
- **Reconciliation gating (chosen: synchronous at startup).**
  `reconcile_image_storage` runs synchronously in `lib.rs` before the
  Tauri builder is created, with the real process start time; the job
  manager is then created already-reconciled. If reconciliation itself
  fails, the manager stays unreconciled and every image command rejects
  with `BackendUnavailable`. There is no serve-before-reconciled window.
  Only the initial DB read of image file names can fail the whole
  reconcile (logged prompt-free as `image.storage.reconcile_failed`
  with the error code only, in the app log and therefore Diagnostics);
  per-item filesystem failures (locked files, unreadable directories)
  are skipped, reconcile still returns Ok, commands stay enabled, and
  leftovers are swept on the next startup. `image_runtime_status`
  answers Ok in both degraded shapes so Diagnostics can tell them
  apart: `storage_reconciled=false` with a `BackendUnavailable` last
  error when reconciliation failed, versus `storage_reconciled=true`
  with `available=false` and the probe error when no runtime variant
  works. There is no in-session retry -- the flag is set only by the
  synchronous startup pass, so recovery requires a restart. Chat and
  runtime commands never consult this gate and are unaffected.
- **`image_read` limits.** The stored `file_name` is resolved strictly
  inside `images\` (Step 4 validation), the entry must be a regular
  non-symlink file canonically inside `images\`, and the
  `MAX_IMAGE_READ_BYTES` ceiling (32 MiB, `image_jobs.rs`) is enforced
  from metadata before reading. A missing file is a typed
  `ModelFileMissing`; the row remains and is listed as `missing`.
- **Removal/clear seams.** `remove_image_model` cancels an active job
  using that model before deleting the registry row (images and the model
  file are kept). `clear_images` passes the real job-active flag to the
  Step 4 storage function, which refuses while a job is running.
- **Shutdown.** The window-destroyed path cancels the active job and
  awaits its task (bounded, then abort) so the supervised worker is
  confirmed gone; the Job Object remains the backstop.
- **Capabilities.** No capability change: like the existing app commands,
  these are in-process Tauri commands reached only via `invoke` under the
  existing `default` capability; no new permission, port, or key exists.

Step 6 implementation notes (hidden dev-only Create route on `main`; the
Step 8 candidate replaces this route and gate):

- **Route and gate.** The Create screen (`pages/Create.tsx`) is reached
  only by the exact location hash `#/create`, only when the compile-time
  `import.meta.env.DEV` gate is on (`lib/createRoute.ts`), and only via a
  dynamic import in `App.tsx`. Both dev flows (`tauri dev` and browser
  mock mode under `vite dev`) have `DEV` true; a production frontend
  build folds the gate to false and tree-shakes the screen, the dynamic
  import, and the gate strings out of the bundle (verified by searching
  the production build output for Create screen strings). The screen is
  the first caller of the commands above, using only the Step 5
  `ipc.ts` wrappers, `listenImageJob`, and `reduceImageJobEvent`, with a
  client-supplied `job_id` (subscribe before invoke). Generate is
  disabled from click until a terminal event; a backend
  `GenerationFailed` rejection surfaces the normalized friendly copy and
  keeps all form values. Prompts live only in form state: never in
  localStorage, the URL, or the console, and the gallery never displays
  stored prompts. `storage_reconciled=false` and runtime-missing states
  show the status error's friendly copy with generation disabled; the
  runtime variant is never named on this screen.
- **Per-architecture bounds (Step 6).** Width/height must be multiples
  of 64 within 64..=2048 (`image_jobs.rs::validate_dimensions_for_architecture`),
  enforced before the slot claim, staging creation, spawn, and any
  event, with a prompt-free typed `GenerationFailed` naming the field.
  (The read-only model/bounds peek therefore runs before the runtime
  probe gate; the probe still gates the spawn under the claim, and the
  bounds are re-checked during preparation.)
  Bounds table (the exactly-documented part is the multiples-of-64 rule
  and the defaults; no narrower numeric per-architecture range is
  documented in this contract, ADR 0002, or the spike evidence, so the
  general range is retained for every architecture):

  | Architecture | Multiple | Min | Max | Default |
  |---|---|---|---|---|
  | `sd1` | 64 | 64 | 2048 | 512 |
  | `sd2` | 64 | 64 | 2048 | 512 |
  | `sdxl` | 64 | 64 | 2048 | 1024 |

  The supervisor's own wider floor (multiples of 8, same range) still
  applies underneath. Open questions for a later step: whether SD 1.x/
  2.x should cap below 2048, whether SDXL should floor above 64, and
  whether any architecture needs a different multiple -- none of these
  is answered by current docs or spike evidence.
- **Finishing (UI-only).** Because the contract has no
  Decoding/Saved kinds, the gap between the final progress step and the
  `completed` event (which fires only after finalize) would otherwise
  look frozen at 100%. The Step 6 reducer derives `finishing` purely
  from already-received events (`step == total` while still `running`),
  and the screen shows an indeterminate "Finishing..." -- no percentage,
  no time estimate -- until the terminal arrives. Adequacy note: the
  real gap length is unmeasured until the Step 7 real CPU run (VAE
  decode plus PNG strip/finalize can take far longer on CPU than the
  near-instant mock gap); if Step 7 shows a long finishing window, the
  copy may need revisiting, but no new IPC event kind is implied here.

- **Opt-in integration harness (Step 7 Item 24).** `apps/desktop/src-tauri/tests/image_integration.rs`
  is an `#[ignore]`d, fail-closed harness that runs real generations through the supervisor
  (`image_runtime::run_job`) on the requested variant when the operator points
  `OMNIRA_TEST_IMAGE_MODEL` at a local SD 1.x checkpoint and supplies a neutral prompt primarily via
  `OMNIRA_TEST_IMAGE_PROMPT_FILE` (fallback: `OMNIRA_TEST_IMAGE_PROMPT`; never hardcoded, never logged).
  Default runs do not execute it: `cargo test --locked --lib` and the non-`--ignored` CI
  `image_integration` step report it as ignored, it never downloads, references the
  checkpoint in place, verifies the pinned `sd-cli` commit, writes output only to a TEMP
  directory it removes, and byte-exactly restores `settings.json` after temporarily forcing
  `preferred_image_runtime_variant` (the database is never touched). Forcing it with
  `--ignored` without the prerequisites fails loudly instead of passing. Exact commands,
  gating semantics, and scenarios (Vulkan/CPU happy paths, cancel during sampling) are in
  the test file header; run results are recorded in
  [phase7-step7-manual-checks.md](evidence/phase7-step7-manual-checks.md) Item 24.

Step 8 implementation notes (unmerged Windows acceptance candidate only):

- **Navigation.** Create is a normal `Screen` between Chat and Models. The
  `#/create` hash, `lib/createRoute.ts`, and the `import.meta.env.DEV` gate are
  gone.
- **Mounting.** Create mounts on its first visit and then stays mounted, because
  it owns the job's event listener and Cancel. It is not mounted at launch,
  which would probe the runtime and load the gallery for users who only chat.
  Each return refreshes status, models, and gallery and keeps the form.
- **Layout.** Steps, CFG scale, seed, and sampler are inside collapsed Advanced
  options.
- **Diagnostics.** `diagnostics_snapshot` and the export carry `images_dir` and
  `image_runtime` (the section 9 status shape) from
  `ImageJobManager::cached_status`, which never probes. Advanced Diagnostics
  calls `image_runtime_status` once per visit and on Refresh; its 5 s poll reads
  only the cached value, because failed probes are not cached and polling them
  would start `sd-cli` every time.
- **Isolation.** Create is the only screen that generates, reads, or deletes
  images. Advanced Diagnostics may call `image_runtime_status` only.
  `imageIpcIsolation.test.ts` enforces this.
- **Prompts (Step 7 finding F1).** The prompt and negative prompt belong in
  the local `images` row. Item 11 excludes `omnira.db`, `-wal` and `-shm` only
  while the record exists. This does not exempt deleted prompts from the
  purge check. If Omnira is killed mid-job, the next launch sweeps leftover
  prompt files.

## 10. Privacy and security

- **No network.** The worker makes no network calls and opens no listening
  socket; the full flow works with networking disconnected. Verified by the
  spike and again by the done criteria.
- **No downloads.** No runtime or model is ever downloaded; `sd-cli` variants
  ship in the installer from pinned, checksum-verified artifacts.
- **Models in place.** Never copied, moved, or modified; removal never deletes
  the file.
- **Prompt-free logs.** Logs record job lifecycle, variant, timings, sizes,
  and error codes only. Never prompts, negative prompts, or raw worker output.
- **Diagnostics export** includes image runtime status and recent error codes;
  prompts are never included, and paths are redacted by default.
- **Saved images carry no prompt** (ADR 0002 D8).
- **Webview isolation.** The webview reaches the image subsystem only through
  the typed commands above (Layer 1 in
  [local-security-boundary.md](local-security-boundary.md)). CSP is unchanged:
  images render from `data:` URLs, already allowed by `img-src 'self' data:`.
- **UI copy.** Main UI says "Running locally"; variant names (Vulkan, CPU,
  later CUDA) appear only in Advanced Diagnostics.
