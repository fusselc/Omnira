# Omnira

**Local AI chat for Windows, using your own GGUF models.**

[![Windows tests](https://github.com/fusselc/Omnira/actions/workflows/windows-test.yml/badge.svg?branch=main)](https://github.com/fusselc/Omnira/actions/workflows/windows-test.yml)
[![Rust audit](https://github.com/fusselc/Omnira/actions/workflows/rust-audit.yml/badge.svg?branch=main)](https://github.com/fusselc/Omnira/actions/workflows/rust-audit.yml)
[![Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-blue)](LICENSE)

Omnira is a Windows-first, local-first open-source desktop workspace. The
current product focuses on making local AI chat approachable while preserving
privacy, model ownership and power-user control.

## What works today

| Capability | Status on `main` |
| --- | --- |
| Local GGUF chat | Stream, stop, unload, and resume conversations |
| Model registry | Reference existing files in place; remove an entry without deleting the file |
| Local settings and history | SQLite storage, themes, diagnostics, redacted export |
| Runtime selection | Vulkan or CPU; optional CUDA runtime for NVIDIA, with fallback |
| Image generation / Create | In development; not available as an active release screen |
| Voice, video, agents, RAG, plugins, ONNX/NPU | Planned or deferred; not shipped |

The previous internal Windows alpha, `v0.1.0-alpha`, predates CUDA routing.
[Its signed-off checklist](docs/alpha-readiness-checklist.md) is historical,
not proof that a newer build or GPU has been tested. On current main, CUDA
routing code has landed (Phase 6); CUDA binaries are opt-in for the build.
The Phase 7 release criteria must pass before Create may be exposed.
See the [roadmap](docs/roadmap.md) and [capability map](docs/capability-map.md).

The [Step 8 candidate](docs/evidence/phase7-step8-release-acceptance.md)
exposes Create for installed Windows acceptance only. Its local image worker
runs once per job, using an existing image model. This is not a feature of
the current release or evidence of GPU use.

## Start here

The current product uses an existing GGUF model file. Select it in Models and
Omnira starts a managed local llama-server process. Ask a question, stop
generation if needed, and reopen the app to resume the conversation. No
separate Python, Docker, terminal service or account is needed in the installed
app. No public installer download is promised here; the historical internal
alpha and release evidence are described in the [release notes](docs/release-notes-0.1.0-alpha.md).

### Build from source (Windows 10/11 x64)

Install Rust with the MSVC target, Node.js, Microsoft's C++ Build Tools, and
WebView2. Follow [the full development guide](docs/development.md).

```powershell
git clone https://github.com/fusselc/Omnira.git
cd Omnira/apps/desktop
npm ci
powershell -ExecutionPolicy Bypass -File ../../scripts/packaging/fetch-llama-server.ps1
npm run tauri:dev
```

Add `-IncludeCuda` to the fetch command for the optional pinned CUDA runtime.
The NVIDIA device and binary checks determine whether it enters the selection
order. Runtime labels identify the selected executable variant, not measured
GPU utilization. Driver support and actual acceleration need hardware testing.

For a browser-only UI preview (mocked backend), run `npm run dev` instead.
It does not validate native inference. For an NSIS installer, follow the
[build and release instructions](docs/development.md#build-a-release-bundle)
and [QA checklist](docs/release-qa-checklist.md).

### Development checks

From `apps/desktop`:

```powershell
npm test
npm run build
cd src-tauri
cargo test --locked --lib
cargo test --locked --test storage_tests
```

GitHub Actions runs frontend and Windows Rust checks. Fixture-dependent runtime
spikes and opt-in image tests may skip without models and engines; green CI
is not evidence of installed GPU or disconnected operation.

## Architecture

```mermaid
flowchart LR
    U["React + TypeScript UI"] <-->|"Typed IPC"| C["Tauri / Rust core"]
    C --> R["Managed llama-server"]
    C --> D["Local SQLite + settings"]
    R --> M["Existing GGUF files"]
```

- Rust owns process supervision, persistence, configuration and typed IPC.
- The managed llama-server listens on loopback with a per-session API key.
- Conversations, settings and model registry live in `%LOCALAPPDATA%\Omnira\`.
- No telemetry, account requirement or default external calls. Model inference
  runs locally; model/runtime acquisition happens separately.

[Architecture](docs/architecture.md) · [Privacy](docs/privacy.md) · [Data ownership](docs/data-ownership-and-storage.md) · [Security](SECURITY.md)

## Project direction

Omnira aims to route different models and tasks through the best-fit local
open-source runtimes. CUDA chat was added to the existing ChatProvider; image
generation, Windows ML/ONNX, voice, RAG, agents and other providers are subject
to the separate, ordered [roadmap](docs/roadmap.md) and explicit acceptance gates.
None of those future features are advertised as current capability.

## Contributing and license

Read [CONTRIBUTING.md](CONTRIBUTING.md), the [development guide](docs/development.md),
and [the runtime decisions](docs/runtimes-and-routing.md). File supported feature
requests and bugs via GitHub Issues; report vulnerabilities privately using
[SECURITY.md](SECURITY.md).

Apache License 2.0. Bundled third-party components are attributed in
[THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
