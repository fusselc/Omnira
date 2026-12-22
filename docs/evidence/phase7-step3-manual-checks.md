# Phase 7 Step 3 Evidence: Manual Supervisor Checks (No-Console, Cancel, Orphan, Prompt-Free Logs, CPU Fallback)

- **Date:** 2026-12-12 (local, UTC-6)
- **Branch / PR:** `feat/phase7-sd-supervisor`, [PR #64](https://github.com/fusselc/Omnira/pull/64) — head at execution time `aeba596cf5b52a530e101a11340b7460b8481a7e` (confirmed via `gh pr view 64` after `git fetch`; base `main` = `cdb9f09`). The plan named head `ae67bf8`; the fetched PR head was the rebased `aeba596` with the same Step 3 supervisor commit on top of current `main`.
- **Plan:** Phase 7 manual checks (`scratch-trigger`, `check-console-cancel`, `check-orphan-sentinel`, `check-fallback`, `evidence-pr`)
- **Contract:** [docs/image-provider.md](../image-provider.md), ADR 0002 D3/D5/D8, supervisor in `apps/desktop/src-tauri/src/image_runtime.rs` (`run_job(resource_dir, request, cancel, on_event)`)

## 1. Host environment

| Item | Value |
| --- | --- |
| OS | Windows 11 Home, version 10.0.26300 (build 26300), x64 |
| CPU | Intel(R) Core(TM) i7-10750H @ 2.60 GHz (6 cores / 12 logical) |
| RAM | 15.8 GiB |
| GPU | NVIDIA GeForce RTX 2070 (4,293,918,720 bytes reported by Win32), driver 32.0.16.2147; also Intel(R) UHD Graphics present |
| Image model | `E:\Models\stable-diffusion\v1-5-pruned-emaonly.safetensors` (SD 1.5, 4,265,146,304 bytes) |
| sd payloads | Copied from the main checkout's already-fetched `binaries/sd-vulkan` / `sd-cpu` slots into the scratch worktree (both `sd-cli.exe` 1,953,280 bytes) |

## 2. Method (scratch harness, never committed to PR #64)

- Detached scratch worktree under `%TEMP%\omnira-scratch-phase7` at `aeba596`; temporary `manual_sd_job` / `manual_sd_cancel` Tauri commands (static `ImageJobCancel` slot, `manual-sd-progress` events) and a temporary Diagnostics panel section (steps input, Start/Cancel buttons, progress/result readouts) existed **only there** and were discarded with the worktree.
- Trigger env overrides: `OMNIRA_MANUAL_SD_MODEL` (default the SD 1.5 path above), `OMNIRA_MANUAL_SD_PROMPT=ZXQ-SENTINEL-PROMPT-91`, `OMNIRA_MANUAL_SD_NEGATIVE=ZXQ-SENTINEL-NEGATIVE-91`, 512x512, seed 42, staging outputs under `%TEMP%\omnira-sd-manual\`. A prompt-free run record was appended to `%TEMP%\omnira-phase7-manual\runs.log` by the scratch command.
- Built with `npm ci` + `npm run tauri -- build` in the scratch worktree; launched the built `omnira.exe` (WebView2 remote debugging enabled for the CDP driver only).
- GUI driving: real Advanced Diagnostics screen buttons clicked via CDP (`control-ui` pattern: DOM `.click()` on the actual Start/Cancel buttons, steps set through the real input). Desktop screenshots were captured at load/mid-sampling points (Omnira window raised topmost for the capture, then restored). Objective process evidence came from an independent PowerShell poller (~75 ms): `Get-Process sd-cli` (`MainWindowHandle`, `MainWindowTitle`), `EnumWindows` owner check for the sd-cli PID, and `Win32_Process.CommandLine` captures.
- Cancel timing: wall time from just before the Cancel click was invoked to the first poll (50 ms loop) at which `sd-cli` was absent. This includes ~100-200 ms of CDP invoke overhead, so the figures are conservative upper bounds.
- `%LOCALAPPDATA%\Omnira\config\settings.json` was backed up before any run and restored afterwards (SHA-256 `743220D092C16E7226516A9D51A8F53E4979F9B37B5EE324356AC00C252E6838` before and after restore).

Scratch run record (`runs.log`, prompt-free):

```text
steps=20 ok variant=Vulkan seed=42 elapsed_ms=14413 output=...manual-3526a49a....png
steps=20 error code=GenerationCancelled elapsed_ms=2224
steps=20 error code=GenerationCancelled elapsed_ms=7674
steps=20 ok variant=Vulkan seed=42 elapsed_ms=13805 output=...manual-40498a76....png
steps=20 error code=GenerationCancelled elapsed_ms=6465
steps=20 error code=ModelFileMissing elapsed_ms=0
steps=2  ok variant=Cpu    seed=42 elapsed_ms=84414 output=...manual-f8a0beba....png
```

## 3. Results

| # | Check | Result | Key measurement |
| --- | --- | --- | --- |
| 1 | No console window (full Vulkan job) | **PASS** | 121/121 present-polls `MainWindowHandle=0`, 7/7 `EnumWindows` checks found no window owned by the sd-cli PID; load + sampling screenshots show no console window |
| 2a | Cancel < 2 s during load | **PASS** | 428 ms click -> sd-cli absent (progress still `loading`); prompt dirs 0; staging unchanged |
| 2b | Cancel < 2 s mid-sampling at step >= 5 | **PASS** | 377 ms click -> absent at `sampling:5/20`; prompt dirs 0; staging unchanged |
| 3a | Orphan kill mid-sampling (`taskkill /F /IM omnira.exe`) | **PASS** (process) | sd-cli absent 438 ms after kill (2nd 250 ms poll), still absent 2 s later |
| 3b | Orphan kill mid-load | **PASS** (process) | sd-cli absent 488 ms after kill (2nd 250 ms poll), still absent 2 s later |
| 4 | Prompt-free logs / argv / outputs | **PASS** | 0 sentinel hits in logs, whole `%LOCALAPPDATA%\Omnira`, staging (incl. PNG binary), and temp prompt pattern; 51 live command-line captures: 0 sentinels, all `--prompt-file` + `--disable-image-metadata` |
| 5 | CPU fallback when Vulkan slot hidden (optional) | **PASS** | 2-step CPU run completed `ok variant=Cpu` (84,414 ms); `preferred_image_runtime_variant` recorded `vulkan -> cpu`; exe + settings restored |

### Check 1 — No console window

Full SD 1.5 Vulkan job from the GUI trigger (20 steps, completed in 14,413 ms, `variant=Vulkan`, PNG 390,800 bytes, SHA-256 `7BD6CFC6133EF6D9163620C50556BF68DFCFC4D06CDF6B4F7AADBA606CE9EB8F`). Screenshots `check1-load.png` (16:08:02, progress `loading`) and `check1-sampling.png` (16:08:07, progress `sampling:5/20`) show only the Omnira window. Poller: `present=121 nonzeroHandle=0 windowsNone=7 windowsFound=0 cmdline=15`. Settings recorded `preferred_image_runtime_variant: "vulkan"` on success, as designed.

### Check 2 — Cancel under 2 s

- **Load cancel:** started, confirmed progress `loading`, waited 600 ms (still loading; tensor load is ~3 s), clicked Cancel. sd-cli absent **428 ms** after click invocation. Job ended `GenerationCancelled` (2,224 ms). Prompt temp dirs after: **0**. Staging file count unchanged (no partial PNG).
- **Sampling cancel:** waited for the progress readout to reach `sampling:5/20`, clicked Cancel. sd-cli absent **377 ms** after click invocation. Job ended `GenerationCancelled` (7,674 ms). Prompt temp dirs: **0**. Staging unchanged. (A third cancelled run during Check 4 measured 355 ms the same way.)
- Both are well under the 2 s acceptance bound and consistent with the Step 1 spike (284-660 ms), even including CDP click overhead.

### Check 3 — Orphan check

- **Mid-sampling:** at `sampling:5/20`, `taskkill /F /IM omnira.exe`; sd-cli was absent **438 ms** later (2nd 250 ms poll) and remained absent. The kill-on-close Job Object terminated the child with the parent.
- **Mid-load:** at `loading` + 700 ms, same kill; sd-cli absent **488 ms** later (2nd 250 ms poll), still absent 2 s later.
- Caveat recorded honestly: a force-killed host cannot run the RAII prompt-file cleanup, so each kill left one `omnira-image-prompt-*` directory containing `prompt.txt` / `negative-prompt.txt` with the sentinels (2 dirs total). These were listed, recorded, and deleted manually before Check 4; Check 4's prompt-absence assertions cover the full/failed/cancelled exits where RAII does run (0 dirs after each). The orphan-safety property that matters here — no surviving `sd-cli` process — held in both kills.

### Check 4 — Prompt-free logs

Sequence on relaunched scratch instances: one **full** run (`ok variant=Vulkan`, 13,805 ms, PNG 456,287 bytes, SHA-256 `833BF1936DDBFA1845093E8964CAECD3DB68EBA09A06C70571622F785035928E`), one **failed** run (bad model path via env override -> `ModelFileMissing`, 0 ms, no `sd-cli` spawn, no `image.job_spawn` log line), one **cancelled** run (`GenerationCancelled`, 6,465 ms). Prompt temp dirs were 0 after each.

Sentinel search (`rg -a -F`, both `ZXQ-SENTINEL-PROMPT-91` and `ZXQ-SENTINEL-NEGATIVE-91`):

| Scope | Prompt sentinel | Negative sentinel |
| --- | --- | --- |
| `%LOCALAPPDATA%\Omnira\logs` | 0 hits | 0 hits |
| Whole `%LOCALAPPDATA%\Omnira` (incl. settings, DB, diagnostics) | 0 hits | 0 hits |
| Staging `%TEMP%\omnira-sd-manual` (incl. PNG binary) | 0 hits | 0 hits |
| `%TEMP%\omnira-image-prompt-*` pattern | 0 dirs / 0 hits | 0 dirs / 0 hits |

Live command-line inspection: 51 `Win32_Process.CommandLine` captures across all runs contained **0** sentinel occurrences; 51/51 had `--prompt-file ...\omnira-image-prompt-<uuid>\prompt.txt` and `--disable-image-metadata`, 35/35 post-relaunch captures also had `--negative-prompt-file`. Example argv (values redacted here only by uuid): `sd-cli.exe --model ...v1-5-pruned-emaonly.safetensors --prompt-file <temp>\prompt.txt --negative-prompt-file <temp>\negative-prompt.txt --width 512 --height 512 --steps 20 --cfg-scale 7 --seed 42 --output <staging>\manual-<uuid>.png --disable-image-metadata`.

PNG outputs contain only `IHDR`/`IDAT`/`IEND` chunks (no `tEXt`/`iTXt`/`zTXt`), consistent with `--disable-image-metadata`. App log lines for image jobs carry only variant/steps/dimensions/seed/output size (e.g. `image.job_completed variant=Vulkan seed=42 output_bytes=456287`).

Transparency note: the only sentinel occurrences found anywhere were 1 hit per sentinel in the *harness* script `%TEMP%\omnira-phase7-manual\launch.ps1`, which defines the env values. That file is test-harness input in TEMP, not app output; no app log, staging file, settings file, or process argv contained a sentinel.

### Check 5 — CPU fallback (optional)

With `preferred_image_runtime_variant="vulkan"` recorded, the Vulkan `sd-cli.exe` was renamed aside in **both** places the built app can resolve it: the scratch dev-layout slot (`binaries/sd-vulkan/`, the `CARGO_MANIFEST_DIR` candidate) and the bundled resource copy (`runtimes/sd-vulkan/` next to the built exe, the `resource_dir` candidate checked first). A 2-step job was then started from the GUI: the spawned process was the **CPU** slot (`runtimes\sd-cpu\sd-cli.exe`, `--steps 2`), completed `ok variant=Cpu` in 84,414 ms (PNG 525,712 bytes, SHA-256 `03BBA22D7D80BFA9A750964A60B4C66050DC36AFC782FFC4404FA7044F7EA4E6`), and settings then recorded `preferred_image_runtime_variant: "cpu"`. Both Vulkan exes were restored afterwards, and the settings backup was restored at cleanup. Poller for this run: `present=725 nonzeroHandle=0 windowsFound=0 cmdline=91`. Minor observation: during the CPU run the progress readout showed totals such as `sampling:140/686` (the parsed total does not match the requested 2 steps on the CPU build); the job outcome, variant recording, and argv were all correct.

Parser follow-up: the `sampling:140/686` readout noted above was a parser issue, not a sampling total. Direct pinned `sd-cli` captures (2 steps, CPU and Vulkan) show the worker prints `sampling started: … steps=2`, then lazy tensor-load bars (up to `686/686`) before the first step, the true `1/2` and `2/2` bars, and a `140/140` VAE-load bar after `sample completed`. The pre-fix parser treated every bar after `sampling started` as sampling, so those load bars surfaced as bogus sampling totals. Fixed in commit `613958917e8a46e3afb3b71f133128bdfda9eec5` (`steps=N` is authoritative, sampling only before `sample completed`, `Decoding` exactly once); the recorded Check 5 measurements above are unchanged.

## 4. Config before/after

- Before (backup): no `preferred_image_runtime_variant` field (defaults to none); `preferred_runtime_variant: "cuda"` untouched throughout.
- After Check 1/4 Vulkan successes: `"preferred_image_runtime_variant": "vulkan"`.
- After Check 5 CPU success: `"preferred_image_runtime_variant": "cpu"`.
- Final: settings backup restored byte-identical (SHA-256 above); both hidden Vulkan `sd-cli.exe` files restored.

## 5. Deviations and notes

- Plan/PR head `ae67bf8` vs fetched head `aeba596` (rebased onto `main` `cdb9f09`): verified via `gh pr view 64` and `git fetch` before starting; all work used the fetched head.
- The very first full run (Check 1) was launched before the negative-sentinel env var was added to the launch helper, so its argv had `--prompt-file` only. Every subsequent run (including the Check 4 full run used for sentinel assertions) sent both sentinels via prompt files. Check 1's no-console result is unaffected.
- GUI buttons were clicked via CDP DOM activation (control-ui pattern) rather than synthetic physical mouse coordinates; desktop screenshots plus the independent OS-level poller provide the console-window evidence.
- Fallback hiding covered both the dev-layout slot and the bundled resource copy (see Check 5) so the built app genuinely had no Vulkan binary to resolve.
- Orphan-kill prompt-temp leftovers (2 dirs) cannot be RAII-cleaned by a force-killed host; recorded, then removed manually before Check 4 (see Check 3 caveat).
- Screenshots and poller logs remain uncommitted under `%TEMP%\omnira-phase7-manual\` (shots: launch/front/diagnostics, check1-load/sampling, check2a-load, check2b-sampling, check3a-presampling-kill, check3b-load-kill, check5-cpu-sampling). Staging PNGs were hashed above and deleted with the scratch cleanup.

## 6. Cleanup confirmation

Scratch worktree removed (`git worktree remove --force`), temporary trigger never entered the real branch (real-branch diff vs PR head is this evidence file only), Vulkan `sd-cli.exe` files restored, `%LOCALAPPDATA%\Omnira\config\settings.json` restored from backup, no `omnira`/`sd-cli` processes left running, PR #64 **not merged**.
