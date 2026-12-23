# Phase 7 Step 8 Evidence: Release Acceptance

**Status: PENDING maintainer sign-off.** The pre-check below was run by the
coding agent on a virtual machine with no GPU. It does not replace the
maintainer run. Step 8 merges only when every row in the maintainer column is
filled in and signed.

- **Release candidate commit:** `27e91344bfbc9a06af2d2713e35f9147c966f038`.
  Commits after it may change `*.md` files only.
- **Pull request:** [#78](https://github.com/fusselc/Omnira/pull/78)
- **Checklist:** [release-qa-checklist.md](../release-qa-checklist.md) section 3b
- **Criteria:** [Phase 7 done criteria](../roadmap.md#phase-7-done-criteria)

## Builds

| Run | Installer | Size | SHA-256 |
| --- | --- | --- | --- |
| Agent pre-check | `Omnira_0.1.0_x64-setup.exe` from the commit above | 47,003,275 B | `A9A826053E3AC7C5693A47D8D9EDCF88B7BB8DD90BA81F79FB13B459ED083BD7` |
| Maintainer | PENDING | PENDING | PENDING |

Builds are not byte-reproducible, so a rebuild from the same commit has a
different hash. The signed-off hash is the one that goes into the roadmap.

## Agent pre-check

- **When:** 2026-12-22, 20:29 to 20:32 (UTC-6). An earlier candidate, `b3c16cf`,
  was checked from 20:16 to 20:26 and led to the two fixes in `27e9134`.
- **Machine:** Windows Server 2022 VM, 4 vCPU, 16 GB RAM, no GPU and no Vulkan
  driver. WebView2 159.0.4402.78.
- **Install:** NSIS package installed over a clean uninstall. The repository's
  `src-tauri\binaries` folder was moved away first, so only bundled engines
  could be used.
- **Models, in place:** SD 1.5 `v1-5-pruned-emaonly.safetensors` (4,265,146,304 B)
  and Qwen2.5 0.5B Instruct Q4_K_M (491,400,032 B).
- **Method:** the installed app was driven through its own UI over a WebView2
  debug port that was set only for the test. Model files were added through the
  real file picker. Jobs were 256x256 unless noted. Prompt text is not recorded.

| # | Criterion (short) | Agent pre-check | Maintainer |
| --- | --- | --- | --- |
| 1 | Installed build: add model, generate, see image | PASS on CPU. A 512x512, 8-step job took 184 s on `b3c16cf`; 256x256 jobs completed on `27e9134` | PENDING |
| 2 | Progress visible; Cancel within 2 s, no worker left | PASS. Worker gone 29 ms after Cancel while loading and 59 ms while sampling. Progress, Cancel, and the form survived switching screens mid-job | PENDING |
| 3 | Stored in `images\` with a row; visible after relaunch | PASS. 3 images shown after relaunch | PENDING |
| 4 | Delete, clear all, remove model | PASS. Files and rows gone after relaunch; model file size and modified time unchanged; images kept after removing the model | PENDING |
| 5 | Force-kill leaves no worker; staging cleaned | PASS. `sd-cli` and `llama-server` both gone; 1 staging folder and 1 prompt folder left, both 0 after the next launch | PENDING |
| 6 | One code and friendly copy per failure | PARTIAL. Missing engine, missing file, and cancel on `27e9134`; invalid file and unsupported model on `b3c16cf` (that path is unchanged since). Memory exhaustion needs a GPU | PENDING |
| 7 | Works with networking disconnected (Item 20) | PARTIAL. All of Omnira's processes and WebView2 had outbound traffic blocked by firewall rules, and every job completed. The network was not disconnected | PENDING |
| 8 | No listening socket during generation | PASS. `netstat -ano` lines for the worker PID: 0 loading, 0 sampling | PENDING |
| 9 | Logs and redacted export carry no prompt or user path | PASS. 0 hits for 6 distinctive prompt words in logs, export, and worker arguments; no user name in the export | PENDING |
| 10 | Saved image does not embed the prompt | PASS. Chunks are `IHDR`, `IDAT`, `IEND` only; 0 word hits | PENDING |
| 11 | "Running locally"; variants only in Diagnostics | PASS. No variant word on Create while loading, sampling, or showing the missing-engine error; the Models tooltip reads "Engine: llama.cpp" | PENDING |
| 12 | Chat regression and Phase 6 | PARTIAL. Chat loaded, answered during an image job, and stayed ready; history survived reinstall. QA sections 2 to 7 were not run in full, and CUDA needs an NVIDIA GPU | PENDING |
| 13 | CI green with the required tests | PASS on `27e9134`, 7 of 7 checks. Local: 137 Rust lib tests on `b3c16cf` (Rust code unchanged since), 90 frontend tests | PENDING |
| 14 | Docs and licenses updated | Done in this pull request; needs review | PENDING |

Uninstall removed the program folder and left the database, images folder, and
model files in place.

**Opt-in harness** (`image_integration -- --ignored`, SD 1.5, 512x512): 3 passed.
CPU happy path 53,070 ms, Vulkan variant happy path 60,249 ms, cancel during
sampling returned in 138 ms.

## Findings from the pre-check

- **S8-1, fixed in `27e9134`.** After a job failed on a missing engine, reopening
  Create showed the same message twice. It now shows once.
- **S8-2, disclosed; detection not changed.** With no Vulkan driver, the pinned
  Vulkan `sd-cli` starts, computes on the CPU, and exits normally. The variant is
  therefore recorded as `vulkan` although no GPU was used. The Vulkan and CPU
  harness runs produced files of the same size. Advanced Diagnostics now states
  this next to the image engine mode. Chat's `llama-server` reports
  `GPU (Vulkan)` on the same machine, so its CPU notice does not appear there
  either; that behavior is older than Phase 7 and was not changed here.

## Still needed from the maintainer

1. Run section 3b on an installed build from `27e9134` on a GPU machine, and fill
   in the table above.
2. **Item 20:** disconnect until
   `Get-NetRoute -DestinationPrefix 0.0.0.0/0` returns nothing (check virtual
   adapters too), run one full job, and record `netstat -ano` lines for the
   `sd-cli` PID while loading and while sampling.
3. **Memory exhaustion:** confirm one friendly message, for example with SDXL at
   2048x2048 on an 8 GB card.
4. **Chat and CUDA:** QA sections 2 to 7, then load and chat on a local-only
   installer built with `-IncludeCuda`.
5. Review the changes to
   [local-security-boundary.md](../local-security-boundary.md) and
   [packaging-process-model.md](../packaging-process-model.md), which need
   explicit maintainer sign-off.
6. Replace both PENDING values in the
   [roadmap acceptance record](../roadmap.md#phase-7-done-criteria).

## Sign-off

- **Maintainer:** PENDING
- **Date:** PENDING
- **Machine:** PENDING
- **Result:** PENDING
