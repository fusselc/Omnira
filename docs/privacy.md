# Privacy

Omnira's privacy position, in plain language: **nothing leaves your computer.**

## What Omnira does not do

- No telemetry or analytics of any kind.
- No user accounts or sign-in.
- No cloud sync.
- No crash uploads.
- No update checks or phone-home calls.
- No external network calls by default, for any reason.

Omnira is fully functional with the internet disconnected after installation,
assuming you already have a local GGUF model. This is a tested release
requirement, not a slogan.

## Where your data lives

Everything is on your machine under `%LOCALAPPDATA%\Omnira\`: conversations and
model registry in a local SQLite database, preferences in a readable JSON file,
and local log files. The Settings screen shows these locations. See
`docs/data-ownership-and-storage.md`.

Your model files are never copied, moved, or modified. Omnira references them
where they already are, and removing a model from Omnira never deletes the
file.

Phase 7 image storage (Step 4 has landed on `main`; the Create feature itself
is not shipped): finished images live under `%LOCALAPPDATA%\Omnira\images\`
with their generation prompts kept only in the local SQLite database. Before
an image leaves its per-job staging directory, Omnira strips PNG
text/metadata chunks, so a shared or copied image file carries no prompt.
Local logs record only error codes, counts, sizes, and timings for image
storage -- never prompts, tensor names, or file contents.

In the Step 8 candidate, Settings shows the images folder and explains that
prompts are stored locally. Deleting or clearing images or conversations also
runs the [SQLite purge](data-ownership-and-storage.md#6-deletion-and-retention-mvp)
on the database and its write-ahead log. This is not forensic erasure of
disk blocks, snapshots or backups.

## Logs

Local logs never contain your prompts or the assistant's responses. They
record app lifecycle events, runtime start/stop, error codes, and minimal
timing metadata only.

## Diagnostics export

If you choose to export diagnostics (for a bug report, for example), the export
is redacted by default: user paths and content are masked. Including
unredacted details requires your explicit opt-in at export time, and the export
is a local file that only you decide to share.

## The future: network-using features

Post-MVP features such as optional web search (`WebSearchProvider`) and model
download assistance may involve the network. When they arrive:

- They will be off by default.
- They will ask clearly before any network access (explicit, understandable
  permission).
- The local-first defaults documented here will not change.
- Silent downloads of models or runtimes are never allowed.

Any future network-capable provider will require an explicit user permission
model, designed and documented before it ships. See also
[capability-map.md](capability-map.md) (navigation/status index) and
[runtimes-and-routing.md](runtimes-and-routing.md).

Cloud providers, accounts, sync, and telemetry are **not** planned as default
product behavior. Any optional cloud capability would require an explicit
future product decision, privacy design, and user permission model.

Agent, workflow, plugin, or tool side effects (when those features are designed)
require explicit per-action user approval by default; that is a separate
guardrail from network permission. See [roadmap.md](roadmap.md).
