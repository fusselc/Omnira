# Phase 7 Step 7 -- Manual Acceptance Runbook (real generation)

Status: **runbook only**. This document prepares the Step 7 end-to-end manual
run described in [phase7-implementation-plan.md](phase7-implementation-plan.md)
(Step 7) against the contract in [image-provider.md](image-provider.md) and
[ADR 0002](adr/0002-image-provider-worker.md). It changes no application code,
generates no image, and downloads nothing. The real run is executed later by a
maintainer on a maintainer machine; its results belong in a separate evidence
file (`docs/evidence/phase7-step7-manual-checks.md`, created by that run, not
by this PR).

Base for this runbook: `main` at
`587b3b15391b4c6f638087de9abaab91329d7469` (PR #67 squash, Step 6 hidden
dev-only Create route).

## 0. Rules for the whole run

1. **Prompt discipline.** Use only the neutral test prompt instructed here:
   `cobalt hippopotamus lantern` (negative prompt: leave empty, except Item 11
   where the negative prompt is `purple elephant accordion`). These phrases are
   deliberately distinctive so the operator can search for them locally and
   record only hit **counts**. Never copy either phrase into the evidence
   file, screenshots, commit messages, or PR text. Screenshots must crop out
   or mask the prompt fields. Evidence refers to them only as "the runbook
   neutral prompt" / "the runbook neutral negative prompt".
2. **No other prompts.** Do not substitute a personal or improvised prompt.
   If a generation needs different wording to be meaningful, stop and record
   that as a finding instead.
3. **Real-data writes are intentional in the real run — back up first.**
   Unlike a readiness pass, this run writes to
   `%LOCALAPPDATA%\<user>\Omnira\` (registry rows, generated images, logs,
   settings such as `preferred_image_runtime_variant`). Item P2 backs these
   up; Item 25 restores or records them deliberately.
4. **Models are referenced in place.** Never copy, move, rename, or modify a
   checkpoint file. The one temporary exception is Item 14a (rename aside,
   then restore) and the sd-cli slot renames in Items 15/19 — each names its
   restore step and verification.
5. **One job at a time, exactly one terminal event per job.**
   `completed` / `cancelled` / `failed` — never two, never none.
6. **Record counts, timings, sizes, and error codes only.** No prompt text,
   no raw worker stdout/stderr, no unredacted user paths in evidence
   (`<user>` redaction; `E:\Models\...` paths contain no user name and may be
   recorded as-is).
7. **Close third-party GPU consumers before the Tier A baselines.**
   At readiness time two Perplexity `llama-server.exe` (CUDA) processes were
   resident on the GPU. Note every GPU process present in Item P4 and keep
   the set constant within each item; change it only where an item says to.

## Recommended execution order

Run in this order (execution sequence only; item numbering is unchanged):

Order: P1, P2, P3, P4, P5, P6, P7, 1, 2, 3, 4, 16, 5, 6, 7, 11, 12, 20, 14, 8, 9, 10, 13, 17, 18, 15, 19, 21, 22, 25.

1. P1–P7 — prerequisites in order (P2 backup before any writes).
2. Items 1, 2, 3, 4 — add models in place, SD 1.5 happy path, no-console check.
3. Item 16 — SDXL baseline before Items 5–7: those cancels use SDXL jobs, and Item 13 needs an SDXL-generated gallery image.
4. Items 5, 6, 7 — cancel during loading / sampling / decode, against the proven SDXL job.
5. Items 11, 12 — full-job prompt secrecy, then second-job rejection while a job is active.
6. Item 20 — offline / no-network run, while generation is proven; networking off for this item only.
7. Item 14 (14a–14d) — error taxonomy; any renames/fixtures restored before the force-kill items.
8. Items 8, 9 — back-to-back: Item 9 depends on Item 8's deliberate leftovers; do not clean up between them.
9. Item 10 — persistence across a normal relaunch, after reconciliation.
10. Item 13 — delete / clear-all / remove-model, after Item 16 (SDXL gallery image) and after the relaunch in Item 10.
11. Items 17, 18 — after the baselines, as they change GPU residency: chat loaded (17), then the 2048 probe (18).
12. Items 15, 19 — last among generation items: both rename `sd-cli` binaries aside.
13. Items 21, 22, 25 — UI copy audit, chat regression, cleanup/evidence pack last.

Before Items 3 and 16, and again before Item 18, close the third-party GPU
consumers from P4 (at readiness: two Perplexity `llama-server` processes)
and re-snapshot with `nvidia-smi`. Item 19 forces CPU by renaming the Vulkan
`sd-cli` aside; the recorded `preferred_image_runtime_variant` then tries
CPU first, so later runs can stick on CPU — hence the explicit
restore-and-recheck step at the end of Items 15 and 19.

Dependencies to stage before the named item:

- Image already in gallery: Items 10, 13.
- Chat model loaded: Item 17.
- Networking off: Item 20.
- Files renamed aside and restored: Items 14a, 14b, 15, 19.
- Settings modified: Item 19; possibly Items 1 and 2 (a generation records
  the working variant).

Open items outside this run order (neither is in the run order above):

- Item 23 stays BLOCKED-BY-SEQUENCE: blocked until Step 8 un-gates Create in
  release builds; not PASS/FAIL here.
- Item 24 is tracked separately: its opt-in integration harness needs its
  own PR or a signed deviation recorded in the evidence file; Step 7
  acceptance stays open until one exists.

## P. Prerequisites

### P1. Code and build baseline

Exact steps:

1. `git checkout main ; git pull origin main` — confirm HEAD is the base
   above (or record the actual SHA and re-check this runbook against it).
2. From `apps/desktop`: `cargo test --locked --lib` is run from
   `apps/desktop/src-tauri`; `npm test` and `npm run build` from
   `apps/desktop`.
3. Search the production build output for route leakage:
   `rg "#/create" apps/desktop/dist` and `rg "Finishing" apps/desktop/dist`
   must both return no matches.

Observe: test counts, build success, zero search hits.

Pass: all three commands succeed; counts recorded (readiness baseline on
2026-12-12: 126 Rust lib tests, 77 frontend tests, production bundle clean);
zero `#/create` / `Finishing` hits in `dist`.
Fail: any test/build failure, or any hit — stop, record, do not proceed.

