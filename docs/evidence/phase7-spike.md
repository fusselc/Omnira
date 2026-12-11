# Phase 7 Step 1 Evidence: Headless `sd-cli` Worker Spike

- **Date:** 2026-12-10
- **Branch:** `spike/phase7-headless-sd-cli`
- **Plan Reference:** [docs/phase7-implementation-plan.md](../phase7-implementation-plan.md) (Step 1)
- **ADR Reference:** [docs/adr/0002-image-provider-worker.md](../adr/0002-image-provider-worker.md) (D3)

## 1. Host Environment

- **OS:** Windows 11 (x64)
- **CPU:** Intel(R) Core(TM) i7-10750H @ 2.60 GHz (6 cores, 12 logical processors)
- **RAM:** 15.8 GiB
- **GPU:** NVIDIA GeForce RTX 2070 (8 GiB VRAM, Driver 621.47, `VK_KHR` / Vulkan0)
- **Checkpoints (stored outside repo in `E:\Models\stable-diffusion\`):**
  - SD 1.5: `v1-5-pruned-emaonly.safetensors` (`4,265,146,304` bytes)
  - SDXL 1.0: `sd_xl_base_1.0.safetensors` (`6,938,078,334` bytes)

## 2. Pinned `stable-diffusion.cpp` Release & Checksums

- **Repository:** `leejet/stable-diffusion.cpp`
- **Pinned Tag:** `master-1218-1f84309` (commit `1f84309`, published `2026-12-09T20:21:24Z`)

| Variant | Artifact Name | Size (bytes) | SHA-256 |
| --- | --- | ---: | --- |
| Vulkan (Windows x64) | `sd-master-1f84309-bin-win-vulkan-x64.zip` | 32,600,937 | `fb69212ee17136baab83ad483f295c8fbd96efb9603f81142342c042794e9ba6` |
| CPU (Windows x64, runtime-dispatched AVX2/AVX/SSE4.2) | `sd-master-1f84309-bin-win-cpu-x64.zip` | 20,569,546 | `9b6e7e1c28bc116352c8b18982409292fea04c24dc3df5f57621122549331c78` |
| CUDA 12 (reference only) | `sd-master-1f84309-bin-win-cuda12-x64.zip` | 441,720,417 | `a2b64be767e49fb3aba6be3a48338589face9b4146c632be399e188593de0787` |
| CUDA 12 Runtime (reference only) | `cudart-sd-bin-win-cu12-x64.zip` | 563,452,046 | `fe20366827d357c00797eebb58244dddab7fd9a348d70090c3871004c320f38d` |

> Note: Release `master-1218-1f84309` ships a single `win-cpu-x64` zip containing runtime-dispatched `ggml-cpu-*.dll` backends (`haswell`, `alderlake`, `skylakex`, `sse42`, `x64`, etc.) rather than a separate `-avx2` archive.

## 3. Benchmark Results

All runs used `--prompt-file`, `--steps 20`, `--disable-image-metadata`, `CreateNoWindow = true`, `UseShellExecute = false`.

### 3.1 SD 1.5 (512x512, 20 steps)

| Backend | Run | Total Wall Time | Tensor Load Sum | Prompt Encode | Sampling Time | Step Speed (steady) | VAE Decode | Peak Working Set |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Vulkan (cold / shader JIT) | 1 | 67.52 s | 3.85 s | 4.51 s | 36.89 s | 4.27–4.65 it/s (step 1: 32.65 s) | 16.94 s | 1,259.9 MB |
| Vulkan (warm) | 1 | 12.45 s | 3.27 s | 0.53 s | 8.96 s | 4.31–4.64 it/s (step 1: 3.15 s) | 0.51 s | 1,140.8 MB |
| Vulkan (warm) | 2 | 12.50 s | 3.27 s | 0.52 s | 8.94 s | 4.14–4.59 it/s (step 1: 3.11 s) | 0.51 s | 1,225.3 MB |
| Vulkan (warm) | 3 | 11.31 s | 3.02 s | 0.47 s | 8.60 s | 4.26–4.52 it/s (step 1: 2.87 s) | 0.50 s | 1,197.0 MB |
| CPU (`win-cpu-x64`) | 1 | 437.21 s | 3.12 s | 0.81 s | 401.89 s | 18.89–23.20 s/it | 33.14 s | 2,791.5 MB |

- **Spawn-to-first-progress latency (SD 1.5 Vulkan warm, dedicated timing run):** `3,088 ms` from `Process.Start` to first progress bar (`|` bar); `8,552 ms` to step `1/20` completion (`13,861 ms` total).

### 3.2 SDXL 1.0 (1024x1024, 20 steps)

| Backend | Run | Total Wall Time | Tensor Load Sum | Prompt Encode | Sampling Time | Step Speed (steady) | VAE Decode | Peak Working Set |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Vulkan | 1 | 43.00 s | 5.90 s | 2.07 s | 35.13 s | 1.18–1.32 s/it (step 1: 9.84 s) | 1.89 s | 560.7 MB |
| Vulkan | 2 | 42.86 s | 5.04 s | 1.74 s | 30.45 s | 1.21–1.41 s/it (step 1: 4.98 s) | 7.67 s | 529.1 MB |
| Vulkan | 3 | 44.12 s | 4.87 s | 1.59 s | 32.45 s | 1.28–1.52 s/it (step 1: 4.93 s) | 7.84 s | 526.9 MB |
| CPU (`win-cpu-x64`) | 1 | 2,900.48 s | 5.77 s | 6.06 s | 2,756.12 s | 136.18–144.60 s/it | 136.40 s | 7,911.8 MB |

- **Spawn-to-first-progress latency (SDXL Vulkan warm, dedicated timing run):** `3,059 ms` from `Process.Start` to first progress bar (`|` bar); `9,611 ms` to step `1/20` completion (`41,938 ms` total).

## 4. Verbatim Progress-Line Format (Test Fixtures)

`sd-cli` writes status lines and `\r`-delimited ANSI progress bars (`\x1b[K` / `[K`) to `stdout` and backend init lines to `stderr`. Neither stream includes the prompt text.

### `stdout` (verbatim lines, prompt-free)

```text
[I] Detected model family: SD 1.x (v1-5-pruned-emaonly.safetensors) --- generation.cpp:139
[I] loading 1/1145 tensors from E:\Models\stable-diffusion\v1-5-pruned-emaonly.safetensors --- model_loader.cpp:1226
  |##################################################| 1/1 -   0.35MB/s [K
[I] loading tensors completed, taking 0.01s (read: 0.00s, memcpy: 0.00s, convert: 0.00s, copy_to_backend: 0.00s) --- model_loader.cpp:1490
[I] sampling started: method=euler_a, steps=20 --- sampling.cpp:59
  |==>                                               |  1/20 -   3.15s/it - ETA 00:59 [K
  |=====>                                            |  2/20 -   4.26it/s - ETA 00:30 [K
  |===================>                              |  8/20 -   4.63it/s - ETA 00:07 [K
  |==================================================| 20/20 -   4.31it/s [K
[I] sample completed in 8.96 s --- executor.cpp:249
[I] vae_decode completed in 510.45 ms --- executor.cpp:249
[I] save result image 0 to 'E:\tmp\sd-spike\sd15-vulkan-warm-1.png' (success) --- main.cpp:480
[I] 1/1 images saved --- main.cpp:556
```

### `stderr` (verbatim lines)

```text
ggml_vulkan: Found 2 Vulkan devices:
ggml_vulkan: 0 = NVIDIA GeForce RTX 2070 (NVIDIA) | uma: 0 | rebar: 0 | fp16: 1 | bf16: 1 | fp4: 0 | warp size: 32 | shared memory: 49152 | int dot: 1 | matrix cores: NV_coopmat2
ggml_vulkan: 1 = Intel(R) UHD Graphics (Intel Corporation) | uma: 1 | rebar: 1 | fp16: 1 | bf16: 0 | fp4: 0 | warp size: 32 | shared memory: 32768 | int dot: 0 | matrix cores: none
load_backend: loaded Vulkan backend from E:\tmp\sd-spike\vulkan\ggml-vulkan.dll
load_backend: loaded CPU backend from E:\tmp\sd-spike\vulkan\ggml-cpu-haswell.dll
```

## 5. Operational & Security Checks

- **Cancel latency (process termination via `Process.Kill()`):**
  - During model loading (`500 ms` after spawn): **`660 ms`** until `HasExited = true` and PID absent from `Get-Process`.
  - During sampling (`5,000 ms` after spawn): **`284 ms`** until `HasExited = true` and PID absent from `Get-Process`.
- **PNG metadata stripping:** `--disable-image-metadata` is supported (`do not embed generation metadata in image or video files`). Inspecting `sd15-vulkan-1.png` confirmed only `IHDR (13 bytes)`, `IDAT (556263 bytes)`, and `IEND (0 bytes)` chunks — no `tEXt`, `iTXt`, or `zTXt` chunks.
- **Prompt from file:** `--prompt-file <path>` and `--negative-prompt-file <path>` are supported and verified.
- **Offline / no-network & no listening socket:** `--autodl` defaults to `off`; `netstat -ano` filtered by the `sd-cli.exe` PID during both SD 1.5 and SDXL runs returned `0` entries (no listening sockets, no outbound connections).
- **`CREATE_NO_WINDOW`:** All runs were spawned with `CreateNoWindow = true, UseShellExecute = false`; no console window appeared.

## 6. `sd-server` Re-Check (ADR 0002 D3 Conditions)

Tested `sd-server.exe` (`master-1218-1f84309`) with `--listen-ip 127.0.0.1 --listen-port 18766 --api-key test-secret-key`:

1. **API-key authentication (`--api-key` / `--api-key-file`):**
   - Unauthenticated `GET /v1/models`: **`401 Unauthorized`**.
   - `GET /v1/models` with `Authorization: Bearer test-secret-key`: **`200 OK`**.
   - `GET /v1/models` with `X-Api-Key: test-secret-key`: **`200 OK`**.
2. **CORS behavior (`--cors-origins`, default: none):**
   - `GET /v1/models` with valid `Authorization` and `Origin: https://evil.example.com`: **`403 Forbidden`**, no `Access-Control-Allow-Origin` header.
   - `OPTIONS /v1/models` preflight with `Origin: https://evil.example.com`: **`403 Forbidden`**, no `Access-Control-Allow-Origin` header.

Both ADR 0002 D3 security prerequisites are now implemented upstream in `master-1218-1f84309`.

## 7. Server-Mode Trigger Evaluation & Decision

Per [docs/phase7-implementation-plan.md](../phase7-implementation-plan.md#server-mode-trigger), moving to `sd-server` is triggered if Vulkan measurements on tier B hardware exceed either threshold:

1. **Median per-job SDXL (1024x1024) model load time > 15 s:**
   - Measured tensor load sum across 3 runs: `5.90 s`, **`5.04 s`** (median), `4.87 s` (spawn-to-first-progress: `3.06 s`; total pre-sampling load + prompt encode: `6.78 s` median).
   - **Result:** **Does not trigger** (`5.04 s <= 15 s`).
2. **SD 1.5 (512x512) model load time > 50% of total job wall time:**
   - Measured warm Vulkan runs: `3.27 s / 12.45 s = 26.3%`, `3.27 s / 12.50 s = 26.2%`, `3.02 s / 11.31 s = 26.7%` (median **`26.3%`**).
   - **Result:** **Does not trigger** (`26.3% <= 50%`).

### Recommendation: **GO on ADR 0002 D3 (Per-Job `sd-cli` Transport)**

- Per-job `sd-cli` meets all performance, privacy, security, and cancellation requirements without opening a listening socket or carrying server lifecycle complexity.
- Neither server-mode trigger threshold was exceeded; per-job `sd-cli` should ship in Phase 7 v1 and be re-evaluated only if a future pin bump or model tier trips the trigger.
- **Maintainer sign-off:** **GO** — approved by the maintainer on **2026-12-11**. ADR 0002 D3 is accepted: per-job `sd-cli` is the Phase 7 v1 transport; `sd-server` may be reconsidered only under the D3 conditions if a server-mode trigger trips on a future pin.
