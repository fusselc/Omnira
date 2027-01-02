# Data Ownership and Storage

Omnira makes data ownership obvious: conversations, settings, model references,
logs, and diagnostics stay on the user's device by default, in locations the
Settings screen displays plainly.

## 1. Data locations (Windows)

Everything lives under `%LOCALAPPDATA%\Omnira\`:

| Path | Contents | Format |
|---|---|---|
| `config\settings.json` | User preferences | Human-readable JSON |
| `data\omnira.db` | Structured state | SQLite |
| `logs\` | Local, prompt-free logs | Rotated text files |
| `diagnostics\` | Optional export reports | JSON |

**Phase 7 storage layer (Step 4 has landed; Create is not a shipped
screen):** generated images under `images\`, a per-job
`images\.staging\<job_id>\` directory, and `image_models` / `images` tables in
`data\omnira.db` (created with `CREATE TABLE IF NOT EXISTS`, so opening an
existing database adds them without touching chat rows). Image model files
are referenced in place like GGUF files. The Create screen is **not shipped**
and stays hidden until every Phase 7 done criterion passes; see
[image-provider.md](image-provider.md) sections 6-8.

`%LOCALAPPDATA%` (not `%APPDATA%`) is deliberate: a local-first app with a
SQLite database should not ride along with roaming profile sync.

## 2. SQLite (structured state)

`data\omnira.db` stores:

- **conversations** -- id, title, created/updated timestamps, model reference
  (the model registry UUID). That UUID is stable for a given GGUF path:
  removing a registry entry and later adding the same file reuses the id so
  existing conversations keep resolving.
- **messages** -- id, conversation id, role, content, created timestamp,
  status (`complete`, `interrupted`).
- **models** -- registry entries: id, friendly name, absolute file path, file
  size, GGUF metadata (trained context length), last-used timestamp, status.
- **image_models** -- Phase 7 registry entries (separate from chat `models`):
  id, display name, absolute in-place path (`UNIQUE`), file size, format
  (`safetensors` / `gguf`), architecture (`sd1` / `sd2` / `sdxl`), added and
  last-used timestamps. Validated by header sniffing at add time; status
  (ok / missing / invalid / unsupported) is computed at read.
- **images** -- generated-image metadata: id, originating image-model id
  (**no foreign key**, so removing an image model keeps its images), prompt
  and negative prompt (SQLite only -- never written into the PNG), dimensions,
  steps, cfg scale, seed, sampler, runtime variant, the PNG `file_name`
  (relative to `images\` only), file size, duration, created timestamp. Jobs
  are in-memory only; there is no persisted job table.
- **model_path_ids** -- internal path→id index used to keep the UUID stable
  across remove-then-add of the same file. Not a user-visible registry;
  `UNIQUE(path)` on `models` still means one live registry row per path.
- **model_id_history** -- tombstones of registry ids used for a path, written
  on add and on remove. A later add of the same file rewrites conversations
  still pointing at a previous id for that path.
- On startup, if exactly one model is registered, conversations whose
  `model_id` is missing from the registry **and** has no `model_id_history`
  row are rebound to that model. This repairs threads orphaned before path→id
  tracking existed. Ids that were removed (history present) are not guessed
  onto the remaining model; re-adding that file restores them. With zero or
  several registered models the Chat "Go to Models" banner remains.

### Message persistence contract (stream boundaries)

- The user message is persisted via Tauri command **before** the streaming
  request starts.
- On cancellation, the partial assistant content received so far is persisted
  and marked `interrupted`.
- On completion, the final assistant message is persisted as `complete`.
- A crash mid-stream must never lose the user's message.

## 3. Config (human-readable preferences)

`config\settings.json` stores user-editable preferences:

- Theme preference
- `chat_context_tokens`: chat context ceiling in tokens, a power of two from
  2,048 to 131,072. Missing or unsupported values use 8,192 without resetting
  other preferences. No conversation content is stored in this field.
- Advanced runtime preferences (custom runtime path override, recorded working
  runtime variant)
- Onboarding complete flag
- Session continuity: the conversation id to reopen on next launch, cleared
  automatically when that conversation is deleted

Data paths are not stored as preferences. They are derived from
`%LOCALAPPDATA%\Omnira\` and shown read-only on Settings. There is no model
search-path list and no user-chosen data location.

## 4. Logs

Local and prompt-free by default: app lifecycle events, runtime
startup/shutdown and failures, structured error codes, minimal generation
metadata (timings, token counts). Never prompt or response content. See
`docs/local-security-boundary.md`.

## 5. Model file strategy

- Import **references GGUF files in place**. Omnira does not copy model files
  by default (an optional copy-to-managed-library may come later).
- If a referenced file is moved or deleted, the Models screen shows a clear
  missing-file warning (`ModelFileMissing`); chat with that model is blocked
  until resolved.
- **Removing a model from Omnira removes only the registry entry.** The
  underlying model file is never deleted by default. The path→id mapping is
  retained so adding that same file later reuses the previous registry UUID
  and existing conversations stay bound to it.

## 6. Deletion and retention (MVP)

- Delete a single conversation.
- Clear all conversations.
- Remove a model registry entry (file untouched).
- Deleting a conversation or image, or clearing all of either, also purges the
  text from `omnira.db` and its write-ahead log (`secure_delete`, `VACUUM`,
  then a truncating checkpoint). The same purge runs when the database opens,
  which covers leftovers from earlier builds. This is not forensic erasure:
  blocks freed on the drive, backups, and file-system snapshots are outside
  Omnira's control.
- Phase 7 storage layer (Step 4): delete an image removes its row, then its
  file (a failed file delete leaves the file for startup reconciliation and
  does not fail the delete); clear-all-images does the same per row, then
  removes remaining regular files under `images\`, and is refused while an
  image job is active (enforced by the Step 5 IPC layer passing that state
  into the storage function); removing an image model removes only its
  registry row -- the model file and its generated images are kept. Startup
  reconciliation (storage function added in Step 4, called at startup from
  Step 5) purges `images\.staging\`, deletes row-less files in `images\`,
  reports rows with missing files without dropping them, and sweeps stale
  `omnira-image-prompt-<uuid>` temp directories older than process start.
  Paths are validated to stay inside `images\`; symlinks/reparse points are
  never followed out.
- Settings shows exactly where Omnira stores local data.

## 7. Diagnostics export

The Advanced Diagnostics screen offers a diagnostic export (a JSON report)
containing runtime status, recent logs, and configuration. By default the export is
**redacted**: user account names in paths, model file paths, and any content
fields are masked. Full unredacted export requires an explicit opt-in at
export time.

## 8. What is never stored or collected

No telemetry, no analytics, no crash uploads, no cloud copies of any user
data. Nothing leaves the machine unless the user manually shares an export
file themselves.