### P2. Back up real data (before anything writes)

Exact steps:

```powershell
$bak = "$env:TEMP\omnira-step7-backup-2026-12-12"
New-Item -ItemType Directory -Force $bak | Out-Null
Copy-Item "$env:LOCALAPPDATA\Omnira\config\settings.json" $bak -ErrorAction SilentlyContinue
Copy-Item "$env:LOCALAPPDATA\Omnira\data\omnira.db" $bak -ErrorAction SilentlyContinue
Get-FileHash "$bak\*" -Algorithm SHA256
```

(Use the actual run date in the folder name.)

Observe: backup file names and SHA-256 hashes recorded (hashes only).

Pass: both files copied (or their absence recorded) and hashes recorded.
Fail: backup copy errors — stop; do not run against the only copy.

### P3. SD binaries present and pinned

Exact steps:

```powershell
& "E:\Omnira\apps\desktop\src-tauri\binaries\sd-vulkan\sd-cli.exe" --version
& "E:\Omnira\apps\desktop\src-tauri\binaries\sd-cpu\sd-cli.exe" --version
```

Observe: both outputs verbatim. Readiness baseline: both printed
`stable-diffusion.cpp version unknown, commit 1f84309`, matching the pinned
`master-1218-1f84309` release (see
[packaging-process-model.md](packaging-process-model.md) section 2 and
[evidence/phase7-spike.md](evidence/phase7-spike.md)).

If either binary is missing, the supported fetch path is the packaging
script (SHA-256 fail-closed; never `-IncludeCuda` for this):

```powershell
powershell -ExecutionPolicy Bypass -File scripts/packaging/fetch-llama-server.ps1
```

Run it only with explicit maintainer approval (it downloads), then repeat
this item. Never fetch with `-IncludeCuda` for Step 7.

Pass: both `--version` outputs show commit `1f84309`.
Fail: missing binary after an approved fetch, wrong commit, or non-zero
exit — record and stop (generation items cannot run).

### P4. Hardware and GPU-process snapshot

Exact steps (read-only):

```powershell
nvidia-smi --query-gpu=name,memory.total,memory.used,memory.free,driver_version,compute_cap --format=csv
nvidia-smi --query-compute-apps=pid,process_name,used_memory --format=csv
$env:VK_LOADER_LAYERS_DISABLE="*"; vulkaninfo --summary   # GPU0 lines only
Get-CimInstance Win32_ComputerSystem | ForEach-Object { "RAM_GB=$([math]::Round($_.TotalPhysicalMemory/1GB,2))" }
Get-Process llama-server,sd-cli,omnira -ErrorAction SilentlyContinue
```

Notes: `vulkaninfo --summary` without the loader layer-disable failed at
readiness time with overlay-layer warnings and `ERROR_DEVICE_LOST`
(Epic/Twitch/RTSS/OBS overlays); with `VK_LOADER_LAYERS_DISABLE="*"` it
reported GPU0 `NVIDIA GeForce RTX 2070`, `apiVersion 1.4.357`,
`driverVersion 621.47.0.0`. Omnira's supervisor sets its own Vulkan layer
filters for the worker (see [image-provider.md](image-provider.md) section
3); the env var above is only for this diagnostic query, not for the app.
Readiness baseline: RTX 2070 8192 MiB total, 2182 MiB used / 5825 MiB free,
driver 621.47, 15.77 GB RAM, C: 47.4 GB free, E: 137 GB free.

