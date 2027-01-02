# Packaging and Process Model

Packaging is a first-class architecture decision. End users must never install
Python, run pip, use a terminal, start services manually, or edit config files.

## 1. Process model

One installed application, one process tree:

1. The user launches Omnira (a single Tauri executable; the Rust core is inside
   this process -- there is no sidecar backend).
2. On model selection, the Rust core reserves a free loopback port, generates a
   per-session api-key in memory, and spawns the bundled `llama-server` as a
   direct child process with `--host 127.0.0.1 --port <port> --api-key <key>`.
   The child is created with `CREATE_NO_WINDOW` (no console window, ever) and
   null stdin/stdout; there is no `cmd.exe` wrapper and no helper process.
   The child environment sets `VK_LOADER_LAYERS_DISABLE=~implicit~` and
   `VK_LOADER_LAYERS_ENABLE=*optimus*` so globally registered overlay Vulkan
   layers (Discord, Steam, RTSS/MSI Afterburner, OBS, Overwolf) are not
   injected into this headless compute process. Those variables are never
   written to the user's global environment. Disable filters run before
   enable filters, so NVIDIA Optimus stays available on dual-GPU laptops.
   Layer filtering requires Vulkan loader >= 1.3.234; older loaders ignore
   the variables (harmless no-op).
