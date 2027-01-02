# Since v0.1.0-alpha

- **Baseline tag:** `v0.1.0-alpha` (2026-07-27, `0558aec`)
- **Baseline on main:** `fe4b95c` (#85); Step 8 is a separate, unmerged candidate
- **Audience:** maintainer and invited testers preparing the next internal tag
- **App versions on `main`:** still `0.1.0` in `apps/desktop/package.json`,
  `apps/desktop/src-tauri/tauri.conf.json`, and
  `apps/desktop/src-tauri/Cargo.toml`. This document does **not** bump them.

Phase 6 CUDA routing for the existing ChatProvider has landed on `main`
(optional runtime; CUDA binaries remain opt-in). Phase 7 image generation is
in progress with Create hidden. See [roadmap.md](roadmap.md) and
[capability-map.md](capability-map.md). This is not a tagged release and does not replace
[release-notes-0.1.0-alpha.md](release-notes-0.1.0-alpha.md).

## Proposed next tag

Working name **`v0.1.1-alpha`**; the maintainer picks the number when tagging.

An internal Windows alpha cut from `main` before #78 includes the chat and
storage changes below, **not Create**. Leave the `0.1.0` version fields as-is until someone cuts the tag
and rebuilds the installer; bump them in that tagging change if the artifact
name should match (`Omnira_0.1.1_x64-setup.exe` vs the current
`Omnira_0.1.0_x64-setup.exe` in the QA checklist).

Do not treat this as a public alpha. The unsigned-installer / SmartScreen
limitation from `v0.1.0-alpha` still applies.

## Candidate only: Create (Phase 7, not shipped)

Do not include this section in release copy until [Windows acceptance](evidence/phase7-step8-release-acceptance.md)
is complete and #78 is merged.

- **New Create screen.** Add an image model file you already have, type a
  prompt, and generate an image. Omnira runs a bundled stable-diffusion.cpp
  worker once per image. Nothing leaves the computer, and no network port is
  opened.
- **Models:** single-file SD 1.x, SD 2.x, and SDXL in `.safetensors` or
  compatible `.gguf`, used in place. Omnira does not download models.
- **While it runs:** step progress and Cancel. You can switch screens and come
  back to a running job.
- **Gallery:** images are kept in `%LOCALAPPDATA%\Omnira\images\` across
  restarts, with delete and clear all. Removing an image model keeps its file
  and its images.
- **Privacy:** prompts are saved with each image in the local database. They
  are never written to logs, diagnostics exports, or the image files.
- Settings shows the images folder. Advanced Diagnostics identifies the selected
  image runtime ("Vulkan runtime" or "CPU mode"), not measured GPU utilization.

Known limits:

- Image creation gets much slower when graphics memory is nearly full. On an
  8 GB card, SDXL at 1024x1024 took about 49 seconds normally and nearly 12
  minutes with a chat model and other GPU apps loaded.
- 2048x2048 SDXL can fail on 8 GB cards. Choose a smaller size.
- On CPU, expect minutes per image.
- Once Omnira remembers CPU for images, there is no in-app control to retry the
  GPU. The chat "Try GPU acceleration again" button does not affect images.
- On a computer without a Vulkan driver, Advanced Diagnostics can show Vulkan for
  images even though the work runs on the CPU.
- Text-to-image only. No image editing, and no images in Chat.

## Changes on `main`

### SQLite deletion

- Deleting or clearing conversations or images purges deleted text from the
  local database and write-ahead log. Startup also purges old leftovers.
  This does not erase backups or drive snapshots.

### CUDA for Chat (Phase 6)

- On NVIDIA machines, Chat can use a CUDA `llama-server` first, then Vulkan,
  then CPU. Advanced Diagnostics names the selected runtime variant. Check
  the OS GPU monitor and runtime logs separately to confirm actual GPU use.
- **The default installer does not include the CUDA runtime.** It is used only
  when a build was packaged with it (`fetch-llama-server.ps1 -IncludeCuda`).
  Create does not use CUDA.

### Engine control and honesty

- **Unload / Cancel:** Chat header and the in-use Models row can unload a ready
  model, cancel a load that is still starting, or stop the engine after a
  start error.
- **No console window** when `llama-server.exe` starts (`CREATE_NO_WINDOW`).
- **Startup stderr** (bounded) is captured while the engine is starting and
  folded into failure / fallback reasons in Advanced Diagnostics.
- Status copy is **“Running locally · llama.cpp”**. Chat and Models tooltips
  name only the engine. Variant labels appear only in Advanced Diagnostics.
- CPU fallback notice copy is: *Running on CPU. Responses may take longer on
  this computer.*
- Sending is blocked when the loaded model is gone or no engine is running
  (no “Thinking…” without a model). Removing the in-use model unloads the
  engine and shows a “no longer available” path.
- In-flight generation is kept when you leave Chat and come back (Chat stays
  mounted).

### Vulkan overlay isolation

`llama-server` is spawned with `VK_LOADER_LAYERS_DISABLE=~implicit~` and
`VK_LOADER_LAYERS_ENABLE=*optimus*` so implicit layers from overlays
(Discord, Steam, RTSS, OBS, Overwolf, and similar) are not injected into the
child process. Scoped to that process only. Needs Vulkan loader ≥ 1.3.234;
older loaders treat the variables as a no-op.

### Branding and theme

- Window, taskbar, Start menu, and installer use the Omnira ring icon instead
  of the stock Tauri icon.
- Light theme applies immediately from Settings (no restart) and persists
  across relaunch. Contrast and focus treatment were tightened for light mode.

### Chat and a11y polish

- Assistant and user messages are selectable; Ctrl+C copies the selection.
- Code blocks have a keyboard-accessible copy control.
- Escape stops generation; a length-cutoff notice can appear; chat scroll
  sticks to the bottom while you are following the stream.
- Delete conversation uses an in-app confirm dialog.
- Composer labels, reduced motion, and focus-visible row actions.

### Docs (not installer-facing)

- [capability-map.md](capability-map.md) is the navigation / status index.
  Phase 6 has landed; Phase 7 is in progress with Create hidden on `main`.

### Not user-visible (on `main`, for completeness)

- Dependabot: `postcss` and `browserslist` bumps.
- Vitest coverage for truncation, markdown safety, theme, and mount policy.
- Browser mock backend: Models list refreshes after add (dev/mock only).

## Follow-up PRs

[#29](https://github.com/fusselc/Omnira/pull/29),
[#30](https://github.com/fusselc/Omnira/pull/30), and
[#31](https://github.com/fusselc/Omnira/pull/31) are small copy/docs PRs
that have landed, as have the Phase 6 PRs
([#32](https://github.com/fusselc/Omnira/pull/32) and
[#59](https://github.com/fusselc/Omnira/pull/59)).

Still open: whether CUDA ships in the installer or as an optional acceleration
pack (see "Update strategy" in [roadmap.md](roadmap.md)).

## Re-run before tagging

Full list: [release-qa-checklist.md](release-qa-checklist.md). Priority
re-runs for work landed since `v0.1.0-alpha`:

- **Clean install / uninstall** (sections 1 and 8) on a new NSIS artifact
  built from the tag commit. Confirm the installer still uses the Omnira
  icon (section 4c).
- **Offline first run + local GGUF** (section 2).
- **Model start and chat** (section 3), including:
  - no console / Windows Terminal window
  - “Running locally · llama.cpp” pill and tooltip
  - Stop during generation; stream survives Chat → Models → Chat
  - selectable copy (Ctrl+C)
  - **Unload model** and **Cancel loading**
  - remove the loaded model from Models, then return to Chat
  - Vulkan load with Discord/Steam/RTSS (or similar) running — no
    ErrorDeviceLost
- **Create** (section 3b) only for the Step 8 candidate, not a chat-only tag.
- **CPU fallback notice** (section 4) and “Try GPU acceleration again” in
  Advanced Diagnostics.
- **Theme** (section 4b): switch Light/Dark without restart; persist across
  relaunch.
- **Rename / delete** (section 5): in-app delete confirm.
- **Persistence** (section 6) and **orphan `llama-server.exe`** on normal
  and forced close (section 7).

Record evidence for the exact installer tested. Earlier timings are context,
not sign-off on a new build.