Observe: GPU name, VRAM total/used/free, driver, Vulkan apiVersion, RAM,
and the PID/name of every GPU compute process (especially any
`llama-server` besides Omnira's own, and any `sd-cli`).

Pass: snapshot recorded; no `sd-cli` running before Item 1.
Fail: a stray `sd-cli` already running — record PID and stop to identify
its owner first.

### P5. Model candidates (already sniffed at readiness)

Use the app's own header sniff results; do not re-derive architecture by
hand. Readiness classification (throwaway harness in a scratch worktree
calling `image_storage::sniff_image_model`, header-only, deleted after):

| File (in place, never copied) | Size | Sniff result |
| --- | --- | --- |
| `E:\Models\stable-diffusion\v1-5-pruned-emaonly.safetensors` | 4,265,146,304 B (3.97 GiB) | `Safetensors`, `sd1` — supported plain checkpoint |
| `E:\Models\stable-diffusion\sd_xl_base_1.0.safetensors` | 6,938,078,334 B (6.46 GiB) | `Safetensors`, `sdxl` — supported plain checkpoint |
| `E:\Models\lmstudio-community\Bonsai-27B-GGUF\Bonsai-27B-Q1_0.gguf` | 3,803,452,576 B | `ImageModelUnsupported` — chat LLM GGUF, rejected (used by Item 15c) |

No `.safetensors`/`.ckpt` SD checkpoint was found under Downloads,
Documents, `%LOCALAPPDATA%\Omnira`, or LM Studio folders (only tiny voice
`.safetensors` files, sniff-rejected as unsupported). No download is needed
or permitted for this run.

Pass: both supported checkpoints exist at the paths above with the recorded
sizes. Fail: missing/size mismatch — record actuals; do not substitute
another checkpoint without re-running the sniff classification and recording
it.

### P6. Open the hidden Create route (dev build only)

Exact steps:

1. From `apps/desktop`, launch the dev app:
   `npm run tauri:dev`
2. Reach exactly `#/create` in the **Tauri window** (no navigation entry
   exists). Try in order, and record which method worked:
   - M1: WebView devtools in the dev window (right-click Inspect, or the
     devtools shortcut if available), console: `location.hash = '#/create'`.
   - M2: CDP attach (the pattern used by the Step 3 evidence): start the dev
     app from a shell where
     `$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9223"`
     is set, attach a CDP client to the WebView2 target, and evaluate
     `location.hash = '#/create'`.
   - M3 (last resort): a merged Tauri config kept **outside the repo**
     (under `%TEMP%`) that sets the dev URL to the Vite dev server URL with
     the `#/create` fragment, passed with `tauri dev --config <tempfile>`.
     The app syncs the hash on load, so the fragment selects the route.
     Delete the temp config afterwards.
3. Confirm the Create screen (model picker, prompt, Generate) renders and
   that the sidebar still shows no Create entry.

Do **not** use a plain browser `vite dev` page for any generation item:
browser mode is the in-memory mock backend and never spawns `sd-cli`.
Opening `#/create` there proves only the mock UI (acceptable as a route
smoke check, never as generation evidence).

Observe: Create screen visible in the Tauri window; sidebar unchanged.

Pass: Create reachable in the Tauri dev window by a recorded method
(M1/M2/M3), with no tracked file modified.
Fail: no method reaches the route — record as a blocker finding
(route unreachable in `tauri dev` without devtools/CDP is itself a Step 7
result); do not edit tracked files to force it open.

### P7. Evidence capture helpers (set up once, use in every item)

Process poller (separate PowerShell window; records counts/handles only):

```powershell
$sw = [Diagnostics.Stopwatch]::StartNew()
$present = 0; $nonzero = 0
while (-not (Test-Path "$env:TEMP\omnira-step7\stop")) {
  $p = Get-Process sd-cli -ErrorAction SilentlyContinue
  if ($p) { $present++; if ($p.MainWindowHandle -ne 0) { $nonzero++ } }
  Start-Sleep -Milliseconds 75
}
"present=$present nonzeroHandle=$nonzero elapsed_ms=$($sw.ElapsedMilliseconds)"
```

App log tail (prompt-free by design; still only excerpt `image.*` lines,
with `<user>` redaction):

```powershell
$log = Get-ChildItem "$env:LOCALAPPDATA\Omnira\logs\omnira-*.log" | Sort-Object LastWriteTime -Desc | Select-Object -First 1
Get-Content $log.FullName -Tail 200 | Select-String "image\."
```

Network check during a job (sd-cli PID from the poller/`Get-Process`):

```powershell
netstat -ano | Select-String " $pidOfSdCli "
```

Prompt search (operator-local; record only the count, per scope):

```powershell
rg -a -c -F "hippopotamus" "$env:LOCALAPPDATA\Omnira\logs"
```

Run one search per token, per scope (logs, app-data dir text files, staging
dir, saved PNG, `%TEMP%\omnira-image-prompt-*` pattern). Evidence records
the counts table only — never a matching line.

PNG chunk inventory (chunk type names only; header walk, no prompt output):

```powershell
$bytes = [IO.File]::ReadAllBytes($pngPath); $off = 8; $types = @()
while ($off + 8 -le $bytes.Length) {
  $len = ($bytes[$off] -shl 24) + ($bytes[$off+1] -shl 16) + ($bytes[$off+2] -shl 8) + $bytes[$off+3]
  $types += [Text.Encoding]::ASCII.GetString($bytes, $off+4, 4)
  $off += 12 + $len
  if ($types[-1] -eq "IEND") { break }
}
$types -join ","
```

Pass (setup): poller and log-tail commands run without error.
Fail: fix the helper before Item 1; do not start generation blind.

## Items

Each item states exact steps, what to observe, evidence to capture
(prompt-free), and a pass/fail criterion. Times are wall-clock from the
operator's stopwatch unless a tool timestamp is named.

### Item 1 — Add the SD 1.5 model in place; defaults 512x512

Steps: In Create, use the model file picker to add
`E:\Models\stable-diffusion\v1-5-pruned-emaonly.safetensors`. Observe the
registry entry/status and the width/height defaults it applies. Record the
file size and last-write time before and after.

Observe: entry appears with status ok; defaults become 512x512; checkpoint
file size/mtime unchanged.

Evidence: model file name, recorded byte size, status, applied defaults.

Pass: added in place, status ok, defaults 512x512, file untouched.
Fail: rejected, wrong defaults, or file modified.

### Item 2 — Add the SDXL model in place; defaults 1024x1024

Steps: As Item 1 for `sd_xl_base_1.0.safetensors`. Observe defaults switch
to 1024x1024 on selection, and back to 512x512 when SD 1.5 is re-selected.

Observe: entry status ok; defaults 1024x1024 for SDXL only.

Evidence: file name, size, status, defaults per architecture.

Pass: as observed above. Fail: SDXL rejected or defaults wrong.

### Item 3 — Full SD 1.5 Vulkan job through Create (happy path)

Steps: Select SD 1.5, type the runbook neutral prompt (empty negative),
leave steps/cfg/sampler at defaults, seed empty. Click Generate. Start the
P7 poller at click. Do not touch anything until a terminal state shows.

Observe: Queued/Loading ("Loading model...") → "Generating... Step n of N"
with moving bar → "Finishing..." → "Done."; result image displayed; gallery
gains one entry. No console window appears at any point (poller
`nonzeroHandle` stays 0). Variant names do not appear on this screen.

Evidence: timestamps of each screen state, total duration, used seed
(number only, from the gallery row after completion), output byte size,
poller counts, `nvidia-smi` used/free before and after.

Pass: completes with the full state sequence, exactly one terminal state,
no console window, image visible in Create and gallery.
Fail: hang (>10 min without a terminal state), crash, console window,
missing/partial image, second terminal state.

### Item 4 — No console window, dedicated observation (Step 3 check 1, live)

Steps: Repeat a short SD 1.5 job (steps 5) with the poller running and the
desktop visible (Omnira window not covering the whole screen). Screenshot
(kill tool, prompt fields out of frame/masked) once during Loading and once
during Sampling.

Observe: no `sd-cli` console window in either screenshot; poller
`present > 0` with `nonzeroHandle = 0`.

Evidence: poller counts, screenshot file names, worker PID(s) observed.

Pass: worker present across polls, zero non-zero main-window handles, no
console in screenshots. (Step 3 scratch-harness baseline: PASS, 121/121
polls handle 0.)
Fail: any poll with a non-zero handle or any visible console.

### Item 5 — Cancel during loading, under 2 s (Step 3 check 2a, live)

Steps: Start an SDXL job (longer load). As soon as "Loading model..." shows,
note the time and click Cancel. Keep the poller running until `sd-cli` is
absent, then 2 s more.

Observe: screen ends "Generation stopped."; `Get-Process sd-cli` empty;
no new gallery entry; staging dir for the job removed; no
`omnira-image-prompt-*` temp dir remains for this job.

Evidence: click→absent milliseconds, terminal-state duration, staging and
prompt-temp counts before/after.

Pass: `sd-cli` absent < 2000 ms after the click, exactly one terminal
(cancelled), no partial image, no prompt-temp leftovers.
(Step 3 baseline: 428 ms.)
Fail: ≥2000 ms, surviving worker, partial/stray output, hang.

### Item 6 — Cancel during sampling, under 2 s (Step 3 check 2b, live)

Steps: Start an SD 1.5 job with steps 20. Wait until the readout reaches at
least step 5, note time, click Cancel, poll as in Item 5.

Observe: as Item 5 (terminal cancelled, worker gone, no partial image).

Evidence: step reached at click, click→absent milliseconds, counts as
Item 5.

Pass: absent < 2000 ms at step ≥ 5, exactly one terminal.
(Step 3 baseline: 377 ms at `sampling:5/20`.)
Fail: as Item 5.

### Item 7 — Cancel during decode/"Finishing", exactly one terminal

Steps: Start an SDXL Vulkan job (spike VAE decode measured 1.9–7.8 s). When
the screen first shows "Finishing..." (final step reached), note the time
and click Cancel immediately. Poll until no `sd-cli`, then 2 s more.

Observe: whether the single terminal is `cancelled` (worker terminated
during decode) or `completed` (finalize had already committed before the
cancel landed) — record which, with the Finishing→terminal dwell in
milliseconds. No gallery entry may appear if the terminal is cancelled;
exactly one image/staging outcome consistent with the terminal.

Evidence: dwell to terminal, terminal kind, gallery count delta, staging
count, prompt-temp count.

Pass: exactly one terminal within 2 s of the click (or, if decode/finalize
finishes first, `completed` with one valid image and no worker), no orphan,
no partial image, no hang. Record the race outcome honestly — either
terminal is acceptable; two terminals, none, or a stray partial is not.
Fail: hang, orphan `sd-cli`, double terminal, partial image in gallery.

### Item 8 — Force-kill `omnira.exe` mid-job leaves no worker (Step 3 check 3, live)

Steps: Start an SD 1.5 job (steps 20). At step ≥ 3 run
`taskkill /F /IM omnira.exe` from the other PowerShell window. Poll
`Get-Process sd-cli` every 250 ms for 5 s. Repeat once with a kill during
Loading if time permits (Step 3 covered both).

Observe: `sd-cli` absent quickly after the kill (Job Object kill-on-close)
and still absent 2 s later. Note: prompt-temp dirs from the killed session
are expected to remain (a force-killed host cannot run its RAII cleanup) —
count them, do not delete them yet; Item 9 needs them.

Evidence: kill→absent milliseconds per kill, still-absent confirmation,
leftover prompt-temp dir count and staging dir count/contents (names only,
with uuids truncated).

Pass: no surviving `sd-cli` in either kill; absences recorded.
(Step 3 baselines: 438 ms mid-sampling, 488 ms mid-load.)
Fail: any `sd-cli` alive >2 s after the kill.

### Item 9 — Reconciliation on next launch after force-kill

Steps: Without deleting anything from Item 8, relaunch the dev app
(`npm run tauri:dev`, same `#/create` method as P6). After the Create
screen loads, count again: staging leftovers under
`%LOCALAPPDATA%\Omnira\images\.staging\`, prompt-temp dirs matching
`%TEMP%\omnira-image-prompt-*`, gallery entries vs files in `images\`.

Observe: startup reconciliation (synchronous, before any image IPC is
served) deletes everything under `images\.staging\`, deletes row-less
files in `images\`, flags missing-file rows as missing (never silently
drops them), and sweeps prompt-temp dirs older than this process start
(the killed session's dirs qualify; a concurrently running second
instance's dirs must not be touched — do not run a second instance during
this item).

Evidence: before/after counts for staging, prompt-temp dirs, `images\`
files, gallery rows; app-log `image.*` lines from startup (codes/counts
only).

Pass: staging empty, killed-session prompt-temp dirs gone, no partial
image in gallery, pre-kill completed images unchanged.
Fail: any killed-session leftover survives the relaunch, a live image is
missing/altered, or the app fails to become ready. If leftovers survive,
record counts as the failure evidence and only then remove them manually.

### Item 10 — Persistence across a normal relaunch (done criterion 3)

Steps: With at least one completed image in the gallery, quit the app
normally (window close), relaunch, and reopen `#/create`.

Observe: the image is still in the gallery and displays; a file for it
exists under `%LOCALAPPDATA%\Omnira\images\`.

Evidence: gallery count before/after, file count in `images\` (names/count
only), restart timestamps.

Pass: identical gallery after relaunch. Fail: image lost or row/file
mismatch.

### Item 11 — Full-job prompt secrecy: logs, argv, PNG (Step 3 check 4, live)

Steps: Run one full SD 1.5 job with the runbook neutral prompt **and**
negative prompt. During sampling, capture the worker command line 10+
times (read-only):

```powershell
Get-CimInstance Win32_Process -Filter "Name='sd-cli.exe'" | Select-Object -ExpandProperty CommandLine
```

(record only counts: captures containing `--prompt-file`,
`--negative-prompt-file`, `--disable-image-metadata`, and captures
containing either distinctive token — never the line itself). After it
completes: (a) run the P7 token searches over logs, the app-data directory,
the staging area, the saved PNG, and the prompt-temp pattern; (b) run the
PNG chunk inventory on the saved image; (c) tail the app log and keep only
`image.*` lines.

Observe: argv uses prompt files, never inline prompt text; token counts
are zero in every scope except the local database (`data\omnira.db` and its
`-wal` file), where the stored `images` rows hold the prompts by design
(finding F1, decided at Step 8); PNG chunks are render-needed types only
(`IHDR`, `PLTE`, `IDAT`, `IEND`, `gAMA`, `cHRM`, `sRGB`, `iCCP`, `tRNS`
per contract) with no `tEXt`/`zTXt`/`iTXt`; log lines carry
variant/steps/dimensions/seed/sizes/codes only.

Evidence: counts table per scope per token, argv-flag counts, chunk-type
list, filtered log lines (paths redacted).

Pass: zero token hits in all scopes other than the database, argv counts
consistent, no text chunks.
(Step 3 baseline: 0 hits, 51/51 argv captures prompt-file based.)
Fail: any hit outside the operator's own helper files, prompt text in
argv, or a prompt-bearing chunk. Any hit in *evidence screenshots* also
fails this item.

### Item 12 — Second-job rejection while active (live UI + single worker)

Steps: Start a job. While it is active: (a) observe the Generate button
state and try to start another job from the form; (b) count `sd-cli`
processes. Wait for the terminal state, then start another job normally.

Observe: Generate stays disabled from click until the terminal event
(backend-level typed rejection of a concurrent `image_generate` is already
unit-covered; the live observable is the disabled action plus exactly one
worker process). After the terminal, a new job can start.

Evidence: worker PID count during the active job, Generate disabled
observation, second job's terminal/duration.

Pass: exactly one `sd-cli` throughout, no second spawn, next job after
terminal works. Fail: second worker spawned, or Generate re-enables
mid-job.

### Item 13 — Delete, clear-all, remove-model semantics (done criterion 4)

Items are numbered by topic, not strict execution order: this item assumes
an SDXL-generated image exists, so run the Item 16 job before it if needed.
Steps: (1) Delete one gallery image; confirm its row/file are gone after a
relaunch. (2) Remove the SDXL image model entry; confirm the model file in
`E:\Models\stable-diffusion\` is untouched (size/mtime) and SDXL-generated
images remain in the gallery. Re-add SDXL afterwards if later items need
it. (3) Start a job
and observe Clear-all is disabled while active; after the terminal, use
Clear all and confirm rows and files are removed (relaunch check).

Observe: deletions take effect in UI, on disk, and after relaunch; model
file never deleted; images survive model removal.

Evidence: before/after counts (rows implied by gallery, files on disk),
model file size/mtime before/after.

Pass: all three semantics hold. Fail: file without row (or row without
file not flagged missing), model file touched, images lost on model
removal, clear-all usable mid-job.

### Item 14 — Error taxonomy, live spot checks (done criterion 6, part 1)

Run each sub-check independently; restore between sub-checks.

- 14a Missing model file: rename the SD 1.5 checkpoint aside (same folder,
  `.moved-for-step7` suffix), open Create, attempt to generate with that
  entry. Observe: status shows missing and/or the friendly
  `ModelFileMissing` copy, exactly one code, no spawn. Restore the name
  immediately; verify size/mtime unchanged.
- 14b Invalid file: create a 16-byte garbage `.safetensors` under `%TEMP%`
  (`[IO.File]::WriteAllBytes("$env:TEMP\omnira-step7-corrupt.safetensors",
  [byte[]](0..15))`), add it via the picker. Observe:
  `ModelFormatInvalid` friendly copy, no registry row. Delete the temp
  fixture afterwards.
- 14c Unsupported file: add the chat GGUF from P5 via the picker. Observe:
  `ImageModelUnsupported` friendly copy ("SD 1.x, SD 2.x, or SDXL"), no
  registry row.
- 14d Bounds validation: with SDXL selected, try width 2112 (above the
  2048 cap) and width 1000 (not a multiple of 64). Observe: field error,
  no spawn, no worker, form values kept.

Evidence per sub-check: friendly copy shown (paraphrase codes only), worker
process count (must be 0 new spawns), restore confirmations.

Pass: each maps to exactly the named code/copy with no spawn (14d) or no
registry row (14b/14c), and restores verified. Fail: crash, spawn on
invalid input, wrong/multiple codes, prompt echoed in any error.

### Item 15 — Missing runtime maps cleanly (done criterion 6, part 2; optional)

Steps (maintainer-only, restore-verified): rename the dev-slot
`binaries\sd-vulkan\sd-cli.exe` **and** `binaries\sd-cpu\sd-cli.exe` aside
(`.moved-for-step7`), open Create, attempt a generate. Observe:
`RuntimeMissing`/`RuntimeFailedToStart` friendly copy, Generate
unavailable/rejected, no worker. Restore both names and re-run both
`--version` probes (P3). Also read the recorded `preferred_image_runtime_variant` in the settings file and, if changed from the P2 backup value, restore it (read-only check; do not hand-edit unless needed to restore it).

Evidence: copy shown, restore + `--version` outputs.

Pass: clean typed refusal with both binaries restored bit-identical names.
Fail: crash/hang, or a binary not restored. Skip only with a recorded
reason; an installed-build re-check belongs to Item 23.

### Item 16 — SDXL Vulkan job at 1024x1024 (Tier A baseline)

Steps: Close third-party GPU consumers found in P4. Snapshot `nvidia-smi`.
Run SDXL at defaults (1024x1024, steps 20) with the neutral prompt; poll
with P7 plus a `WorkingSet64` sample of the worker every ~5 s. Snapshot
`nvidia-smi` during sampling and after completion.

Observe: load → sampling (slow first step is expected) → Finishing → Done;
single terminal.

Evidence: phase timestamps, total duration, VRAM used/free at
before/during/after, peak worker working set, output size.

Spike context (same host, headless): SDXL Vulkan warm totals ~43 s,
tensor load ~5 s, VAE decode 1.9–7.8 s.

Pass: completes through Create with one terminal; numbers recorded.
Fail: `ModelLoadFailed`/`InsufficientMemory` or crash on an otherwise
empty 8 GB GPU — either is a real finding against the Tier A expectation
(ADR 0002 D7: NVIDIA 8 GB+ → SDXL at 1024x1024 on Vulkan); record the exact
code/copy and VRAM snapshot rather than retrying until it passes.

### Item 17 — Memory with a chat model loaded (coexistence)

Steps: (1) Snapshot GPU processes. (2) Load the maintainer's usual chat
model in Chat and confirm a chat reply works. (3) Without unloading it, run
an SD 1.5 Vulkan job (Item 3 settings). (4) Still loaded, attempt the SDXL
1024x1024 job (Item 16 settings). Snapshot `nvidia-smi` before/during/after
each. (5) Send another chat message to prove chat survived.

Observe: per contract section 3, starting an image job must not unload the
chat model; a memory-exhaustion failure must surface as exactly
`InsufficientMemory` with the "unload the chat model and try again"
suggested action, with chat intact afterwards.

Evidence: chat model name/size (no path user name), VRAM snapshots,
per-job outcome/code, post-job chat reply success.

Pass: SD 1.5 completes alongside chat; SDXL either completes alongside
chat **or** fails with the single typed `InsufficientMemory` outcome above
and chat still works — both are passes; a crash, hang, orphan, silent
chat unload, or unmapped error is a fail. Record which outcome occurred;
do not treat a typed SDXL refusal as a pass for Item 16.

### Item 18 — 2048-cap usability probe (SDXL)

Steps: (1) Bounds: 2048x2048 accepted by the form (worker spawns), 2112 and
a non-multiple rejected per Item 14d. (2) One bounded attempt: SDXL
2048x2048, steps 4, neutral prompt, chat unloaded, third-party GPU
consumers closed. Poll VRAM/RAM; stopwatch the whole attempt with a hard
operator abort at 15 minutes (Cancel, then record).

Observe: completes, or ends in one typed memory/generation error with
friendly copy; app stays responsive throughout.

Evidence: outcome/code, duration, peak VRAM/RAM observed, terminal kind.

Pass: completes, **or** clean typed refusal with no crash/orphan/hang and
a responsive app (2048x2048 SDXL on 8 GB is a usability probe, not a
guaranteed success — see the open bounds questions in
[image-provider.md](image-provider.md) section 9). Fail: crash, orphan,
silent hang past the abort, corrupted gallery/database state.

### Item 19 — CPU job and "Finishing..." dwell (Step 6 open question)

Purpose: the contract notes the Finishing gap (final progress → `completed`)
is unmeasured on a real CPU run; VAE decode plus strip/finalize can take far
longer on CPU than in mock. This item measures it.

Steps: Temporarily rename the dev-slot Vulkan exe aside
(`sd-vulkan\sd-cli.exe` → `sd-vulkan\sd-cli.exe.moved-for-step7`; dev
builds resolve the `binaries/` slot — if a bundled `runtimes\sd-vulkan\`
copy also resolves in your build, move that one too and record both).
Run SD 1.5 at 512x512, steps 2, neutral prompt. Timestamp three moments:
first "Generating... Step 2 of 2" (last progress), first "Finishing...",
and the terminal state. Restore the Vulkan exe(s) and re-run `--version`.
After restoring, check the recorded `preferred_image_runtime_variant` by
reading the settings file (do not hand-edit unless needed to restore it):
if it differs from the P2 backup value, restore the P2 backup value, then
re-run one short SD 1.5 job confirming Vulkan again before further items.

Context: spike CPU SD 1.5 was 437 s at 20 steps with 33 s VAE decode;
Step 3's 2-step CPU fallback completed in 84 s (pre-parser-fix build).

Observe: "Finishing..." with indeterminate bar and **no percentage/ETA**
for the whole dwell; exactly one terminal; image correct in gallery;
Diagnostics (only there) shows the CPU variant afterwards; Create copy
still only "Running locally".

Evidence: the three timestamps and derived dwells (sampling→Finishing,
Finishing→terminal, total), restored-binary `--version` output.

Pass: dwells recorded, Finishing presentation as above, single terminal,
binaries restored. A dwell >60 s is not an automatic fail but must be
flagged in evidence as a copy-adequacy input for Step 8 (per contract
section 9 Step 6 notes). Fail: frozen "100%" instead of Finishing, hang,
orphan, Vulkan exe not restored.

### Item 20 — Offline run and no worker network (done criteria 7–8)

Steps: Disconnect the machine's active network (Wi-Fi off/unplugged;
note that the dev app's Vite server is loopback-only and unaffected). Run
a full SD 1.5 job. During sampling, run the P7 `netstat` check filtered to
the worker PID, twice (loading and sampling). Reconnect afterwards.

Observe: job completes with networking disconnected; zero netstat entries
for the worker PID (no listening socket, no outbound connections).

Evidence: offline confirmation method, both netstat outputs (counts), job
duration/outcome.

Pass: completes offline, 0 worker network entries both times.
(Step 1 spike baseline: 0 entries for SD 1.5 and SDXL.)
Fail: any worker listener/connection, or offline failure unrelated to a
recorded environment cause.

### Item 21 — UI copy audit (done criterion 11)

Steps: During Items 3/16/19 screenshots and error states (Items 14–15),
inspect all Create-screen text. Open Advanced Diagnostics and note where
the variant is (and is not) named.

Observe: main UI says "Running locally" (status copy); variant names
(Vulkan/CPU) appear only in Advanced Diagnostics, never on Create, in job
events, or in errors shown on Create.

Evidence: screenshot file names + a text checklist (present/absent per
surface).

Pass: no variant name on Create in any observed state. Fail: variant name
leaks to the main UI.

### Item 22 — Chat regression spot-check (done criterion 12)

Steps: After the image items, run the normal chat smoke path: open Chat,
send a message on the maintainer's usual model, confirm streaming reply;
open Models, Settings, Advanced Diagnostics; quit and relaunch once.

Observe: chat works unchanged; the three screens open; no image-subsystem
error blocks chat commands.

Evidence: chat success/failure per step, any error codes seen.

Pass: chat flows work as before the image run. Fail: any chat regression
attributable to the image run (record raw facts; do not fix in this run).

### Item 23 — Installed NSIS build repeat (done criterion 1) — sequenced to Step 8

Sequencing fact: on current `main` the production bundle tree-shakes the
Create route out (P1), and Step 8 un-hides it only after every Phase 7 done
criterion passes. Therefore the "installed NSIS build, without a terminal"
verification **cannot pass before Step 8** and must not be faked by flipping
the DEV gate locally.

Steps when Step 8 produces its release candidate: install the NSIS build
with no terminal/dev setup; add a model in place, generate, view the image
in Create (Items 1/3/16 subset, installed-build form); repeat Items 5–11
core checks only if the Step 8 PR requires them.

Evidence: installer file name/hash, clean-machine/install steps taken,
subset results per item.

Pass: done-criterion-1 flow works end to end on the installed build.
Until Step 8: record Item 23 as **BLOCKED-BY-SEQUENCE** with this paragraph
as the reason — not PASS, not FAIL.

### Item 24 — Opt-in integration harness gap (plan Step 7 acceptance)

The plan's Step 7 acceptance also requires an opt-in integration test that
runs a real generation when an environment variable points at a local image
model (skipped in CI, never downloads) passing on Vulkan and CPU. At the
readiness base (`587b3b1`) no such harness exists in the tree (searched
`apps/desktop/src-tauri` for image/SD opt-in env harnesses: none).

Steps: Before claiming plan Step 7 acceptance complete, either (a) land
that harness in its own PR and run it here with the env var pointing at the
P5 SD 1.5 checkpoint, recording pass/skip behaviour in CI vs locally, or
(b) record an explicit maintainer decision in the evidence file accepting
the manual items above as the substitute, with the deviation stated.

Pass: (a) harness green locally on both variants and visibly skipped in
CI, or (b) signed deviation recorded. Fail: neither — Step 7 acceptance
remains open regardless of manual-item results.

### Item 25 — Cleanup and evidence pack

Steps:

1. Restore setup: confirm every renamed file is back (`--version` probes
   pass for both sd variants; SD 1.5 checkpoint name/size/mtime as P5).
2. Settings: either restore the P2 backup or record the intentional final
   state (including `preferred_image_runtime_variant` if it changed);
   state which, with reason. Never leave a half-restored settings file.
3. Remove temp fixtures (`omnira-step7-corrupt.safetensors`, any
   `.moved-for-step7` stragglers — verify none remain by searching the
   binaries folders and `E:\Models\stable-diffusion\`).
4. Final process check: `Get-Process sd-cli,omnira -ErrorAction
   SilentlyContinue` should list nothing once the app is closed.
5. Write `docs/evidence/phase7-step7-manual-checks.md`: one row per item
   (P1–P7, 1–25) with PASS/FAIL/BLOCKED-BY-SEQUENCE, the exact observed
   numbers/counts/codes, hardware snapshot, and deviations. No prompt text,
   no raw worker output, `<user>`-redacted paths, screenshots masked.
   Link this runbook and the base SHA/PRs (#64 Step 3 evidence, #67 Step 6,
   Step 1 spike evidence).
6. Update `docs/release-qa-checklist.md` Create checks only if/when Item 23
   unblocks at Step 8 — not in the evidence PR for dev-build results.

Pass: evidence file complete per item, restores verified, no stray
processes/fixtures. Fail: missing rows, unrecorded restore state, prompt
text anywhere in the evidence pack.

## Readiness snapshot (2026-12-12, for the operator)

Recorded during runbook preparation on the maintainer machine; re-verify in
P1–P5 rather than trusting it blindly.

- Sync: `main` == `587b3b15391b4c6f638087de9abaab91329d7469` (PR #67 squash);
  merged branch `feat/phase7-create-route` deleted local and remote,
  working tree clean.
- CI on `main` for that SHA: Windows tests success (job 2m40s), CodeQL
  success (longest job 4m12s).
- Local: `cargo test --locked --lib` 126 passed; `npm test` 77 passed;
  `npm run build` succeeded; no `#/create`/`Finishing` strings in `dist`.
- Binaries: both dev-slot `sd-cli.exe` present (1,953,280 B each), both
  `--version` → `stable-diffusion.cpp version unknown, commit 1f84309`.
- Models: SD 1.5 and SDXL plain checkpoints supported in place (P5);
  a chat GGUF and an LM Studio voice `.safetensors` sniff-rejected
  (unsupported), as expected.
- Hardware: RTX 2070 8 GB (2182 MiB used / 5825 MiB free at snapshot, two
  third-party Perplexity `llama-server.exe` GPU processes resident, no
  Omnira chat loaded, no `sd-cli`), driver 621.47, Vulkan 1.4.357 (with
  loader overlays disabled for the diagnostic query), 15.77 GB RAM,
  C: 47.4 GB free, E: 137 GB free.
- Headroom assessment: the card is Tier A (ADR 0002 D7, NVIDIA 8 GB+) and
  the Step 1 spike completed SDXL 1024x1024 on Vulkan three times on this
  host (~43 s each) with no other GPU consumer, so Item 16 has a sound
  baseline. SDXL alongside a loaded chat model is **not** evidenced: with
  ~5.8 GB free at snapshot, combined residency is the open question Item 17
  measures, and a clean typed `InsufficientMemory` there is an acceptable,
  contract-defined outcome — not a license to force the fit.