3. The child is assigned to a Windows Job Object with
   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` at spawn time, guaranteeing cleanup even
   if Omnira crashes or is force-killed.
4. The Rust core polls `/health` until the runtime is ready, then enables chat.
5. In the Step 8 candidate, each image starts one `sd-cli` child process under the same Job
   Object, with no console window and no listening socket. It exits when the image
   is done or cancelled. See [image-provider.md](image-provider.md) section 3.
6. Selecting a different model, pressing **Unload model** / **Cancel loading**
   (Chat header or Models screen), removing the loaded model from Omnira, or
   quitting stops the child; quitting Omnira shuts down the entire tree.

No fixed ports. No port files. No orphaned processes. No visible consoles.

### Verifying the hidden-console behavior on Windows

CI runs on Linux and cannot exercise Win32 process creation, so verify by hand
on a Windows machine after building or installing:

1. Load a model from the Models screen. No console or Windows Terminal window
   may appear at any point, including during a Vulkan -> CPU fallback.
2. In Task Manager, `llama-server.exe` appears under `omnira.exe` (one instance
   per loaded model) and has no associated console window.
3. Press **Unload model** (Chat header) or **Cancel loading** while a model is
   still starting: `llama-server.exe` disappears from Task Manager within a
   second and Chat shows the no-model empty state.
4. Remove the loaded model on the Models screen: same result as step 3.

## 2. Bundled runtime

Three llama-server variant slots exist; Vulkan and CPU are pinned and
bundled by default:

- **Vulkan x64** -- Vulkan runtime for NVIDIA, AMD, and Intel (shipped).
  Selecting this executable does not prove GPU offload.
- **CPU x64 (AVX2)** -- universal fallback (shipped).
- **CUDA x64** -- Phase 6 slot. Tauri maps `binaries/cuda` -> `runtimes/cuda`.
  The official CUDA 12.4 pair for the pinned release is pinned in
  `scripts/packaging/fetch-llama-server.ps1` (llama zip + cudart zip, SHA-256
  verified fail-closed, cudart DLLs merged into `binaries/cuda/`), but the
  fetch script downloads it only with `-IncludeCuda`: whether CUDA ships
  bundled or as an optional acceleration pack is still the open distribution
  decision (see "Update strategy" in [roadmap.md](roadmap.md)), and the pair
  is ~660 MB. Do not invent checksums or commit binaries.

Selection: when a CUDA `llama-server.exe` is present on disk **and** the
Rust core detects an NVIDIA GPU (DXGI adapter probe), selection is CUDA
then Vulkan then CPU; otherwise Vulkan then CPU. A Settings runtime-path
override never counts as CUDA-binary presence. On spawn/health-check
failure (missing/old drivers, missing cudart DLLs), fall back to the next
variant automatically and record the working variant in config. Clearing a
recorded CPU preference ("Try GPU acceleration again") retries the
higher-priority GPU variants.

Current pin: llama.cpp release tag `b9859`
(commit `4fc4ec5541b243957ae5099edb67372f8f3b550e`). Artifact names and SHA-256
checksums are recorded in `THIRD_PARTY_LICENSES` and in the packaging script.

### Phase 7 image worker (stable-diffusion.cpp)

Per [ADR 0002](adr/0002-image-provider-worker.md) D6, the installer bundles
the Vulkan and CPU `sd-cli` variants; the fetch script downloads both by
default (`-SkipSd` fetches chat runtimes only):

- **Vulkan x64** -- `sd-master-1f84309-bin-win-vulkan-x64.zip`.
- **CPU x64 (AVX2)** -- `sd-master-1f84309-bin-win-cpu-x64.zip`, the pinned
  AVX2 build: runtime-dispatched `ggml-cpu-*.dll` backends including
  `ggml-cpu-haswell.dll` (the AVX2 variant), rather than a separate
  `-avx2` archive.

Both are from the pinned `master-1218-1f84309` release recorded in
[phase7-spike.md](evidence/phase7-spike.md), SHA-256 verified fail-closed by
the same fetch script (a tampered download aborts the script and is
deleted). Extraction keeps only `sd-cli.exe` and its DLLs — `sd-server.exe`
is pruned (ADR 0002 D3 ships no listening server). Tauri maps
`binaries/sd-vulkan` -> `runtimes/sd-vulkan` and `binaries/sd-cpu` ->
`runtimes/sd-cpu`. The upstream CUDA 12 sd artifacts from the same release
are reference-only (measured in the spike evidence, ~1 GB combined) and are
not fetched; they follow the Phase 6 distribution decision above. The Phase
7 supervisor (`image_runtime.rs`) is wired to image IPC on `main`; Create
stays a hidden dev-only route. The supervisor resolves
`runtimes/sd-<variant>/sd-cli.exe` bundled resources first,
then the dev `binaries/sd-<variant>/` layout, probes with `--version`
(Vulkan, then CPU, respecting the recorded working variant), and spawns
per-job workers into the Job Object with `CREATE_NO_WINDOW` and the Vulkan
layer filters from section 1. A slot holding only `.gitkeep` never counts
as installed.

NSIS installer size delta (measured 2026-12-11 on this branch, two Tauri
builds of identical code with the CUDA slot empty in both; only the sd
resources populated in the second): 17,916,252 bytes (17.086 MiB) baseline
vs 46,851,176 bytes (44.681 MiB) with the sd worker — a delta of
**+28,934,924 bytes (+27.594 MiB)**. Extracted payload: `sd-vulkan`
92,404,736 bytes + `sd-cpu` 51,156,480 bytes; combined download zips
53,169,483 bytes.

## 3. Runtime acquisition -- binaries are never committed

**Do not commit `llama-server`, `sd-cli`, or model files to git.** This is
enforced via `.gitignore` and review.

Runtime binaries are acquired exclusively through
`scripts/packaging/fetch-llama-server.ps1`, which:

1. Downloads the pinned release artifacts from the official llama.cpp and
   stable-diffusion.cpp GitHub releases (sd artifacts unless `-SkipSd`;
   CUDA llama artifacts only with `-IncludeCuda`).
2. Verifies each artifact against its expected SHA-256 checksum.
3. **Fails closed on mismatch:** if verification fails, the script exits with
   an error and removes the unverified download. The build must refuse to
   bundle or distribute the runtime until a valid checksum matches the pinned
   artifact. No silent fallback, no partial packaging.
4. Extracts the binaries into `apps/desktop/src-tauri/binaries/` (gitignored)
   for bundling as Tauri resources.

Dev mode uses the same script, or a user-supplied runtime path via Settings.

## 4. Installer

- Tauri bundler producing an **NSIS installer** for MVP alpha.
  **MSI is deferred** until after alpha; NSIS is sufficient for early releases.
- NSIS installs per-machine under `Program Files\Omnira`; runtime/user data
  remains separate under `%LOCALAPPDATA%\Omnira\`.
- The installer includes: the Omnira executable, both llama-server variants and
  their DLLs, the sd-cli Vulkan and CPU variants and their DLLs (see the
  measured size delta above), `THIRD_PARTY_LICENSES`, and LICENSE.
- No network access is required at install time or first run. The installer
  uses `webviewInstallMode: skip` and does not download WebView2. **Release
  notes must state that the WebView2 runtime is a prerequisite**; alpha targets
  current Windows systems where WebView2 is already present.
- Uninstall removes the application; user data under `%LOCALAPPDATA%\Omnira\`
  is preserved unless the user opts to remove it.
- The repeatable alpha validation sequence lives in
  [alpha-readiness-checklist.md](alpha-readiness-checklist.md), including NSIS
  artifact validation, offline-after-install testing, fresh install/relaunch
  validation, diagnostics redaction review, orphan-process testing, release
  notes preparation, and tag creation.
- Installer/offline validation should prove the installed app can launch, select
  a local GGUF in place, start the managed `llama-server`, produce a chat
  response, close and reopen with conversation history intact, and repeat the
  flow without network connectivity after installation.

## 5. No silent downloads

Omnira does not download llama-server, models, or runtime dependencies at
runtime in MVP. The runtime ships in the installer; models are files the user
already has.

## 6. Code signing (pre-alpha checklist item)

Before public alpha, evaluate Windows code signing for the installer and the
main executable: certificate type (EV vs. standard OV), cost, and CI signing
workflow. Unsigned installers trigger SmartScreen warnings. Code signing should
be evaluated before public alpha, but it does not block internal alpha testing
unless maintainers explicitly make it a release gate.

### Decision, 2026-07-19 (internal alpha)

- **Internal / private alpha:** ship **unsigned** NSIS builds. SmartScreen
  warnings are an accepted limitation for maintainer and invited-tester
  installs. Do not purchase EV/OV certificates solely to unblock internal
  validation.
- **Public alpha / wider distribution:** revisit purchase of an OV or EV code
  signing certificate and CI signing before publishing installers for general
  download. Until then, release notes must state that the installer is unsigned
  and may show SmartScreen prompts.
- Evidence: this dated decision in packaging-process-model.md; checklist item
  marked verified for the *evaluation* gate (purchase deferred).

## 7. Orchestrator implementation

The MVP orchestrator is the **Rust core inside Tauri**, not a separate service.
See [ADR 0001](adr/0001-rust-tauri-core-orchestrator.md) for why an earlier
Python/FastAPI + PyInstaller sidecar was not implemented.
