# Phase 7 Step 8 Evidence: Release Acceptance

**Status: PENDING Item 20 (disconnected offline run) and maintainer sign-off. Do not merge or release.**
The 2026-12-22 pre-check below was run on an older revision on a VM with no GPU
(historical evidence only). The 2027-01-01 Windows RTX 2070 candidate run below
tested the rebased candidate (`68310cf` / branch `10c2050`) on real NVIDIA
hardware across 12 of 14 criteria; Criterion 7 (Item 20 truly disconnected
offline run) was explicitly skipped during this session, and Criterion 14
(security/packaging doc review) + maintainer sign-off remain pending. Step 8
merges only when all 14 criteria are verified and signed.

- **Windows candidate code:** `68310cf9445477e4c29c42f64a0716d3ba50ab14`
  (rebased onto `fe4b95c`, including #82 through #85). Only Markdown may
  change after this revision without a new candidate and acceptance run.
- **Historical pre-check only:** `27e91344bfbc9a06af2d2713e35f9147c966f038`.
  Do not reuse that installer, its hash, or its test results for sign-off.
- **Pull request:** [#78](https://github.com/fusselc/Omnira/pull/78)
- **Checklist:** [release-qa-checklist.md](../release-qa-checklist.md) section 3b
- **Criteria:** [Phase 7 done criteria](../roadmap.md#phase-7-done-criteria)

## Builds

| Run | Installer | Size | SHA-256 |
| --- | --- | --- | --- |
| Historical agent pre-check (`27e9134`) | `Omnira_0.1.0_x64-setup.exe` | 47,003,275 B | `A9A826053E3AC7C5693A47D8D9EDCF88B7BB8DD90BA81F79FB13B459ED083BD7` |
| Windows RTX 2070 candidate (`68310cf`, default Vulkan+CPU) | `Omnira_0.1.0_x64-setup.exe` | 46,988,314 B | `93CCCCBDEE3CE74D40A7D136EFF52F62DF7307E1A159CC586ADF0265AC7D75F9` |
| Windows RTX 2070 local-only CUDA build (`68310cf`, `-IncludeCuda`) | `Omnira_0.1.0_x64-setup.exe` | 395,853,495 B | `03D35266EAD72FCA8C1A31996CF9497C78E5C0F47AC0ED3097A2991C76B03BDD` |
| Maintainer sign-off hash | PENDING (confirm standard candidate above after Item 20) | PENDING | PENDING |

Builds are not byte-reproducible, so a rebuild from the same commit has a
different hash. The signed-off hash is the one that goes into the roadmap.

## Windows RTX 2070 candidate run (`68310cf` / `10c2050`)

- **When:** 2026-12-30 to 2027-01-01 (UTC-6).
- **Machine:** Windows 11 Home `10.0.26300`, 15.77 GiB RAM, NVIDIA GeForce RTX 2070
  (8,192 MiB VRAM, driver `621.47`, CUDA UMD `13.5`).
- **Clean GPU baseline:** Competing GPU processes closed before Items 3 and 16;
  `nvidia-smi` confirmed `0 MiB / 8,192 MiB` used (`8,006 MiB` free), `0%` GPU,
  no competing compute processes.
- **Install & hygiene:** Installed NSIS packages (`46,988,314` B standard
  candidate and `395,853,495` B `-IncludeCuda` build) over clean uninstalls.
  `apps\desktop\src-tauri\binaries` was moved outside the repository before
  every installed test, and a disposable `%LOCALAPPDATA%\Omnira` profile was
  used (original profile backed up and restored byte-identical by SHA-256).
- **Models, in place (size and modified time verified unchanged):**
  - SD 1.5 `v1-5-pruned-emaonly.safetensors` (`4,265,146,304` B)
  - SDXL `sd_xl_base_1.0.safetensors` (`6,938,078,334` B)
  - Chat GGUFs: `LFM2.5-1.2B-Instruct-Q8_0.gguf` (`1,246,255,456` B) and
    `gemma-4-E4B-it-Q4_K_M.gguf` (`5,335,289,664` B)
- **Method:** Clean no-env-var launch via Windows Shell + `.NET UIAutomationClient`
  / Win32 audit (Item 23, DevTools-disabled right-click, Start Menu shortcut,
  Omnira ring icon), paired with a Node v27 WebView2 CDP driver + Win32 native
  File Open dialog helper (`WM_SETTEXT`/`BM_CLICK`) for functional/telemetry
  checks. Concurrent `nvidia-smi`, Windows `\GPU Process Memory` / `\GPU Engine`
  counters, `netstat -ano`, `MainWindowHandle`, and raw-byte SQLite/PNG/log/export
  scanners ran outside the repository. Synthetic prompt canaries are never
  recorded here.

## Historical agent pre-check (`27e9134`) and RTX 2070 candidate (`68310cf`) results

Historical pre-check details (for context only): 2026-12-22, Windows Server 2022
VM, 4 vCPU, 16 GB RAM, no GPU / no Vulkan driver, WebView2 `159.0.4402.78`,
NSIS `27e9134`, SD 1.5 256x256 (plus 512x512 8-step on `b3c16cf`).

| # | Criterion (short) | Historical VM pre-check (`27e9134`) | Windows RTX 2070 candidate (`68310cf`) | Maintainer sign-off |
| --- | --- | --- | --- | --- |
| 1 | Installed build: add model, generate, see image | PASS on CPU (256x256; 512x512 8-step 184 s on `b3c16cf`) | PASS on clean-baseline RTX 2070 Vulkan. Clean no-env-var launch opened with `0` console windows, DevTools disabled (`0` Inspect items, `0` debug port). Models added in place via real picker (`SD 1.x` 512, `SDXL` 1024; sizes/mtimes unchanged). **Item 3** (SD 1.5 512x512, 20 steps): `10,014 ms`, `471,209` B PNG, `sd-cli.exe` peak `91%` `nvidia-smi` GPU / `50.6%` GPU engine / `2,448.8 MiB` dedicated VRAM (`0 -> 2,449 -> 0 MiB`), `variant=Vulkan`, `hwnd=0`. **Item 16** (SDXL 1024x1024, 20 steps): `37,089 ms`, `2,319,199` B PNG, `sd-cli.exe` peak `100%` `nvidia-smi` GPU / `75.5%` GPU engine / `5,480.4 MiB` dedicated VRAM (`0 -> 5,480 -> 0 MiB`), `variant=Vulkan`, `hwnd=0` | PENDING |
| 2 | Progress visible; Cancel within 2 s, no worker left | PASS (29 ms loading, 59 ms sampling) | PASS. Loading, `Generating... Step n of 20`, and `Finishing...` visible. Mid-job nav (`Create -> Chat -> Settings -> Create`) preserved progress, Cancel, and prompt; `Clear all images` disabled mid-job. Cancel exited `sd-cli.exe` in `718 ms` (loading) and `692 ms` (sampling), `0` workers left, gallery unchanged | PENDING |
| 3 | Stored in `images\` with a row; visible after relaunch | PASS (3 images) | PASS. `3` images persisted in `%LOCALAPPDATA%\Omnira\images\` with `3` SQLite rows and displayed after clean quit/relaunch | PENDING |
| 4 | Delete, clear all, remove model | PASS | PASS. Single delete removed file + row + purged deleted prompt canaries to `0` raw-byte hits in `omnira.db`/`-wal` (`0` B)/`-shm` while surviving image canaries remained. Removing SDXL kept `sd_xl_base_1.0.safetensors` untouched (size/mtime identical) and kept its `1024x1024` gallery image. Clear all + relaunch left `0` files, `0` rows, `0` raw-byte prompt canary hits, and `0` `storage.purge_incomplete` logs | PENDING |
| 5 | Force-kill leaves no worker; staging cleaned | PASS | PASS. `taskkill /F /PID` on `omnira.exe` mid-SDXL job reaped `sd-cli.exe` (`PID 17712`) in `897 ms` (`0` orphans); left `1` `.staging` entry and `1` prompt temp dir; relaunch swept both to `0` (`image.storage.reconcile staging_removed=1 rowless_removed=0 missing_rows=0 prompt_dirs_removed=1`) | PENDING |
| 6 | One code and friendly copy per failure | PARTIAL (no GPU OOM) | PASS (with WDDM note below). Corrupt `.safetensors` (`1` banner, no chat-engine/GGUF wording), chat GGUF as image model (`1` banner, names SD 1.x/2.x/SDXL, no chat-engine wording), moved image model (`File missing`, Generate disabled, no chat-engine wording), missing image engine (`sd-vulkan` + `sd-cpu` hidden -> `1` banner `"The image engine is missing. Reinstall Omnira."` on both 1st and 2nd Create visit, no duplicate S8-1). **OOM:** under a `2,000 MiB` Windows Job Object commit limit (preventing WDDM 16 GiB host-RAM spill), bundled `sd-cli.exe` hit real `vk::Device::allocateMemory: ErrorOutOfDeviceMemory` on stderr -> `image.job_failed variant=Vulkan code=InsufficientMemory classification=OutOfMemory`, `1` friendly banner (`"There is not enough memory to create this image. Close other apps, unload the chat model if it is running, or try a smaller image size."`), `0` chat-engine/variant words, `0` staging/orphans | PENDING |
| 7 | Works with networking disconnected (Item 20) | PARTIAL (firewall block only) | **SKIPPED / PENDING.** Explicitly skipped at maintainer request during this session. Standalone route-checked script prepared outside the repo (`%TEMP%\omnira-qa\scripts\qa-offline-check.ps1`) verifying zero `0.0.0.0/0` and `::/0` default routes before and after an offline job | PENDING |
| 8 | No listening socket during generation | PASS (0 loading, 0 sampling) | PASS. `netstat -ano` lines for `sd-cli.exe` PID: `0` across all loading and sampling polls (Item 3: `4` polls; Item 16: `15` polls; coexistence run) | PENDING |
| 9 | Logs and redacted export carry no prompt or user path | PASS (0 hits; no user name) | PASS. `0` hits for all synthetic prompt/negative canaries across `omnira-*.log`, latest redacted export (`omnira-diagnostics-20270101-214253.json`), and live `sd-cli.exe` `argv` (`--prompt-file` + `--disable-image-metadata`); redacted export contains `"image_runtime"` and `0` hits for Windows user name | PENDING |
| 10 | Saved image does not embed the prompt | PASS (`IHDR`, `IDAT`, `IEND` only) | PASS. Raw PNG chunk scan across saved PNGs: `IHDR,IDAT,IEND` only (`0` `tEXt`, `zTXt`, `iTXt` chunks) and `0` raw-byte canary hits | PENDING |
| 11 | "Running locally"; variants only in Diagnostics | PASS | PASS. Create sidebar sits between Chat and Models, says `"Running locally"`, `Advanced options` (Steps, CFG scale, Seed, Sampler) collapsed by default, `0` hits for `Vulkan`/`CUDA`/`CPU`/`GPU` across idle/running/error states. Chat pill & Models `"In use"` tooltips read `"Engine: llama.cpp"` only. Settings shows `"Generated images"` and explains local prompt storage; Advanced Diagnostics shows `stable-diffusion.cpp (sd-cli)` + `"Vulkan runtime"` with non-measured GPU disclaimer | PENDING |
| 12 | Chat regression and Phase 6 | PARTIAL (no full QA 2-7; no CUDA GPU) | PASS (with non-blocking same-session Clear All note below). Chat coexistence: chat answered before and after SD 1.5 image generation on the same `llama-server.exe` PID (`25448`) without reloading. Chat QA 3-7 on standard candidate: Vulkan `llama-server.exe` (`1,355.7 MiB` VRAM, `21%` GPU), stream survived screen switch, Stop mid-stream preserved partial reply, `Ctrl+C` copy (`954` chars), Unload, Cancel loading (`gemma-4`), Light/Dark theme, SQLite chat single-delete & clear-all purge (`0` hits), force-kill reaped `llama-server.exe` in `922 ms`. Uninstall removed `C:\Program Files\Omnira` while keeping `%LOCALAPPDATA%\Omnira` (`omnira.db` + `images\`) and models intact; reinstall into `-IncludeCuda` build preserved chat history + `2` gallery images and verified CUDA Chat (`llama-server.exe` PID `9164`, `1,448.9 MiB` VRAM, `76%` `nvidia-smi` GPU, `variant=Cuda`, `0` orphans) | PENDING |
| 13 | CI green with the required tests | PASS on `27e9134`, 7 of 7 checks | PASS on `10c2050`: GitHub PR #78 checks `7/7` green (`windows-test`, `Analyze (rust)`, `Analyze (javascript-typescript)`, `Analyze (actions)`, `CodeQL`, `rust-audit`, `secret-scan`). Local runs on `10c2050`: `140` Rust lib tests, `8` `storage_tests`, `3` `image_integration` ignored by default, `90` Vitest tests (15 files) | PENDING |
| 14 | Docs and licenses updated | Done in this pull request; needs review | Done in PR #78; explicit maintainer review of `local-security-boundary.md` and `packaging-process-model.md` still pending | PENDING |

**Opt-in harness** (`image_integration -- --ignored`, SD 1.5, 512x512, historical
record): 3 passed (CPU 53,070 ms, Vulkan 60,249 ms, cancel 138 ms).

## Findings

- **S8-1, fixed in `27e9134`, re-verified on `68310cf`.** After a missing-engine
  error, leaving and reopening Create still shows exactly `1` banner
  (`"The image engine is missing. Reinstall Omnira."`).
- **S8-2, disclosed; detection not changed.** With no Vulkan driver, the pinned
  Vulkan `sd-cli` computes on CPU and exits normally, so Diagnostics labels the
  selected variant (`Vulkan runtime`, `CPU mode`, or Chat `CUDA runtime`) and
  explicitly notes that the label does not measure GPU utilization.
- **S8-3 (new observation on `68310cf` — WDDM memory behavior during OOM test).**
  On a 16 GiB RAM / 8 GiB RTX 2070 Windows host, VRAM pressure alone
  (`gemma-4` 5.34 GB resident + SDXL `2048x2048` reaching `7,918/8,192 MiB` with
  `89 MiB` free) completed slowly in `254 s` via WDDM host-RAM spill (F4), and
  leaving `242 MiB` free VRAM directly hit Windows GPU TDR
  `vk::Queue::submit: ErrorDeviceLost` (F5, `GenerationFailed`). When OS commit
  memory was genuinely exhausted (`2,000 MiB` Job Object process commit limit,
  modeling a low-RAM machine where host spill is unavailable), `sd-cli.exe`
  emitted `vk::Device::allocateMemory: ErrorOutOfDeviceMemory` on `stderr` and
  Omnira produced the expected single `InsufficientMemory` error and banner.
- **S8-4 (new non-blocking Chat UX observation on `fe4b95c` baseline).** When a
  user clears all conversations in Settings while a chat thread is open and then
  returns to Chat in the same session without restarting, the mounted `Chat`
  component clears the sidebar list (`No conversations yet.`) but retains the
  stale `activeId` / message bubbles on screen until relaunch; after relaunch,
  Chat opens cleanly on the empty state as required by QA checklist section 6.

## Still needed from the maintainer

1. **Criterion 7 (Item 20 — skipped in this session):** Disconnect networking
   until `Get-NetRoute -DestinationPrefix 0.0.0.0/0` and
   `Get-NetRoute -DestinationPrefix ::/0` return zero active default routes
   (including virtual adapters), run one full Create job on the installed
   standard candidate (`93CCCCBDEE3CE74D40A7D136EFF52F62DF7307E1A159CC586ADF0265AC7D75F9`),
   and record the worker PID and zero `netstat -ano` entries during loading and
   sampling (standalone helper available at `%TEMP%\omnira-qa\scripts\qa-offline-check.ps1`).
2. **Criterion 14:** Review and sign off on the changes to
   [local-security-boundary.md](../local-security-boundary.md) and
   [packaging-process-model.md](../packaging-process-model.md) plus licenses/docs.
3. Confirm green Windows CI on the final head, sign all 14 criteria below, and
   only then fill both `PENDING` values in the
   [roadmap acceptance record](../roadmap.md#phase-7-done-criteria) and prepare
   the Step 8 status changes listed in the
   [implementation plan](../phase7-implementation-plan.md).

## Sign-off

- **Maintainer:** PENDING
- **Date:** PENDING
- **Machine:** Windows 11 Home `10.0.26300` / NVIDIA GeForce RTX 2070 (8 GiB, driver `621.47`) / 15.77 GiB RAM
- **Result:** PENDING (12/14 criteria verified PASS on `68310cf`; Criterion 7 skipped/pending offline run; Criterion 14 pending maintainer doc review & sign-off)
