# Phase 7 Step 8 Evidence: Release Acceptance

**Status: PENDING manual Windows acceptance. Do not merge or release.**
The pre-check below was run on an older revision on a VM with no GPU.
It is historical evidence only, not a test of the rebased candidate. Step 8
merges only when all 14 maintainer results are verified and signed.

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
| Maintainer | PENDING | PENDING | PENDING |

Builds are not byte-reproducible, so a rebuild from the same commit has a
different hash. The signed-off hash is the one that goes into the roadmap.

## Historical agent pre-check and pending maintainer results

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
| 6 | One code and friendly copy per failure | PARTIAL. Missing engine, missing file, and cancel on `27e9134`; invalid file and unsupported model on `b3c16cf`. Memory exhaustion needs a GPU | PENDING |
| 7 | Works with networking disconnected (Item 20) | PARTIAL. All of Omnira's processes and WebView2 had outbound traffic blocked by firewall rules, and every job completed. The network was not disconnected | PENDING |
| 8 | No listening socket during generation | PASS. `netstat -ano` lines for the worker PID: 0 loading, 0 sampling | PENDING |
| 9 | Logs and redacted export carry no prompt or user path | PASS. 0 hits for 6 distinctive prompt words in logs, export, and worker arguments; no user name in the export | PENDING |
| 10 | Saved image does not embed the prompt | PASS. Chunks are `IHDR`, `IDAT`, `IEND` only; 0 word hits | PENDING |
| 11 | "Running locally"; variants only in Diagnostics | PASS. No variant word on Create while loading, sampling, or showing the missing-engine error; the Models tooltip reads "Engine: llama.cpp" | PENDING |
| 12 | Chat regression and Phase 6 | PARTIAL. Chat loaded, answered during an image job, and stayed ready; history survived reinstall. QA sections 2 to 7 were not run in full, and CUDA needs an NVIDIA GPU | PENDING |
| 13 | CI green with the required tests | PASS on `27e9134`, 7 of 7 checks. Historical local runs: 137 Rust lib tests on `b3c16cf`, 90 frontend tests | PENDING |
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
  harness runs produced files of the same size. The old Chat label on that VM
  also implied GPU use. The rebased candidate identifies the selected variant
  ("Vulkan runtime", "CPU mode" or, for Chat only, "CUDA runtime") in Advanced
  Diagnostics. A label does not verify GPU use.

## Still needed from the maintainer

1. Build the NSIS installer from the Windows candidate above. Record its exact
   size and SHA-256, test the installed app without a terminal (Item 23) and
   fill in the maintainer column. Run section 3b with competing GPU workloads
   closed, including the clean-baseline reruns of Items 3 and 16. Confirm
   actual `sd-cli.exe` GPU activity with Task Manager and runtime logs during
   sampling. Check delete/clear against the files, rows and SQLite purge.
2. **Item 20:** disconnect until
   `Get-NetRoute -DestinationPrefix 0.0.0.0/0` and
   `Get-NetRoute -DestinationPrefix ::/0` show no active default routes
   (including virtual adapters). Run one full job and record the worker PID
   and zero `netstat -ano` entries during loading and sampling. A firewall
   block alone is not a disconnected run.
3. **Memory exhaustion:** confirm a real out-of-memory failure maps to one
   `InsufficientMemory` error with one friendly message. A slow success (F4)
   or device loss during sampling without a memory marker (F5,
   `GenerationFailed`, no CPU retry) cannot substitute for this test.
4. **Chat and CUDA:** QA sections 2 to 7, then load and chat on a local-only
   installer built with `-IncludeCuda`. Record that build separately if it
   differs. Check actual `llama-server.exe` GPU activity and runtime logs,
   not just the runtime label. Chat and Models tooltips name only the engine.
5. Review the changes to
   [local-security-boundary.md](../local-security-boundary.md) and
   [packaging-process-model.md](../packaging-process-model.md), which need
   explicit maintainer sign-off.
6. Confirm green Windows CI on the final head, review the required docs and
   licenses, and sign all 14 criteria. Only then fill both PENDING values in
   the [roadmap acceptance record](../roadmap.md#phase-7-done-criteria) and
   prepare the Step 8 status changes listed in the
   [implementation plan](../phase7-implementation-plan.md).

## Sign-off

- **Maintainer:** PENDING
- **Date:** PENDING
- **Machine:** PENDING
- **Result:** PENDING
