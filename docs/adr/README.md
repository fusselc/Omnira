# Architecture Decision Records

This directory records significant architecture decisions for Omnira. ADRs are
canonical; implementation and other docs should defer to them for the decision
itself and link here for historical context.

| ADR | Title | Status |
|-----|-------|--------|
| [0001](0001-rust-tauri-core-orchestrator.md) | Rust/Tauri core orchestrator instead of Python/FastAPI sidecar | Accepted |
| [0002](0002-image-provider-worker.md) | stable-diffusion.cpp as the Phase 7 image worker | Accepted (spike GO; Create hidden) |

When adding an ADR, use the next sequential number, keep ASCII-safe punctuation,
and update this index in the same change.
