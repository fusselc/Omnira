//! Phase 7 Step 4 storage layer: image model registry, generated-image
//! storage, PNG metadata stripping, and startup reconciliation.
//! (docs/image-provider.md sections 4-8 + 10, docs/phase7-implementation-plan.md
//! Step 4.)
//!
//! This module is Rust-core storage only: no IPC commands, no UI, and no
//! wiring into generation yet (Step 5 exposes it). Chat registry behaviour
//! is mirrored, never changed: header sniff before insert, duplicate add
//! returns the existing row, status computed at read, remove deletes the
//! registry row only. Jobs remain in-memory only; there is no job table.
//!
//! Security/logging rules honoured here: prompts, tensor names, raw header
//! JSON, and file contents are never logged (error codes, counts, and sizes
//! only); header parsing is bounded against hostile files; `.ckpt` / `.pt` /
//! `.pth` (pickle-based) files are rejected by extension and by magic and
//! are never deserialized; generated PNGs have text/ancillary metadata
//! chunks stripped before they leave staging.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rusqlite::OptionalExtension;
use uuid::Uuid;

use crate::errors::{AppError, ErrorCode};
use crate::gguf;
use crate::storage::{new_id, normalize_model_path, now, Storage};
use crate::types::{
    ImageArchitecture, ImageEntry, ImageModelEntry, ImageModelFormat, ImageModelStatus, ImageStatus,
};

// ---------------------------------------------------------------------------
// Header sniffing bounds
// ---------------------------------------------------------------------------

/// Safetensors header caps. Real single-file checkpoints are far below
/// these (SD 1.5: ~156 KiB / 1145 tensors; SDXL base: ~402 KiB / 2515
/// tensors, measured header-only on local files for Step 4).
const MAX_SAFETENSORS_HEADER_BYTES: u64 = 16 << 20;
const MAX_SAFETENSORS_TENSORS: usize = 10_000;
const MAX_TENSOR_DIMS: usize = 8;
const MAX_TENSOR_DIM: u64 = 100_000_000;
/// Generated PNGs are a few MiB; 256 MiB is a generous hostile-file cap.
const MAX_PNG_BYTES: usize = 256 << 20;
const MAX_PNG_CHUNK_BYTES: usize = 64 << 20;

const GGUF_MAGIC: [u8; 4] = *b"GGUF";

fn invalid(detail: impl Into<String>) -> AppError {
    AppError::new_for_image(ErrorCode::ModelFormatInvalid, Some(detail.into()))
}

fn unsupported(detail: impl Into<String>) -> AppError {
    AppError::new_for_image(ErrorCode::ImageModelUnsupported, Some(detail.into()))
}

fn output_failed(detail: impl Into<String>) -> AppError {
    AppError::new_for_image(ErrorCode::OutputWriteFailed, Some(detail.into()))
}

/// Result of a successful header sniff: format + architecture + file size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SniffedImageModel {
    pub format: ImageModelFormat,
    pub architecture: ImageArchitecture,
    pub file_size_bytes: u64,
}

/// Sniff a candidate image model file by reading its header only (never
/// tensor/weight data, never a whole multi-gigabyte file).
///
/// Rejection rules, in order:
/// - missing file -> `ModelFileMissing`
/// - `.ckpt` / `.pt` / `.pth` extension -> `ModelFormatInvalid`, outright,
///   before any content is interpreted (pickle loaders can execute code)
/// - zip (`PK\x03\x04`) or pickle (`\x80\x02`..=`\x80\x05`) magic ->
///   `ModelFormatInvalid`, never opened beyond the first bytes
/// - GGUF magic -> GGUF sniff (see `infer_gguf_architecture`); a valid LLM
///   GGUF (e.g. `general.architecture = "llama"`) is rejected with
///   `ImageModelUnsupported` (chosen code: the file is a valid GGUF, its
///   architecture is simply outside v1 image scope)
/// - otherwise the first 8 bytes are the safetensors header length
///   (little-endian); absurd lengths and lengths past EOF are rejected
///   before allocation, then the bounded JSON header is parsed
/// - valid file whose architecture is outside v1 (FLUX, SD3, Qwen-Image,
///   multi-component/diffusers layouts) -> `ImageModelUnsupported`
/// - corrupt/truncated anything -> `ModelFormatInvalid`
pub fn sniff_image_model(path: &Path) -> Result<SniffedImageModel, AppError> {
    if !path.is_file() {
        return Err(AppError::new_for_image(
            ErrorCode::ModelFileMissing,
            Some("image model file not found".into()),
        ));
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let ext = ext.to_ascii_lowercase();
        if ext == "ckpt" || ext == "pt" || ext == "pth" {
            return Err(invalid("excluded pickle-based checkpoint format"));
        }
    }
    let file_size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::new_for_image(
                ErrorCode::ModelFileMissing,
                Some("image model file not found".into()),
            ));
        }
        Err(_) => return Err(invalid("image model file could not be opened")),
    };
    let mut first = [0u8; 8];
    file.read_exact(&mut first)
        .map_err(|_| invalid("truncated header"))?;

    // Excluded containers by magic: zip archives (torch `.pt` saves) and
    // pickle streams. Only the first bytes were read; nothing is loaded.
    let is_zip = first[0] == 0x50 && first[1] == 0x4B && first[2] == 0x03 && first[3] == 0x04;
    let is_pickle = first[0] == 0x80 && (0x02..=0x05).contains(&first[1]);
    if is_zip || is_pickle {
        return Err(invalid("excluded pickle-based checkpoint format"));
    }

    if first[..4] == GGUF_MAGIC {
        let detailed = gguf::inspect_detailed(path)?;
        let architecture = infer_gguf_architecture(&detailed)?;
        return Ok(SniffedImageModel {
            format: ImageModelFormat::Gguf,
            architecture,
            file_size_bytes,
        });
    }

    // Safetensors: 8-byte little-endian header length, then JSON header.
    let header_len = u64::from_le_bytes(first);
    if header_len == 0 || header_len > MAX_SAFETENSORS_HEADER_BYTES {
        return Err(invalid(format!(
            "safetensors header length out of bounds: {header_len}"
        )));
    }
    if header_len > file_size_bytes.saturating_sub(8) {
        return Err(invalid(format!(
            "safetensors header length past end of file: {header_len}"
        )));
    }
    let mut header = vec![0u8; header_len as usize];
    file.read_exact(&mut header)
        .map_err(|_| invalid("truncated safetensors header"))?;
    let (tensors, metadata_arch) = parse_safetensors_header(&header)?;
    let architecture = infer_safetensors_architecture(&tensors, metadata_arch.as_deref())?;
    Ok(SniffedImageModel {
        format: ImageModelFormat::Safetensors,
        architecture,
        file_size_bytes,
    })
}

/// Parse the bounded safetensors JSON header into (tensor name, shape)
/// pairs plus the optional `modelspec.architecture` metadata string.
/// Names/shapes are used only for in-process classification; errors carry
/// counts only, never names or raw JSON.
fn parse_safetensors_header(
    header: &[u8],
) -> Result<(Vec<(String, Vec<u64>)>, Option<String>), AppError> {
    let value: serde_json::Value =
        serde_json::from_slice(header).map_err(|_| invalid("safetensors header is not JSON"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| invalid("safetensors header is not a JSON object"))?;
    let metadata_arch = obj
        .get("__metadata__")
        .and_then(|m| m.get("modelspec.architecture"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let mut tensors = Vec::new();
    for (name, entry) in obj {
        if name == "__metadata__" {
            continue;
        }
        let dims = parse_shape(entry)?;
        tensors.push((name.clone(), dims));
        if tensors.len() > MAX_SAFETENSORS_TENSORS {
            return Err(invalid(format!(
                "safetensors tensor count out of bounds: {}",
                tensors.len()
            )));
        }
    }
    if tensors.is_empty() {
        return Err(invalid("safetensors header has no tensors"));
    }
    Ok((tensors, metadata_arch))
}

fn parse_shape(entry: &serde_json::Value) -> Result<Vec<u64>, AppError> {
    let shape = entry
        .get("shape")
        .and_then(|s| s.as_array())
        .ok_or_else(|| invalid("safetensors tensor entry has no shape"))?;
    if shape.len() > MAX_TENSOR_DIMS {
        return Err(invalid("safetensors tensor rank out of bounds"));
    }
    let mut dims = Vec::with_capacity(shape.len());
    for d in shape {
        let d = d
            .as_u64()
            .ok_or_else(|| invalid("safetensors tensor dimension is not a non-negative integer"))?;
        if d > MAX_TENSOR_DIM {
            return Err(invalid("safetensors tensor dimension out of bounds"));
        }
        dims.push(d);
    }
    Ok(dims)
}

#[derive(PartialEq)]
enum ContextDim {
    Known(u64),
    Unknown,
    Conflict,
}

/// Context dimension from safetensors (PyTorch-ordered) shapes.
///
/// Primary signal: cross-attention `attn2.to_k` / `attn2.to_v` weight
/// shapes `[out, context_dim]` (768 = SD 1.x CLIP ViT-L, 1024 = SD 2.x
/// OpenCLIP ViT-H, 2048 = SDXL CLIP-L+CLIP-G concat). Fallback when no
/// attn2 tensor exists: text-encoder `position_embedding.weight`
/// `[77, context_dim]` or `token_embedding.weight` `[49408, context_dim]`.
/// All candidates within the chosen signal family must agree; disagreement
/// is `Conflict` (hostile/corrupt mix), never a guess.
fn safetensors_context_dim(tensors: &[(String, Vec<u64>)]) -> ContextDim {
    let attn = consensus(
        tensors
            .iter()
            .filter(|(n, s)| {
                (n.contains("attn2.to_k.weight") || n.contains("attn2.to_v.weight")) && s.len() == 2
            })
            .filter_map(|(_, s)| s.last().copied()),
    );
    if attn != ContextDim::Unknown {
        return attn;
    }
    consensus(tensors.iter().filter_map(|(n, s)| {
        if s.len() == 2
            && (n.contains("position_embedding.weight") || n.contains("token_embedding.weight"))
        {
            s.last().copied()
        } else {
            None
        }
    }))
}

fn consensus<I: Iterator<Item = u64>>(values: I) -> ContextDim {
    let mut found: Option<u64> = None;
    for v in values {
        match found {
            None => found = Some(v),
            Some(prev) if prev == v => {}
            Some(_) => return ContextDim::Conflict,
        }
    }
    match found {
        Some(v) => ContextDim::Known(v),
        None => ContextDim::Unknown,
    }
}

/// Safetensors architecture heuristics (single-file LDM checkpoints),
/// applied in order:
/// 1. FLUX (`double_blocks.` / `single_blocks.`) or SD3 (`joint_blocks.`)
///    tensor signatures, or a `modelspec.architecture` naming FLUX/SD3/
///    Qwen -> `ImageModelUnsupported`.
/// 2. SDXL: a second text encoder (`conditioner.embedders.1.`), the
///    pooled-conditioning embedding (`label_emb.` in LDM naming,
///    `add_embedding.` in diffusers naming), a 2048 context dimension, or
///    modelspec naming SDXL -> `sdxl`. (SDXL Turbo maps here too.)
/// 3. No LDM UNet structure (`input_blocks.`) at all -> valid safetensors
///    but not a v1 single-file checkpoint (diffusers/multi-component
///    layouts such as Qwen-Image) -> `ImageModelUnsupported`.
/// 4. LDM structure + context 768 -> `sd1`, 1024 -> `sd2` (SD 2.x Turbo
///    maps here). A present-but-unrecognised context dimension ->
///    `ImageModelUnsupported`; no context signal and no modelspec hint ->
///    `ModelFormatInvalid`.
fn infer_safetensors_architecture(
    tensors: &[(String, Vec<u64>)],
    metadata_arch: Option<&str>,
) -> Result<ImageArchitecture, AppError> {
    let has = |needle: &str| tensors.iter().any(|(n, _)| n.contains(needle));
    if has("double_blocks.") || has("single_blocks.") || has("joint_blocks.") {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }
    let meta = metadata_arch.map(|s| s.to_ascii_lowercase());
    let meta_is = |needle: &str| meta.as_deref().is_some_and(|m| m.contains(needle));
    if meta_is("flux") || meta_is("sd3") || meta_is("stable-diffusion-3") || meta_is("qwen") {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }

    let has_ldm =
        has(".input_blocks.") || tensors.iter().any(|(n, _)| n.starts_with("input_blocks."));
    let ctx = safetensors_context_dim(tensors);
    let is_sdxl = has("conditioner.embedders.1.")
        || has(".embedders.1.")
        || has("label_emb.")
        || has("add_embedding.")
        || ctx == ContextDim::Known(2048)
        || meta_is("stable-diffusion-xl")
        || meta_is("sdxl");
    if is_sdxl {
        return Ok(ImageArchitecture::Sdxl);
    }
    if !has_ldm {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }
    match ctx {
        ContextDim::Known(768) => Ok(ImageArchitecture::Sd1),
        ContextDim::Known(1024) => Ok(ImageArchitecture::Sd2),
        ContextDim::Known(_) => Err(unsupported("image model architecture is outside v1 scope")),
        ContextDim::Conflict => Err(invalid("inconsistent tensor shapes in header")),
        ContextDim::Unknown => {
            if meta_is("stable-diffusion-v2") || meta_is("sd2") {
                Ok(ImageArchitecture::Sd2)
            } else if meta_is("stable-diffusion-v1") || meta_is("sd1") {
                Ok(ImageArchitecture::Sd1)
            } else {
                Err(invalid(
                    "image model architecture not identifiable from header",
                ))
            }
        }
    }
}

/// GGUF context dimension, order-insensitive: GGUF stores dimensions in
/// reverse (innermost-first) order versus safetensors, so a 2-D weight
/// shape is matched by containing the context size (768/1024/2048) rather
/// than by position. Hidden sizes (320/640/1280) never collide with the
/// context candidates except that SDXL's 2048 context is unambiguous.
fn gguf_context_dim(tensors: &[gguf::GgufTensorInfo]) -> ContextDim {
    let from = |pred: &dyn Fn(&str) -> bool| -> ContextDim {
        let mut found: Option<u64> = None;
        for t in tensors {
            if t.dims.len() == 2 && pred(&t.name) {
                for cand in [2048u64, 1024, 768] {
                    if t.dims.contains(&cand) {
                        match found {
                            None => found = Some(cand),
                            Some(prev) if prev == cand => {}
                            Some(_) => return ContextDim::Conflict,
                        }
                        break;
                    }
                }
            }
        }
        match found {
            Some(v) => ContextDim::Known(v),
            None => ContextDim::Unknown,
        }
    };
    let attn = from(&|n: &str| n.contains("attn2.to_k") || n.contains("attn2.to_v"));
    if attn != ContextDim::Unknown {
        return attn;
    }
    from(&|n: &str| n.contains("position_embedding") || n.contains("token_embedding"))
}

/// GGUF architecture heuristics for stable-diffusion.cpp-compatible
/// single-file diffusion GGUFs, applied in order:
/// 1. FLUX/SD3 tensor signatures (`double_blocks.`/`single_blocks.`/
///    `joint_blocks.`) or architecture metadata naming FLUX/SD3/Qwen ->
///    `ImageModelUnsupported`.
/// 2. SDXL tensor signals (`label_emb.`/`add_embedding.`/`embedders.1.`,
///    or a 2048 context dimension) -> `sdxl`.
/// 3. LDM tensor structure (`input_blocks.`) + context 768/1024 ->
///    `sd1`/`sd2`.
/// 4. Architecture metadata hints alone (`sdxl`/`stable-diffusion-xl`,
///    `stable-diffusion-v1`, `stable-diffusion-v2`) -> mapped base arch.
/// 5. LDM structure with an unrecognised context dimension, or generic
///    diffusion metadata with no determinable architecture ->
///    `ImageModelUnsupported`.
/// 6. Any other non-empty `general.architecture` (LLM GGUFs such as
///    `llama`/`qwen2`, or other loaders) with no diffusion tensor signals
///    -> `ImageModelUnsupported` (the chosen code for valid-but-wrong-kind
///    GGUFs; documented in image-provider.md section 7 notes).
/// 7. No diffusion signal and no architecture metadata ->
///    `ModelFormatInvalid`.
fn infer_gguf_architecture(info: &gguf::GgufDetailedInfo) -> Result<ImageArchitecture, AppError> {
    let has = |needle: &str| info.tensors.iter().any(|t| t.name.contains(needle));
    if has("double_blocks.") || has("single_blocks.") || has("joint_blocks.") {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }
    let meta_values: Vec<String> = info
        .metadata_hints
        .iter()
        .map(|(_, v)| v.to_ascii_lowercase())
        .chain(
            info.general_architecture
                .iter()
                .map(|s| s.to_ascii_lowercase()),
        )
        .collect();
    let meta_has = |needle: &str| meta_values.iter().any(|m| m.contains(needle));
    if meta_has("flux") || meta_has("sd3") || meta_has("stable-diffusion-3") || meta_has("qwen") {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }

    let ctx = gguf_context_dim(&info.tensors);
    let has_ldm = has(".input_blocks.")
        || info
            .tensors
            .iter()
            .any(|t| t.name.starts_with("input_blocks."));
    let is_sdxl = has("label_emb.")
        || has("add_embedding.")
        || has(".embedders.1.")
        || ctx == ContextDim::Known(2048);
    if is_sdxl {
        return Ok(ImageArchitecture::Sdxl);
    }
    if has_ldm {
        match ctx {
            ContextDim::Known(768) => return Ok(ImageArchitecture::Sd1),
            ContextDim::Known(1024) => return Ok(ImageArchitecture::Sd2),
            ContextDim::Known(_) => {
                return Err(unsupported("image model architecture is outside v1 scope"));
            }
            ContextDim::Conflict => {
                return Err(invalid("inconsistent tensor shapes in header"));
            }
            ContextDim::Unknown => {}
        }
    }
    if meta_has("stable-diffusion-xl") || meta_has("sdxl") {
        return Ok(ImageArchitecture::Sdxl);
    }
    if meta_has("stable-diffusion-v2") {
        return Ok(ImageArchitecture::Sd2);
    }
    if meta_has("stable-diffusion-v1") {
        return Ok(ImageArchitecture::Sd1);
    }
    let generic_diffusion = meta_has("stable-diffusion") || meta_has("diffusion");
    let other_architecture = info
        .general_architecture
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if generic_diffusion || has_ldm {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }
    if other_architecture {
        return Err(unsupported("image model architecture is outside v1 scope"));
    }
    Err(invalid("no diffusion architecture metadata in GGUF header"))
}

fn image_model_status(path: &str) -> ImageModelStatus {
    let p = Path::new(path);
    if !p.is_file() {
        return ImageModelStatus::Missing;
    }
    match sniff_image_model(p) {
        Ok(_) => ImageModelStatus::Ok,
        Err(e) => match e.code {
            ErrorCode::ModelFileMissing => ImageModelStatus::Missing,
            ErrorCode::ImageModelUnsupported => ImageModelStatus::Unsupported,
            _ => ImageModelStatus::Invalid,
        },
    }
}

// ---------------------------------------------------------------------------
// Image model registry (storage functions; no IPC in this step)
// ---------------------------------------------------------------------------

impl Storage {
    /// Register an image model in place: sniff the header first, then
    /// insert. Mirrors chat `add_model`: adding a path that is already
    /// registered updates that row (name/size/format/architecture) and
    /// returns the existing entry (same id).
    pub fn add_image_model(&self, path: &str) -> Result<ImageModelEntry, AppError> {
        let sniffed = sniff_image_model(Path::new(path))?;
        let name = Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Image model".to_string());
        let normalized = normalize_model_path(path);

        if let Some(existing_id) = self.live_image_model_id_for_normalized(&normalized)? {
            self.with(|c| {
                c.execute(
                    "UPDATE image_models SET name = ?1, path = ?2, file_size_bytes = ?3,
                     format = ?4, architecture = ?5 WHERE id = ?6",
                    rusqlite::params![
                        name,
                        path,
                        sniffed.file_size_bytes as i64,
                        sniffed.format.as_db_str(),
                        sniffed.architecture.as_db_str(),
                        existing_id
                    ],
                )?;
                Ok(())
            })?;
            return self
                .get_image_model(&existing_id)?
                .ok_or_else(|| AppError::from(rusqlite::Error::QueryReturnedNoRows));
        }

        let id = new_id();
        let added_at = now();
        let inserted = self.with(|c| {
            c.execute(
                "INSERT INTO image_models
                 (id, name, path, file_size_bytes, format, architecture, added_at, last_used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
                rusqlite::params![
                    id,
                    name,
                    path,
                    sniffed.file_size_bytes as i64,
                    sniffed.format.as_db_str(),
                    sniffed.architecture.as_db_str(),
                    added_at
                ],
            )?;
            Ok(())
        });
        if inserted.is_ok() {
            return self
                .get_image_model(&id)?
                .ok_or_else(|| AppError::from(rusqlite::Error::QueryReturnedNoRows));
        }
        // UNIQUE(path) race fallback: return the row that won.
        match self.image_model_by_path(path)? {
            Some(entry) => Ok(entry),
            None => Err(inserted.err().unwrap_or_else(|| {
                AppError::new_for_image(
                    ErrorCode::BackendUnavailable,
                    Some("image model insert failed".into()),
                )
            })),
        }
    }

    fn live_image_model_id_for_normalized(
        &self,
        normalized: &str,
    ) -> Result<Option<String>, AppError> {
        let rows: Vec<(String, String)> = self.with(|c| {
            let mut stmt = c.prepare("SELECT id, path FROM image_models")?;
            let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            mapped.collect()
        })?;
        Ok(rows
            .into_iter()
            .find_map(|(id, path)| (normalize_model_path(&path) == normalized).then_some(id)))
    }

    fn image_model_by_path(&self, path: &str) -> Result<Option<ImageModelEntry>, AppError> {
        Ok(self
            .list_image_models()?
            .into_iter()
            .find(|m| m.path == path))
    }

    /// List image models newest-first, status computed at read (mirrors
    /// chat `list_models`): missing file, invalid header, unsupported
    /// architecture, or ok.
    pub fn list_image_models(&self) -> Result<Vec<ImageModelEntry>, AppError> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, name, path, file_size_bytes, format, architecture, last_used_at, added_at
                 FROM image_models ORDER BY added_at DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                let path: String = r.get(2)?;
                let format_s: String = r.get(4)?;
                let arch_s: String = r.get(5)?;
                Ok(ImageModelEntry {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    path: path.clone(),
                    file_size_bytes: r.get::<_, i64>(3)? as u64,
                    format: ImageModelFormat::from_db_str(&format_s)
                        .unwrap_or(ImageModelFormat::Safetensors),
                    architecture: ImageArchitecture::from_db_str(&arch_s)
                        .unwrap_or(ImageArchitecture::Sd1),
                    last_used_at: r.get(6)?,
                    added_at: r.get(7)?,
                    status: image_model_status(&path),
                })
            })?;
            rows.collect()
        })
    }

    pub fn get_image_model(&self, id: &str) -> Result<Option<ImageModelEntry>, AppError> {
        Ok(self.list_image_models()?.into_iter().find(|m| m.id == id))
    }

    pub fn touch_image_model(&self, id: &str) -> Result<(), AppError> {
        let ts = now();
        self.with(|c| {
            c.execute(
                "UPDATE image_models SET last_used_at = ?1 WHERE id = ?2",
                rusqlite::params![ts, id],
            )?;
            Ok(())
        })
    }

    /// Removes only the registry row. Never touches the model file, and
    /// never touches `images` rows generated with it (`images.model_id`
    /// deliberately has no foreign key).
    pub fn remove_image_model(&self, id: &str) -> Result<(), AppError> {
        self.with(|c| {
            c.execute(
                "DELETE FROM image_models WHERE id = ?1",
                rusqlite::params![id],
            )?;
            Ok(())
        })
    }

    /// Renames the registry display name only; never renames the file.
    pub fn rename_image_model(&self, id: &str, name: &str) -> Result<(), AppError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(AppError::new_for_image(
                ErrorCode::UnknownRuntimeError,
                Some("Image model name cannot be empty".into()),
            ));
        }
        self.with(|c| {
            c.execute(
                "UPDATE image_models SET name = ?1 WHERE id = ?2",
                rusqlite::params![trimmed, id],
            )?;
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// Image records: listing, deletion, clear-all
// ---------------------------------------------------------------------------

/// A stored `file_name` is a single relative component only (never a path).
/// Beyond separators/roots, names Windows would resolve to a *different*
/// entry than the literal string are refused: `:` (drive prefix or NTFS
/// alternate-data-stream suffix such as `x.png:$DATA`), trailing dots or
/// spaces (stripped by Win32 path resolution, so `victim.png.` denotes
/// `victim.png`), a leading space (never generated), and reserved device
/// stems (`CON`, `AUX`, `COM1`, ... with or without an extension).
fn is_simple_file_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.ends_with('.')
        || name.starts_with(' ')
        || name.ends_with(' ')
    {
        return false;
    }
    if is_reserved_device_name(name) {
        return false;
    }
    Path::new(name).file_name().and_then(|s| s.to_str()) == Some(name)
        && !Path::new(name).is_absolute()
}

/// Windows reserved device names: the stem before the first dot,
/// case-insensitive, including the superscript-digit spellings
/// (`COM¹` is treated as `COM1` by Win32).
fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let normalized: String = stem
        .chars()
        .map(|c| match c {
            '\u{00B9}' => '1',
            '\u{00B2}' => '2',
            '\u{00B3}' => '3',
            c => c,
        })
        .collect();
    let upper = normalized.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let chars: Vec<char> = upper.chars().collect();
    chars.len() == 4
        && ('1'..='9').contains(&chars[3])
        && (upper.starts_with("COM") || upper.starts_with("LPT"))
}

fn image_row_status(images_dir: &Path, file_name: &str) -> ImageStatus {
    if is_simple_file_name(file_name) && image_file_present(images_dir, file_name) {
        ImageStatus::Ok
    } else {
        ImageStatus::Missing
    }
}

/// Present means: a regular file (not a symlink/reparse point) directly
/// inside `images_dir`.
fn image_file_present(images_dir: &Path, file_name: &str) -> bool {
    match std::fs::symlink_metadata(images_dir.join(file_name)) {
        Ok(m) => m.file_type().is_file() && !m.file_type().is_symlink(),
        Err(_) => false,
    }
}

/// Resolve a stored `file_name` to its path directly inside `images_dir`,
/// refusing any name that is not a single simple relative component (the
/// same validation deletion applies). Step 5's `image_read` uses this so a
/// tampered row can never aim a read outside `images\`.
pub fn resolve_image_file_path(images_dir: &Path, file_name: &str) -> Result<PathBuf, AppError> {
    if !is_simple_file_name(file_name) {
        return Err(output_failed("stored image file name is unsafe"));
    }
    Ok(images_dir.join(file_name))
}

/// Best-effort removal of one image file. Returns false (file left behind
/// for startup reconciliation) when the path is unsafe (outside
/// `images_dir`), is a symlink/reparse point, is not a regular file, or
/// deletion fails (e.g. locked). Never follows a link out of `images_dir`
/// and never deletes anything outside it.
fn try_remove_image_file(images_dir: &Path, file_name: &str) -> bool {
    if !is_simple_file_name(file_name) {
        return false;
    }
    let candidate = images_dir.join(file_name);
    let meta = match std::fs::symlink_metadata(&candidate) {
        Ok(m) => m,
        Err(_) => return false,
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return false;
    }
    let Ok(canon_dir) = std::fs::canonicalize(images_dir) else {
        return false;
    };
    let Ok(canon_file) = std::fs::canonicalize(&candidate) else {
        return false;
    };
    if canon_file.parent() != Some(canon_dir.as_path()) {
        return false;
    }
    std::fs::remove_file(&candidate).is_ok()
}

fn image_entry_from_row(
    row: &rusqlite::Row<'_>,
    images_dir: &Path,
) -> Result<ImageEntry, rusqlite::Error> {
    let file_name: String = row.get(11)?;
    let status = image_row_status(images_dir, &file_name);
    Ok(ImageEntry {
        id: row.get(0)?,
        model_id: row.get(1)?,
        prompt: row.get(2)?,
        negative_prompt: row.get(3)?,
        width: row.get::<_, i64>(4)? as u32,
        height: row.get::<_, i64>(5)? as u32,
        steps: row.get::<_, i64>(6)? as u32,
        cfg_scale: row.get(7)?,
        seed: row.get(8)?,
        sampler: row.get(9)?,
        runtime_variant: row.get(10)?,
        file_name,
        file_size_bytes: row.get::<_, i64>(12)? as u64,
        duration_ms: row.get::<_, i64>(13)? as u64,
        created_at: row.get(14)?,
        status,
    })
}

const IMAGE_COLUMNS: &str =
    "id, model_id, prompt, negative_prompt, width, height, steps, cfg_scale, seed, sampler,
     runtime_variant, file_name, file_size_bytes, duration_ms, created_at";

impl Storage {
    /// Image metadata newest first. Rows whose file is missing are
    /// reported `Missing`, never dropped.
    pub fn list_images(&self, images_dir: &Path) -> Result<Vec<ImageEntry>, AppError> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {IMAGE_COLUMNS} FROM images ORDER BY created_at DESC, id DESC"
            ))?;
            let rows = stmt.query_map([], |r| image_entry_from_row(r, images_dir))?;
            rows.collect()
        })
    }

    pub fn get_image(&self, id: &str, images_dir: &Path) -> Result<Option<ImageEntry>, AppError> {
        Ok(self
            .list_images(images_dir)?
            .into_iter()
            .find(|i| i.id == id))
    }

    /// Delete one image: row first, then file. A file-delete failure
    /// (locked, replaced by a directory, symlink) leaves the file behind
    /// for startup reconciliation and does not fail the delete. A stored
    /// `file_name` that is not a simple relative name is refused outright
    /// (row kept) so nothing outside `images_dir` can ever be targeted.
    /// Unknown id is a no-op, mirroring chat deletion.
    pub fn delete_image(&self, id: &str, images_dir: &Path) -> Result<(), AppError> {
        let file_name: Option<String> = self.with(|c| {
            c.query_row(
                "SELECT file_name FROM images WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .optional()
        })?;
        let Some(file_name) = file_name else {
            return Ok(());
        };
        if !is_simple_file_name(&file_name) {
            return Err(output_failed("stored image file name is unsafe"));
        }
        self.with(|c| {
            c.execute("DELETE FROM images WHERE id = ?1", rusqlite::params![id])?;
            Ok(())
        })?;
        self.purge_deleted_content();
        let _ = try_remove_image_file(images_dir, &file_name);
        Ok(())
    }

    /// Clear all images: every row (in one transaction), then each file,
    /// then any remaining regular files directly under `images_dir`.
    /// Per-file failures leave files for reconciliation without failing
    /// the clear. The `.staging` subtree is left alone here (startup
    /// reconciliation owns it).
    ///
    /// `image_job_active` is the Step 5 seam: the IPC layer must pass
    /// whether an image job is currently active, and the clear is refused
    /// while one is (`GenerationFailed`), per image-provider.md section 8
    /// ("Blocked while a job is active").
    pub fn clear_images(&self, images_dir: &Path, image_job_active: bool) -> Result<(), AppError> {
        if image_job_active {
            return Err(AppError::new_for_image(
                ErrorCode::GenerationFailed,
                Some("clearing images is blocked while an image job is active".into()),
            ));
        }
        let file_names: Vec<String> = self.with(|c| {
            let mut stmt = c.prepare("SELECT file_name FROM images")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect()
        })?;
        {
            let mut conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM images", [])?;
            tx.commit()?;
        }
        self.purge_deleted_content();
        for name in &file_names {
            let _ = try_remove_image_file(images_dir, name);
        }
        sweep_remaining_image_files(images_dir);
        Ok(())
    }
}

/// Remove regular files (never dirs, never symlinks) directly under
/// `images_dir`, skipping the `.staging` entry. Best effort.
fn sweep_remaining_image_files(images_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(images_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == ".staging" {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_file() && !meta.file_type().is_symlink() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ---------------------------------------------------------------------------
// Staging paths + completion pipeline (contract section 6 write order)
// ---------------------------------------------------------------------------

/// Generation parameters recorded with a finished image. The prompt lives
/// only here (SQLite); it is never written into the PNG.
#[derive(Debug, Clone)]
pub struct NewImageRecord {
    pub model_id: Option<String>,
    pub prompt: String,
    pub negative_prompt: Option<String>,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub cfg_scale: f64,
    pub seed: i64,
    pub sampler: String,
    pub runtime_variant: String,
    pub duration_ms: u64,
}

/// `images\.staging\<job_id>\` for a canonical hyphenated lowercase UUID
/// job id. Anything else (traversal, separators, braced/urn forms) is
/// refused so a job id can never escape the staging root.
pub fn image_job_staging_dir(staging_root: &Path, job_id: &str) -> Result<PathBuf, AppError> {
    let parsed = Uuid::parse_str(job_id).map_err(|_| output_failed("invalid image job id"))?;
    if parsed.to_string() != job_id {
        return Err(output_failed("invalid image job id"));
    }
    Ok(staging_root.join(job_id))
}

/// Create (if needed) and return the per-job staging directory.
pub fn create_image_job_staging_dir(
    staging_root: &Path,
    job_id: &str,
) -> Result<PathBuf, AppError> {
    let dir = image_job_staging_dir(staging_root, job_id)?;
    std::fs::create_dir_all(&dir)
        .map_err(|_| output_failed("staging directory could not be created"))?;
    Ok(dir)
}

fn remove_job_staging_dir(staging_root: &Path, job_id: &str) {
    let Ok(dir) = image_job_staging_dir(staging_root, job_id) else {
        return;
    };
    remove_dir_if_real_dir(&dir);
}

/// Remove a directory tree only when the top entry is a real directory
/// (not a symlink/reparse point). Best effort.
fn remove_dir_if_real_dir(dir: &Path) -> bool {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_dir() && !m.file_type().is_symlink() => {
            std::fs::remove_dir_all(dir).is_ok()
        }
        _ => false,
    }
}

impl Storage {
    /// Completion pipeline for a finished job, in contract order:
    /// (a) the worker has written into `images\.staging\<job_id>\`
    ///     (path validated to really be inside that job directory);
    /// (b) validate + strip the PNG and write `images\<image_id>.png`;
    /// (c) insert the `images` row in a transaction;
    /// (d) remove the staging directory.
    /// Any failure cleans up artifacts created by this call (final file
    /// and the job staging directory) and returns `OutputWriteFailed`;
    /// no partial file is ever left in `images_dir`. A staging-removal
    /// failure after the row commits does not fail the completion
    /// (startup reconciliation removes leftovers).
    pub fn finalize_staged_image(
        &self,
        images_dir: &Path,
        staging_root: &Path,
        job_id: &str,
        staged_file: &Path,
        record: &NewImageRecord,
    ) -> Result<ImageEntry, AppError> {
        match self.finalize_staged_image_inner(
            images_dir,
            staging_root,
            job_id,
            staged_file,
            record,
        ) {
            Ok(entry) => Ok(entry),
            Err(e) => {
                remove_job_staging_dir(staging_root, job_id);
                Err(e)
            }
        }
    }

    fn finalize_staged_image_inner(
        &self,
        images_dir: &Path,
        staging_root: &Path,
        job_id: &str,
        staged_file: &Path,
        record: &NewImageRecord,
    ) -> Result<ImageEntry, AppError> {
        let job_dir = image_job_staging_dir(staging_root, job_id)?;
        let canon_job_dir = std::fs::canonicalize(&job_dir)
            .map_err(|_| output_failed("staging directory not found"))?;
        // The job directory itself must be a real child of the staging
        // root: a junction planted at `staging_root\<job_id>` would
        // otherwise canonicalize outside it and smuggle the starts_with
        // check below past the staging root entirely.
        let canon_staging_root = std::fs::canonicalize(staging_root)
            .map_err(|_| output_failed("staging directory not found"))?;
        if canon_job_dir.parent() != Some(canon_staging_root.as_path()) {
            return Err(output_failed(
                "staged output is outside the job staging directory",
            ));
        }
        let canon_staged = std::fs::canonicalize(staged_file)
            .map_err(|_| output_failed("staged output not found"))?;
        if !canon_staged.starts_with(&canon_job_dir) || !canon_staged.is_file() {
            return Err(output_failed(
                "staged output is outside the job staging directory",
            ));
        }
        // Bound the read by the declared size before allocating for it
        // (the post-read check below remains as the backstop).
        if std::fs::metadata(staged_file)
            .map(|m| m.len())
            .unwrap_or(u64::MAX)
            > MAX_PNG_BYTES as u64
        {
            return Err(output_failed("staged output is too large"));
        }
        let bytes = std::fs::read(staged_file)
            .map_err(|_| output_failed("staged output could not be read"))?;
        if bytes.len() > MAX_PNG_BYTES {
            return Err(output_failed("staged output is too large"));
        }
        let stripped = strip_png_metadata(&bytes)?;
        if stripped.width != record.width || stripped.height != record.height {
            return Err(output_failed(
                "staged PNG dimensions do not match the request",
            ));
        }

        std::fs::create_dir_all(images_dir)
            .map_err(|_| output_failed("images directory could not be created"))?;

        // (b) Write the final file first (create_new: never overwrite).
        let mut image_id = new_id();
        let mut file_name = format!("{image_id}.png");
        let mut final_path = images_dir.join(&file_name);
        let mut written = false;
        for _ in 0..3 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&final_path)
            {
                Ok(mut f) => {
                    let write_result = f.write_all(&stripped.bytes).and_then(|()| f.flush());
                    match write_result {
                        Ok(()) => {
                            written = true;
                            break;
                        }
                        Err(_) => {
                            let _ = std::fs::remove_file(&final_path);
                            return Err(output_failed("final image could not be written"));
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    image_id = new_id();
                    file_name = format!("{image_id}.png");
                    final_path = images_dir.join(&file_name);
                }
                Err(_) => {
                    return Err(output_failed("final image could not be written"));
                }
            }
        }
        if !written {
            return Err(output_failed("final image could not be written"));
        }

        // (c) Insert the row in a transaction; on failure remove the
        // final file so `images_dir` never holds a row-less partial from
        // this pipeline (reconciliation is the backstop, not the plan).
        let created_at = now();
        let insert_result: Result<(), String> = {
            let mut conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
            let result = match conn.transaction() {
                Ok(tx) => {
                    let r = tx.execute(
                        "INSERT INTO images
                         (id, model_id, prompt, negative_prompt, width, height, steps,
                          cfg_scale, seed, sampler, runtime_variant, file_name,
                          file_size_bytes, duration_ms, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                        rusqlite::params![
                            image_id,
                            record.model_id,
                            record.prompt,
                            record.negative_prompt,
                            record.width as i64,
                            record.height as i64,
                            record.steps as i64,
                            record.cfg_scale,
                            record.seed,
                            record.sampler,
                            record.runtime_variant,
                            file_name,
                            stripped.bytes.len() as i64,
                            record.duration_ms as i64,
                            created_at,
                        ],
                    );
                    match r {
                        Ok(_) => tx.commit().map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            result
        };
        if let Err(_detail) = insert_result {
            let _ = std::fs::remove_file(&final_path);
            return Err(output_failed("image record could not be saved"));
        }

        // (d) Remove staging (best effort post-commit).
        remove_job_staging_dir(staging_root, job_id);

        Ok(ImageEntry {
            id: image_id,
            model_id: record.model_id.clone(),
            prompt: record.prompt.clone(),
            negative_prompt: record.negative_prompt.clone(),
            width: record.width,
            height: record.height,
            steps: record.steps,
            cfg_scale: record.cfg_scale,
            seed: record.seed,
            sampler: record.sampler.clone(),
            runtime_variant: record.runtime_variant.clone(),
            file_name,
            file_size_bytes: stripped.bytes.len() as u64,
            duration_ms: record.duration_ms,
            created_at,
            status: ImageStatus::Ok,
        })
    }
}

// ---------------------------------------------------------------------------
// PNG validation + metadata stripping (manual chunk rewrite, no image dep)
// ---------------------------------------------------------------------------

pub struct StrippedPng {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
/// Render-needed chunks kept verbatim (data preserved, CRC recomputed):
/// IHDR/PLTE/IDAT/IEND plus colour/transparency chunks that affect
/// rendering. Everything else ancillary is stripped, notably the text
/// chunks `tEXt`/`zTXt`/`iTXt` (where sd-cli / other writers embed
/// generation parameters such as the prompt), `tIME`, `eXIf`, `pHYs`,
/// `bKGD`, `hIST`, and `sPLT`.
const PNG_KEEP_CHUNKS: &[&[u8; 4]] = &[
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"tRNS",
];

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = make_crc_table();

fn png_crc(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = CRC_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Validate PNG chunk structure and rewrite it without metadata chunks.
/// Input CRCs are validated (a mismatch is corrupt output ->
/// `OutputWriteFailed`); kept chunks are copied with a freshly computed
/// CRC (identical for valid input). Requires exactly one leading IHDR
/// with non-zero dimensions, at least one IDAT, a terminating IEND, and
/// no trailing bytes. Unknown *critical* chunks are rejected; unknown
/// ancillary chunks are stripped.
pub fn strip_png_metadata(bytes: &[u8]) -> Result<StrippedPng, AppError> {
    let corrupt = |detail: &str| output_failed(detail.to_string());
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err(corrupt("staged output is not a PNG"));
    }
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&PNG_SIGNATURE);
    let mut pos = 8usize;
    let mut seen_ihdr = false;
    let mut seen_idat = false;
    let mut seen_iend = false;
    let (mut width, mut height) = (0u32, 0u32);

    while pos < bytes.len() {
        if seen_iend {
            return Err(corrupt("trailing bytes after PNG IEND"));
        }
        if bytes.len() - pos < 12 {
            return Err(corrupt("truncated PNG chunk"));
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        if len > MAX_PNG_CHUNK_BYTES {
            return Err(corrupt("PNG chunk too large"));
        }
        let type_bytes: [u8; 4] = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        if !type_bytes.iter().all(|b| b.is_ascii_alphabetic()) {
            return Err(corrupt("invalid PNG chunk type"));
        }
        let end = pos + 8 + len;
        if end + 4 > bytes.len() {
            return Err(corrupt("truncated PNG chunk"));
        }
        let data = &bytes[pos + 8..end];
        let crc_stored =
            u32::from_be_bytes([bytes[end], bytes[end + 1], bytes[end + 2], bytes[end + 3]]);
        let mut crc_data = Vec::with_capacity(4 + len);
        crc_data.extend_from_slice(&type_bytes);
        crc_data.extend_from_slice(data);
        if png_crc(&crc_data) != crc_stored {
            return Err(corrupt("PNG chunk CRC mismatch"));
        }

        let is_critical = type_bytes[0].is_ascii_uppercase();
        let keep = PNG_KEEP_CHUNKS.iter().any(|k| *k == &type_bytes);
        match &type_bytes {
            b"IHDR" => {
                if seen_ihdr || pos != 8 || len != 13 {
                    return Err(corrupt("invalid PNG IHDR chunk"));
                }
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                if width == 0 || height == 0 {
                    return Err(corrupt("PNG dimensions are zero"));
                }
                seen_ihdr = true;
            }
            b"IDAT" => {
                seen_idat = true;
            }
            b"IEND" => {
                if len != 0 || !seen_idat {
                    return Err(corrupt("invalid PNG IEND chunk"));
                }
                seen_iend = true;
            }
            _ => {
                if is_critical && !keep {
                    return Err(corrupt("unsupported critical PNG chunk"));
                }
            }
        }
        if keep {
            out.extend_from_slice(&(len as u32).to_be_bytes());
            out.extend_from_slice(&type_bytes);
            out.extend_from_slice(data);
            out.extend_from_slice(&png_crc(&crc_data).to_be_bytes());
        }
        pos = end + 4;
    }
    if !seen_ihdr || !seen_idat || !seen_iend {
        return Err(corrupt("incomplete PNG"));
    }
    Ok(StrippedPng {
        bytes: out,
        width,
        height,
    })
}

// ---------------------------------------------------------------------------
// Startup reconciliation (Step 5 calls this before serving image IPC)
// ---------------------------------------------------------------------------

/// Counts only -- safe to log verbatim.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImageReconciliationReport {
    pub staging_entries_removed: usize,
    pub rowless_files_removed: usize,
    pub missing_image_rows: usize,
    pub prompt_temp_dirs_removed: usize,
}

impl Storage {
    /// Reconcile on-disk image state with the `images` table. Idempotent
    /// and panic-free on locked/missing files (per-item failures are
    /// skipped and simply not counted):
    ///
    /// - delete everything under `images\.staging\` (top-level entries;
    ///   symlink/reparse entries lose only the link itself);
    /// - delete regular files directly in `images\` that have no row
    ///   (directories and the `.staging` subtree are not touched here);
    /// - rows whose file is missing are counted/reported, never dropped;
    /// - sweep stale supervisor prompt temp dirs in `temp_dir`: only
    ///   directories named exactly `omnira-image-prompt-<uuid>` (the name
    ///   `image_runtime.rs` creates) are considered, and only when older
    ///   than `process_started_at`. The repo has no single-instance guard
    ///   (no single-instance plugin or named mutex in the Tauri setup), so
    ///   the age restriction is what protects a concurrent live instance's
    ///   prompt files. Symlinks/reparse points and regular files with a
    ///   matching name are never touched, and nothing outside `temp_dir`
    ///   is entered.
    pub fn reconcile_image_storage(
        &self,
        images_dir: &Path,
        staging_dir: &Path,
        temp_dir: &Path,
        process_started_at: SystemTime,
    ) -> Result<ImageReconciliationReport, AppError> {
        let file_names: Vec<String> = self.with(|c| {
            let mut stmt = c.prepare("SELECT file_name FROM images")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect()
        })?;
        let known: HashSet<&str> = file_names
            .iter()
            .filter(|n| is_simple_file_name(n))
            .map(|s| s.as_str())
            .collect();

        let _ = std::fs::create_dir_all(images_dir);
        let _ = std::fs::create_dir_all(staging_dir);

        let mut report = ImageReconciliationReport::default();

        // 1. Purge staging (top level only, never following links out).
        if let Ok(entries) = std::fs::read_dir(staging_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                let removed = if meta.file_type().is_symlink() {
                    // Remove the link itself, never its target. Junctions
                    // to directories reject remove_file but accept
                    // remove_dir (which removes only the link).
                    std::fs::remove_file(&path).is_ok() || std::fs::remove_dir(&path).is_ok()
                } else if meta.file_type().is_dir() {
                    std::fs::remove_dir_all(&path).is_ok()
                } else {
                    std::fs::remove_file(&path).is_ok()
                };
                if removed {
                    report.staging_entries_removed += 1;
                }
            }
        }

        // 2. Delete row-less regular files in images\ root.
        if let Ok(entries) = std::fs::read_dir(images_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if name == ".staging" || known.contains(name) {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if meta.file_type().is_file()
                    && !meta.file_type().is_symlink()
                    && std::fs::remove_file(entry.path()).is_ok()
                {
                    report.rowless_files_removed += 1;
                }
            }
        }

        // 3. Missing files are reported, rows are kept.
        for name in &file_names {
            if !is_simple_file_name(name) || !image_file_present(images_dir, name) {
                report.missing_image_rows += 1;
            }
        }

        // 4. Stale prompt temp dirs (exact name, real dir, older than us).
        report.prompt_temp_dirs_removed = sweep_stale_prompt_dirs(temp_dir, process_started_at);

        crate::logging::info(
            "image.storage.reconcile",
            &format!(
                "staging_removed={} rowless_removed={} missing_rows={} prompt_dirs_removed={}",
                report.staging_entries_removed,
                report.rowless_files_removed,
                report.missing_image_rows,
                report.prompt_temp_dirs_removed
            ),
        );
        Ok(report)
    }
}

fn sweep_stale_prompt_dirs(temp_dir: &Path, process_started_at: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(temp_dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(stem) = name.strip_prefix("omnira-image-prompt-") else {
            continue;
        };
        // Exact supervisor naming: canonical hyphenated lowercase UUID.
        match Uuid::parse_str(stem) {
            Ok(u) if u.to_string() == stem => {}
            _ => continue,
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        let created = meta.created().or_else(|_| meta.modified());
        let Ok(created) = created else { continue };
        if created < process_started_at && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

// ---------------------------------------------------------------------------
// Tests (synthetic bytes only; no real weights, images, or binaries)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn test_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "omnira-image-storage-test-{label}-{}",
            Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn cleanup(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
    }

    fn open_test_storage(root: &Path) -> Storage {
        let dir = root.join("db");
        std::fs::create_dir_all(&dir).unwrap();
        Storage::open_at(&dir.join("test.db")).unwrap()
    }

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn safetensors_bytes(tensors: &[(&str, Vec<u64>)], metadata_arch: Option<&str>) -> Vec<u8> {
        let mut obj = serde_json::Map::new();
        if let Some(arch) = metadata_arch {
            obj.insert(
                "__metadata__".into(),
                serde_json::json!({ "modelspec.architecture": arch }),
            );
        }
        for (name, shape) in tensors {
            obj.insert(
                name.to_string(),
                serde_json::json!({ "dtype": "F32", "shape": shape, "data_offsets": [0, 0] }),
            );
        }
        let header = serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes
    }

    fn sd1_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            (
                "model.diffusion_model.input_blocks.0.0.weight",
                vec![320, 4, 3, 3],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                vec![320, 768],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_v.weight",
                vec![320, 768],
            ),
            (
                "cond_stage_model.transformer.text_model.embeddings.position_embedding.weight",
                vec![77, 768],
            ),
            (
                "first_stage_model.decoder.conv_out.weight",
                vec![3, 128, 3, 3],
            ),
        ]
    }

    fn sd2_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            (
                "model.diffusion_model.input_blocks.0.0.weight",
                vec![320, 4, 3, 3],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                vec![320, 1024],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_v.weight",
                vec![320, 1024],
            ),
            (
                "cond_stage_model.transformer.text_model.embeddings.position_embedding.weight",
                vec![77, 1024],
            ),
            (
                "first_stage_model.decoder.conv_out.weight",
                vec![3, 128, 3, 3],
            ),
        ]
    }

    fn sdxl_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            ("model.diffusion_model.input_blocks.0.0.weight", vec![320, 4, 3, 3]),
            ("model.diffusion_model.label_emb.0.0.weight", vec![1280, 2816]),
            (
                "model.diffusion_model.input_blocks.4.1.transformer_blocks.0.attn2.to_k.weight",
                vec![640, 2048],
            ),
            (
                "conditioner.embedders.1.model.token_embedding.weight",
                vec![49408, 1280],
            ),
            (
                "conditioner.embedders.0.transformer.text_model.embeddings.position_embedding.weight",
                vec![77, 768],
            ),
            ("first_stage_model.decoder.conv_out.weight", vec![3, 128, 3, 3]),
        ]
    }

    fn flux_tensors() -> Vec<(&'static str, Vec<u64>)> {
        vec![
            (
                "model.diffusion_model.double_blocks.0.img_attn.qkv.weight",
                vec![9216, 3072],
            ),
            ("vae.decoder.conv_out.weight", vec![3, 128, 3, 3]),
        ]
    }

    fn gguf_string(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u64).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    fn gguf_bytes(kv: &[(&str, &str)], tensors: &[(&str, Vec<u64>)]) -> Vec<u8> {
        // GGUF v3: magic, version, tensor_count (u64), kv_count (u64),
        // string KVs (type 8), then tensor infos (name, n_dims, dims, type, offset).
        let mut b = Vec::new();
        b.extend_from_slice(b"GGUF");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&(tensors.len() as u64).to_le_bytes());
        b.extend_from_slice(&(kv.len() as u64).to_le_bytes());
        for (k, v) in kv {
            gguf_string(&mut b, k);
            b.extend_from_slice(&8u32.to_le_bytes());
            gguf_string(&mut b, v);
        }
        for (name, dims) in tensors {
            gguf_string(&mut b, name);
            b.extend_from_slice(&(dims.len() as u32).to_le_bytes());
            for d in dims {
                b.extend_from_slice(&d.to_le_bytes());
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&0u64.to_le_bytes());
        }
        b
    }

    fn png_chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&(data.len() as u32).to_be_bytes());
        b.extend_from_slice(typ);
        b.extend_from_slice(data);
        let mut crc_data = typ.to_vec();
        crc_data.extend_from_slice(data);
        b.extend_from_slice(&png_crc(&crc_data).to_be_bytes());
        b
    }

    fn synthetic_png(width: u32, height: u32, with_text: bool) -> Vec<u8> {
        let mut b = PNG_SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        b.extend(png_chunk(b"IHDR", &ihdr));
        if with_text {
            b.extend(png_chunk(b"tEXt", b"parameters\x00ZXQ-SENTINEL-PROMPT"));
            b.extend(png_chunk(
                b"iTXt",
                b"Comment\x00\x00\x00\x00\x00ZXQ-SENTINEL-PROMPT",
            ));
            b.extend(png_chunk(
                b"zTXt",
                b"Description\x00\x00ZXQ-SENTINEL-PROMPT",
            ));
            b.extend(png_chunk(b"tIME", &[0x07, 0xEA, 1, 1, 0, 0, 0]));
        }
        b.extend(png_chunk(
            b"IDAT",
            &[0x78, 0x9C, 0x63, 0x00, 0x00, 0x00, 0x02],
        ));
        b.extend(png_chunk(b"IEND", &[]));
        b
    }

    fn png_chunk_types(bytes: &[u8]) -> Vec<[u8; 4]> {
        let mut types = Vec::new();
        let mut pos = 8usize;
        while pos + 8 <= bytes.len() {
            let len =
                u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                    as usize;
            types.push([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            pos += 12 + len;
        }
        types
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    fn test_record(width: u32, height: u32) -> NewImageRecord {
        NewImageRecord {
            model_id: None,
            prompt: "ZXQ-SENTINEL-PROMPT recorded in db only".into(),
            negative_prompt: Some("blurry".into()),
            width,
            height,
            steps: 20,
            cfg_scale: 7.0,
            seed: 42,
            sampler: "euler".into(),
            runtime_variant: "vulkan".into(),
            duration_ms: 1234,
        }
    }

    fn finalize_one(
        storage: &Storage,
        root: &Path,
        width: u32,
        height: u32,
        text: bool,
    ) -> ImageEntry {
        let images_dir = root.join("images");
        let staging_root = images_dir.join(".staging");
        let job_id = Uuid::new_v4().to_string();
        let job_dir = create_image_job_staging_dir(&staging_root, &job_id).unwrap();
        let staged = job_dir.join("output.png");
        write(&staged, &synthetic_png(width, height, text));
        storage
            .finalize_staged_image(
                &images_dir,
                &staging_root,
                &job_id,
                &staged,
                &test_record(width, height),
            )
            .unwrap()
    }

    #[test]
    fn sniff_safetensors_architectures() {
        let root = test_root("sniff-arch");
        let cases: Vec<(&str, Vec<(&str, Vec<u64>)>, Option<&str>, ImageArchitecture)> = vec![
            (
                "sd1.safetensors",
                sd1_tensors(),
                None,
                ImageArchitecture::Sd1,
            ),
            (
                "sd2.safetensors",
                sd2_tensors(),
                None,
                ImageArchitecture::Sd2,
            ),
            (
                "sdxl.safetensors",
                sdxl_tensors(),
                Some("stable-diffusion-xl-v1-base"),
                ImageArchitecture::Sdxl,
            ),
            // Turbo SD2 (context 1024) maps to its base arch.
            (
                "sd2-turbo.safetensors",
                sd2_tensors(),
                Some("stable-diffusion-v2"),
                ImageArchitecture::Sd2,
            ),
        ];
        for (name, tensors, meta, expected) in cases {
            let path = root.join(name);
            write(&path, &safetensors_bytes(&tensors, meta));
            let sniffed = sniff_image_model(&path).unwrap();
            assert_eq!(sniffed.format, ImageModelFormat::Safetensors, "{name}");
            assert_eq!(sniffed.architecture, expected, "{name}");
            assert!(sniffed.file_size_bytes > 0);
        }
        cleanup(&root);
    }

    #[test]
    fn sniff_safetensors_rejections() {
        let root = test_root("sniff-reject");
        let code_of = |name: &str, bytes: &[u8]| -> ErrorCode {
            let path = root.join(name);
            write(&path, bytes);
            sniff_image_model(&path).unwrap_err().code
        };

        // Unsupported architectures: valid safetensors, outside v1.
        assert_eq!(
            code_of(
                "flux.safetensors",
                &safetensors_bytes(&flux_tensors(), None)
            ),
            ErrorCode::ImageModelUnsupported
        );
        let sd3 = vec![(
            "model.diffusion_model.joint_blocks.0.context_block.weight",
            vec![1024, 1024],
        )];
        assert_eq!(
            code_of("sd3.safetensors", &safetensors_bytes(&sd3, None)),
            ErrorCode::ImageModelUnsupported
        );
        // Diffusers-style layout with no LDM input_blocks: not a v1
        // single-file checkpoint.
        let diffusers = vec![("transformer_blocks.0.attn1.to_q.weight", vec![320, 320])];
        assert_eq!(
            code_of("qwenish.safetensors", &safetensors_bytes(&diffusers, None)),
            ErrorCode::ImageModelUnsupported
        );

        // Corrupt JSON header (length plausible, body is not JSON).
        let mut bad_json = Vec::new();
        bad_json.extend_from_slice(&11u64.to_le_bytes());
        bad_json.extend_from_slice(b"not json!!!");
        assert_eq!(
            code_of("bad.safetensors", &bad_json),
            ErrorCode::ModelFormatInvalid
        );
        // Header length past EOF.
        let mut past_eof = Vec::new();
        past_eof.extend_from_slice(&1_000_000u64.to_le_bytes());
        past_eof.extend_from_slice(b"{}");
        assert_eq!(
            code_of("eof.safetensors", &past_eof),
            ErrorCode::ModelFormatInvalid
        );
        // Absurd header length.
        let mut absurd = Vec::new();
        absurd.extend_from_slice(&u64::MAX.to_le_bytes());
        absurd.extend_from_slice(b"{}");
        assert_eq!(
            code_of("absurd.safetensors", &absurd),
            ErrorCode::ModelFormatInvalid
        );
        // Truncated: fewer than 8 bytes.
        assert_eq!(
            code_of("tiny.safetensors", &[1, 2, 3]),
            ErrorCode::ModelFormatInvalid
        );
        // Valid length + JSON object but no tensors.
        assert_eq!(
            code_of("empty.safetensors", &safetensors_bytes(&[], None)),
            ErrorCode::ModelFormatInvalid
        );

        // Excluded formats by extension (valid safetensors content,
        // rejected outright) and by magic (pickle / zip), never loaded.
        assert_eq!(
            code_of("model.ckpt", &safetensors_bytes(&sd1_tensors(), None)),
            ErrorCode::ModelFormatInvalid
        );
        assert_eq!(
            code_of("model.pt", &[0x80, 0x04, 0x95, 0x0E, 0x00, 0x00]),
            ErrorCode::ModelFormatInvalid
        );
        assert_eq!(
            code_of("model.pth", b"PK\x03\x04zip-bytes-here"),
            ErrorCode::ModelFormatInvalid
        );
        // Pickle magic hiding behind a .safetensors name.
        assert_eq!(
            code_of("model.safetensors", &[0x80, 0x02, 0x63, 0x00]),
            ErrorCode::ModelFormatInvalid
        );

        // Missing file.
        let missing = root.join("nope.safetensors");
        assert_eq!(
            sniff_image_model(&missing).unwrap_err().code,
            ErrorCode::ModelFileMissing
        );
        cleanup(&root);
    }

    #[test]
    fn sniff_gguf_architectures_and_rejections() {
        let root = test_root("sniff-gguf");
        // GGUF dims are innermost-first; the sniff is order-insensitive.
        let sd1 = gguf_bytes(
            &[("general.architecture", "stable-diffusion")],
            &[
                (
                    "model.diffusion_model.input_blocks.0.0.weight",
                    vec![3, 3, 4, 320],
                ),
                (
                    "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                    vec![768, 320],
                ),
            ],
        );
        let sd2 = gguf_bytes(
            &[("general.architecture", "stable-diffusion")],
            &[
                (
                    "model.diffusion_model.input_blocks.0.0.weight",
                    vec![3, 3, 4, 320],
                ),
                (
                    "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                    vec![1024, 320],
                ),
            ],
        );
        let sdxl = gguf_bytes(
            &[("general.architecture", "stable-diffusion-xl")],
            &[
                (
                    "model.diffusion_model.input_blocks.0.0.weight",
                    vec![3, 3, 4, 320],
                ),
                (
                    "model.diffusion_model.label_emb.0.0.weight",
                    vec![2816, 1280],
                ),
                (
                    "model.diffusion_model.input_blocks.4.1.transformer_blocks.0.attn2.to_k.weight",
                    vec![2048, 640],
                ),
            ],
        );
        for (name, bytes, expected) in [
            ("sd1.gguf", sd1, ImageArchitecture::Sd1),
            ("sd2.gguf", sd2, ImageArchitecture::Sd2),
            ("sdxl.gguf", sdxl, ImageArchitecture::Sdxl),
        ] {
            let path = root.join(name);
            write(&path, &bytes);
            let sniffed = sniff_image_model(&path).unwrap();
            assert_eq!(sniffed.format, ImageModelFormat::Gguf, "{name}");
            assert_eq!(sniffed.architecture, expected, "{name}");
        }

        // A valid LLM GGUF is not an image model: chosen code is
        // ImageModelUnsupported (valid GGUF, architecture outside scope).
        let llm = gguf_bytes(
            &[
                ("general.architecture", "llama"),
                ("general.name", "some llm"),
            ],
            &[
                ("token_embd.weight", vec![768, 32000]),
                ("blk.0.attn_q.weight", vec![768, 768]),
                ("blk.0.ffn_gate.weight", vec![768, 2816]),
            ],
        );
        let llm_path = root.join("llm.gguf");
        write(&llm_path, &llm);
        assert_eq!(
            sniff_image_model(&llm_path).unwrap_err().code,
            ErrorCode::ImageModelUnsupported
        );

        // FLUX GGUF -> unsupported.
        let flux = gguf_bytes(
            &[("general.architecture", "flux")],
            &[(
                "model.diffusion_model.double_blocks.0.weight",
                vec![3072, 3072],
            )],
        );
        let flux_path = root.join("flux.gguf");
        write(&flux_path, &flux);
        assert_eq!(
            sniff_image_model(&flux_path).unwrap_err().code,
            ErrorCode::ImageModelUnsupported
        );

        // Corrupt GGUF: bad version, and truncated after the magic.
        let mut bad_version = Vec::new();
        bad_version.extend_from_slice(b"GGUF");
        bad_version.extend_from_slice(&99u32.to_le_bytes());
        bad_version.extend_from_slice(&0u64.to_le_bytes());
        bad_version.extend_from_slice(&0u64.to_le_bytes());
        let bad_path = root.join("bad.gguf");
        write(&bad_path, &bad_version);
        assert_eq!(
            sniff_image_model(&bad_path).unwrap_err().code,
            ErrorCode::ModelFormatInvalid
        );
        let trunc_path = root.join("trunc.gguf");
        write(&trunc_path, b"GGUF\x03\x00\x00\x00\x01");
        assert_eq!(
            sniff_image_model(&trunc_path).unwrap_err().code,
            ErrorCode::ModelFormatInvalid
        );
        cleanup(&root);
    }

    const OLD_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS models (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    file_size_bytes INTEGER NOT NULL,
    trained_context_length INTEGER,
    last_used_at TEXT,
    added_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS conversations (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    model_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant')),
    content TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'complete' CHECK (status IN ('complete', 'interrupted')),
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_conversation
    ON messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS model_path_ids (
    normalized_path TEXT PRIMARY KEY,
    id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS model_id_history (
    id TEXT PRIMARY KEY,
    normalized_path TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_model_id_history_path
    ON model_id_history(normalized_path);
";

    #[test]
    fn old_database_migration_preserves_chat_rows() {
        let root = test_root("migration");
        let db_path = root.join("old.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(OLD_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO models (id, name, path, file_size_bytes, trained_context_length, added_at)
                 VALUES ('m1', 'Chat Model', 'C:\\models\\chat.gguf', 123, 4096, '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversations (id, title, model_id, created_at, updated_at)
                 VALUES ('c1', 'Hello', 'm1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (id, conversation_id, role, content, status, created_at)
                 VALUES ('msg1', 'c1', 'user', 'hi there', 'complete', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }

        // Opening with the Step 4 schema adds the image tables without
        // touching existing rows.
        let storage = Storage::open_at(&db_path).unwrap();
        let convos = storage.list_conversations().unwrap();
        assert_eq!(convos.len(), 1);
        assert_eq!(convos[0].title, "Hello");
        assert_eq!(convos[0].model_id.as_deref(), Some("m1"));
        let messages = storage.list_messages("c1").unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "hi there");
        let models = storage.list_models().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "m1");
        assert!(storage.list_image_models().unwrap().is_empty());
        assert!(storage
            .list_images(&root.join("images"))
            .unwrap()
            .is_empty());
        let tables: Vec<String> = storage
            .with(|c| {
                let mut stmt = c.prepare(
                    "SELECT name FROM sqlite_master WHERE type IN ('table', 'index')
                     AND name IN ('image_models', 'images', 'idx_images_created') ORDER BY name",
                )?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                rows.collect()
            })
            .unwrap();
        assert_eq!(
            tables,
            vec![
                "idx_images_created".to_string(),
                "image_models".to_string(),
                "images".to_string()
            ]
        );

        // Reopening is a no-op.
        let storage2 = Storage::open_at(&db_path).unwrap();
        assert_eq!(storage2.list_conversations().unwrap().len(), 1);
        assert_eq!(storage2.list_messages("c1").unwrap().len(), 1);
        assert_eq!(storage2.list_models().unwrap().len(), 1);
        cleanup(&root);
    }

    #[test]
    fn registry_add_duplicate_statuses_rename_touch_remove() {
        let root = test_root("registry");
        let storage = open_test_storage(&root);
        let model_path = root.join("model.safetensors");
        write(&model_path, &safetensors_bytes(&sd1_tensors(), None));
        let path_str = model_path.to_str().unwrap().to_string();

        let entry = storage.add_image_model(&path_str).unwrap();
        assert_eq!(entry.status, ImageModelStatus::Ok);
        assert_eq!(entry.format, ImageModelFormat::Safetensors);
        assert_eq!(entry.architecture, ImageArchitecture::Sd1);
        assert_eq!(entry.name, "model");

        // Duplicate add returns the existing row (same id, still one row).
        let again = storage.add_image_model(&path_str).unwrap();
        assert_eq!(again.id, entry.id);
        assert_eq!(storage.list_image_models().unwrap().len(), 1);

        storage.rename_image_model(&entry.id, "My SD1").unwrap();
        assert_eq!(
            storage.get_image_model(&entry.id).unwrap().unwrap().name,
            "My SD1"
        );
        assert!(storage.rename_image_model(&entry.id, "  ").is_err());

        storage.touch_image_model(&entry.id).unwrap();
        assert!(storage
            .get_image_model(&entry.id)
            .unwrap()
            .unwrap()
            .last_used_at
            .is_some());

        // File replaced with garbage -> Invalid at read.
        write(&model_path, &[0xFF; 32]);
        assert_eq!(
            storage.list_image_models().unwrap()[0].status,
            ImageModelStatus::Invalid
        );
        // File replaced with an unsupported architecture -> Unsupported.
        write(&model_path, &safetensors_bytes(&flux_tensors(), None));
        assert_eq!(
            storage.list_image_models().unwrap()[0].status,
            ImageModelStatus::Unsupported
        );
        // File gone -> Missing.
        std::fs::remove_file(&model_path).unwrap();
        assert_eq!(
            storage.list_image_models().unwrap()[0].status,
            ImageModelStatus::Missing
        );

        storage.remove_image_model(&entry.id).unwrap();
        assert!(storage.list_image_models().unwrap().is_empty());
        cleanup(&root);
    }

    #[test]
    fn remove_image_model_keeps_file_and_images() {
        let root = test_root("remove-model");
        let storage = open_test_storage(&root);
        let model_path = root.join("sd.safetensors");
        write(&model_path, &safetensors_bytes(&sd2_tensors(), None));
        let entry = storage
            .add_image_model(model_path.to_str().unwrap())
            .unwrap();

        let images_dir = root.join("images");
        let staging_root = images_dir.join(".staging");
        let job_id = Uuid::new_v4().to_string();
        let job_dir = create_image_job_staging_dir(&staging_root, &job_id).unwrap();
        let staged = job_dir.join("output.png");
        write(&staged, &synthetic_png(8, 6, false));
        let mut record = test_record(8, 6);
        record.model_id = Some(entry.id.clone());
        let image = storage
            .finalize_staged_image(&images_dir, &staging_root, &job_id, &staged, &record)
            .unwrap();

        storage.remove_image_model(&entry.id).unwrap();
        assert!(model_path.is_file(), "model file must never be touched");
        assert!(storage.list_image_models().unwrap().is_empty());
        let images = storage.list_images(&images_dir).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].id, image.id);
        assert_eq!(images[0].model_id.as_deref(), Some(entry.id.as_str()));
        assert!(images_dir.join(&image.file_name).is_file());
        cleanup(&root);
    }

    #[test]
    fn completion_pipeline_strips_metadata_and_records_row() {
        let root = test_root("pipeline");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let staging_root = images_dir.join(".staging");

        let job_id = Uuid::new_v4().to_string();
        let job_dir = create_image_job_staging_dir(&staging_root, &job_id).unwrap();
        let staged = job_dir.join("output.png");
        write(&staged, &synthetic_png(8, 6, true));

        let entry = storage
            .finalize_staged_image(
                &images_dir,
                &staging_root,
                &job_id,
                &staged,
                &test_record(8, 6),
            )
            .unwrap();
        assert_eq!(entry.status, ImageStatus::Ok);
        assert_eq!((entry.width, entry.height), (8, 6));
        assert!(!entry.file_name.contains('/'));
        assert!(!entry.file_name.contains('\\'));
        assert!(entry.file_name.ends_with(".png"));

        let saved = std::fs::read(images_dir.join(&entry.file_name)).unwrap();
        assert!(!contains_bytes(&saved, b"ZXQ-SENTINEL-PROMPT"));
        assert_eq!(
            png_chunk_types(&saved),
            vec![*b"IHDR", *b"IDAT", *b"IEND"],
            "saved PNG must carry no text/metadata chunks (tEXt/iTXt/zTXt/tIME stripped)"
        );
        assert!(
            !job_dir.exists(),
            "staging job dir removed after completion"
        );

        let listed = storage.list_images(&images_dir).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].prompt, "ZXQ-SENTINEL-PROMPT recorded in db only");
        cleanup(&root);
    }

    fn png_file_count(images_dir: &Path) -> usize {
        match std::fs::read_dir(images_dir) {
            Ok(entries) => entries
                .flatten()
                .filter(|e| {
                    e.path()
                        .extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|x| x.eq_ignore_ascii_case("png"))
                })
                .count(),
            Err(_) => 0,
        }
    }

    #[test]
    fn completion_pipeline_failures_leave_no_final_file() {
        let root = test_root("pipeline-fail");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let staging_root = images_dir.join(".staging");

        let try_finalize = |storage: &Storage,
                            staged_bytes: &[u8],
                            job_id: &str,
                            record: &NewImageRecord|
         -> Result<ImageEntry, AppError> {
            let job_dir = create_image_job_staging_dir(&staging_root, job_id).unwrap();
            let staged = job_dir.join("output.png");
            write(&staged, staged_bytes);
            storage.finalize_staged_image(&images_dir, &staging_root, job_id, &staged, record)
        };

        // Not a PNG.
        let job1 = Uuid::new_v4().to_string();
        let err = try_finalize(
            &storage,
            b"this is not a png.......",
            &job1,
            &test_record(8, 6),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert_eq!(png_file_count(&images_dir), 0);
        assert!(!staging_root.join(&job1).exists());

        // Dimension mismatch: PNG says 8x6, record says 16x16.
        let job2 = Uuid::new_v4().to_string();
        let err = try_finalize(
            &storage,
            &synthetic_png(8, 6, false),
            &job2,
            &test_record(16, 16),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert_eq!(png_file_count(&images_dir), 0);

        // Corrupt CRC in IHDR (first chunk CRC starts at byte 29).
        let mut corrupt = synthetic_png(8, 6, false);
        corrupt[29] ^= 0xFF;
        let job3 = Uuid::new_v4().to_string();
        let err = try_finalize(&storage, &corrupt, &job3, &test_record(8, 6)).unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert_eq!(png_file_count(&images_dir), 0);

        // Staged file outside the job staging directory is refused.
        let job4 = Uuid::new_v4().to_string();
        create_image_job_staging_dir(&staging_root, &job4).unwrap();
        let outside = root.join("elsewhere.png");
        write(&outside, &synthetic_png(8, 6, false));
        let err = storage
            .finalize_staged_image(
                &images_dir,
                &staging_root,
                &job4,
                &outside,
                &test_record(8, 6),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert_eq!(png_file_count(&images_dir), 0);

        // Bogus job id shapes cannot traverse out of staging.
        assert!(image_job_staging_dir(&staging_root, "../escape").is_err());
        assert!(image_job_staging_dir(&staging_root, "not-a-uuid").is_err());

        assert!(storage.list_images(&images_dir).unwrap().is_empty());
        cleanup(&root);
    }

    #[test]
    fn reconciliation_purges_flags_missing_and_is_idempotent() {
        let root = test_root("reconcile");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let staging_dir = images_dir.join(".staging");
        let temp_sim = root.join("temp-sim");
        std::fs::create_dir_all(&temp_sim).unwrap();

        // One real image, one whose file we then delete (missing row).
        let kept = finalize_one(&storage, &root, 8, 6, false);
        let missing = finalize_one(&storage, &root, 8, 6, false);
        std::fs::remove_file(images_dir.join(&missing.file_name)).unwrap();

        write(&images_dir.join("orphan.png"), b"row-less");
        write(&staging_dir.join("stray.txt"), b"stale");
        write(&staging_dir.join("old-job").join("output.png"), b"stale");

        // Prompt temp decoys + one exact-name dir.
        let prompt_uuid = Uuid::new_v4();
        let prompt_dir = temp_sim.join(format!("omnira-image-prompt-{prompt_uuid}"));
        write(&prompt_dir.join("prompt.txt"), b"secret-prompt");
        let decoy_nonuuid = temp_sim.join("omnira-image-prompt-not-a-uuid");
        write(&decoy_nonuuid.join("prompt.txt"), b"keep");
        let decoy_prefix = temp_sim.join(format!("other-image-prompt-{prompt_uuid}"));
        write(&decoy_prefix.join("prompt.txt"), b"keep");
        let decoy_file = temp_sim.join(format!("omnira-image-prompt-{}", Uuid::new_v4()));
        write(&decoy_file, b"regular file, not a dir");

        // Cutoff at the epoch: nothing is older than the process start,
        // so the prompt sweep must not touch the exact-name dir yet.
        let report = storage
            .reconcile_image_storage(&images_dir, &staging_dir, &temp_sim, UNIX_EPOCH)
            .unwrap();
        assert_eq!(report.staging_entries_removed, 2);
        assert_eq!(report.rowless_files_removed, 1);
        assert_eq!(report.missing_image_rows, 1);
        assert_eq!(report.prompt_temp_dirs_removed, 0);
        assert!(prompt_dir.exists());
        assert!(images_dir.join(&kept.file_name).is_file());

        // Cutoff in the future: the exact-name dir is now stale and goes;
        // decoys (wrong suffix shape, wrong prefix, regular file) stay.
        let future = SystemTime::now() + Duration::from_secs(3600);
        let report = storage
            .reconcile_image_storage(&images_dir, &staging_dir, &temp_sim, future)
            .unwrap();
        assert_eq!(report.prompt_temp_dirs_removed, 1);
        assert!(!prompt_dir.exists());
        assert!(decoy_nonuuid.exists());
        assert!(decoy_prefix.exists());
        assert!(decoy_file.is_file());

        // Idempotent: second run removes nothing new; missing row kept.
        let report = storage
            .reconcile_image_storage(&images_dir, &staging_dir, &temp_sim, future)
            .unwrap();
        assert_eq!(report.staging_entries_removed, 0);
        assert_eq!(report.rowless_files_removed, 0);
        assert_eq!(report.prompt_temp_dirs_removed, 0);
        assert_eq!(report.missing_image_rows, 1);
        assert_eq!(storage.list_images(&images_dir).unwrap().len(), 2);
        cleanup(&root);
    }

    #[test]
    fn reconcile_partial_fs_failures_do_not_fail_whole_reconcile() {
        // "Ran with skips" must not become a whole-session failure: only
        // the initial DB read can fail the whole reconcile. A staging
        // path that is a regular file (not a directory) makes the staging
        // sweep unreadable; the row-less sweep still runs and Ok returns.
        let root = test_root("reconcile-partial");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let temp_sim = root.join("temp-sim");
        std::fs::create_dir_all(&temp_sim).unwrap();
        write(&images_dir.join("orphan.png"), b"row-less");
        let staging_file = root.join("staging-is-a-file");
        write(&staging_file, b"not a directory");

        let report = storage
            .reconcile_image_storage(&images_dir, &staging_file, &temp_sim, UNIX_EPOCH)
            .unwrap();
        assert_eq!(report.staging_entries_removed, 0, "unreadable sweep skipped");
        assert_eq!(report.rowless_files_removed, 1, "other sweeps still ran");
        assert!(!images_dir.join("orphan.png").exists());
        cleanup(&root);
    }

    #[test]
    fn reconcile_db_failure_is_whole_reconcile_failure() {
        // The one "could not run at all" path: the initial file-name read
        // fails, so no sweep runs and the caller must disable image
        // commands for the session (lib.rs keeps the manager
        // unreconciled, commands reject BackendUnavailable).
        let root = test_root("reconcile-db-failure");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let staging_dir = images_dir.join(".staging");
        let temp_sim = root.join("temp-sim");
        std::fs::create_dir_all(&temp_sim).unwrap();
        storage
            .with(|c| {
                c.execute_batch("DROP TABLE images")?;
                Ok(())
            })
            .unwrap();

        let err = storage
            .reconcile_image_storage(&images_dir, &staging_dir, &temp_sim, UNIX_EPOCH)
            .unwrap_err();
        assert_eq!(err.code, crate::errors::ErrorCode::BackendUnavailable);
        cleanup(&root);
    }

    #[test]
    fn delete_and_clear_images() {
        let root = test_root("delete-clear");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");

        let first = finalize_one(&storage, &root, 8, 6, false);
        let second = finalize_one(&storage, &root, 8, 6, false);

        // Normal delete: row and file both go.
        storage.delete_image(&first.id, &images_dir).unwrap();
        assert!(storage.get_image(&first.id, &images_dir).unwrap().is_none());
        assert!(!images_dir.join(&first.file_name).exists());

        // Outside-path row: refused, victim intact, row kept.
        let victim = root.join("victim.png");
        write(&victim, b"do not delete");
        storage
            .with(|c| {
                c.execute(
                    "INSERT INTO images
                     (id, model_id, prompt, negative_prompt, width, height, steps, cfg_scale,
                      seed, sampler, runtime_variant, file_name, file_size_bytes, duration_ms, created_at)
                     VALUES ('outside-row', NULL, 'p', NULL, 8, 6, 1, 1.0, 0, 'euler', 'vulkan',
                             '../victim.png', 3, 1, '2026-01-01T00:00:00Z')",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let err = storage
            .delete_image("outside-row", &images_dir)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert!(victim.is_file());
        assert!(storage
            .get_image("outside-row", &images_dir)
            .unwrap()
            .is_some());

        // File-delete failure (PNG path replaced by a directory): row is
        // gone, the leftover is left for reconciliation, delete succeeds.
        let third = finalize_one(&storage, &root, 8, 6, false);
        let third_path = images_dir.join(&third.file_name);
        std::fs::remove_file(&third_path).unwrap();
        std::fs::create_dir(&third_path).unwrap();
        storage.delete_image(&third.id, &images_dir).unwrap();
        assert!(storage.get_image(&third.id, &images_dir).unwrap().is_none());
        assert!(
            third_path.is_dir(),
            "undeletable leftover remains for reconciliation"
        );

        // Clear is blocked while a job is active (Step 5 seam).
        let err = storage.clear_images(&images_dir, true).unwrap_err();
        assert_eq!(err.code, ErrorCode::GenerationFailed);
        assert!(storage
            .get_image(&second.id, &images_dir)
            .unwrap()
            .is_some());

        // Clear removes rows + files + stray regular files, but leaves
        // the staging subtree alone.
        write(&images_dir.join("stray.png"), b"stray");
        write(&images_dir.join(".staging").join("keep.txt"), b"staging");
        storage.clear_images(&images_dir, false).unwrap();
        assert!(storage.list_images(&images_dir).unwrap().is_empty());
        assert!(!images_dir.join(&second.file_name).exists());
        assert!(!images_dir.join("stray.png").exists());
        assert!(images_dir.join(".staging").join("keep.txt").is_file());
        cleanup(&root);
    }

    fn insert_image_row_direct(storage: &Storage, id: &str, file_name: &str) {
        storage
            .with(|c| {
                c.execute(
                    "INSERT INTO images
                     (id, model_id, prompt, negative_prompt, width, height, steps, cfg_scale,
                      seed, sampler, runtime_variant, file_name, file_size_bytes, duration_ms, created_at)
                     VALUES (?1, NULL, 'p', NULL, 8, 6, 1, 1.0, 0, 'euler', 'vulkan',
                             ?2, 3, 1, '2026-01-01T00:00:00Z')",
                    rusqlite::params![id, file_name],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn stored_file_name_validation() {
        for ok in ["abc-123.png", "normal.png", "x..png", "clock$.png"] {
            assert!(is_simple_file_name(ok), "{ok:?} must be accepted");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x.png",
            "..\\x.png",
            "C:\\x.png",
            "C:/x.png",
            "C:x.png",
            "\\\\server\\share\\x.png",
            "//server/share/x.png",
            // ADS / stream suffixes and drive spellings (colon).
            "x.png:stream",
            "x.png:$DATA",
            "x.png::$DATA",
            // Win32 strips trailing dots/spaces when resolving the path:
            // these would denote a *different* entry than the literal name.
            "x.png.",
            "x.png ",
            " x.png",
            // Reserved device names, with/without extension or case games.
            "CON",
            "CON.png",
            "aux.txt",
            "NUL",
            "PRN",
            "com1.png",
            "COM9.txt",
            "lpt9",
            "lpt1.png",
        ] {
            assert!(!is_simple_file_name(bad), "{bad:?} must be refused");
        }
    }

    #[test]
    fn delete_image_mangled_file_names_refused() {
        let root = test_root("mangled-names");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        std::fs::create_dir_all(&images_dir).unwrap();

        // Each mangled name below would, under Win32 resolution, target the
        // victim file (or an ADS of it) instead of the literal stored name.
        let cases: Vec<(&str, &str, &str)> = vec![
            ("trailing-dot", "victim-dot.png.", "victim-dot.png"),
            ("trailing-space", "victim-space.png ", "victim-space.png"),
            ("ads-stream", "victim-ads.png:stream", "victim-ads.png"),
            ("ads-data", "victim-ads2.png:$DATA", "victim-ads2.png"),
        ];
        for (label, file_name, victim_name) in &cases {
            let victim = images_dir.join(victim_name);
            write(&victim, b"do not delete");
            let id = format!("row-{label}");
            insert_image_row_direct(&storage, &id, file_name);
            let err = storage.delete_image(&id, &images_dir).unwrap_err();
            assert_eq!(err.code, ErrorCode::OutputWriteFailed, "{label}");
            assert!(victim.is_file(), "{label}: victim must survive");
            assert!(
                storage.get_image(&id, &images_dir).unwrap().is_some(),
                "{label}: row must be kept when the name is refused"
            );
        }
        // Reserved device name row: refused outright, row kept.
        insert_image_row_direct(&storage, "row-device", "CON.png");
        let err = storage.delete_image("row-device", &images_dir).unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert!(storage
            .get_image("row-device", &images_dir)
            .unwrap()
            .is_some());
        cleanup(&root);
    }

    #[test]
    fn png_hostile_chunks_rejected_and_text_stripped() {
        let ihdr_data = |w: u32, h: u32| {
            let mut v = Vec::new();
            v.extend_from_slice(&w.to_be_bytes());
            v.extend_from_slice(&h.to_be_bytes());
            v.extend_from_slice(&[8, 2, 0, 0, 0]);
            v
        };
        let assert_bad = |label: &str, bytes: &[u8]| {
            let err = strip_png_metadata(bytes).err().expect("must be rejected");
            assert_eq!(err.code, ErrorCode::OutputWriteFailed, "{label}");
        };

        // Missing IEND.
        let good = synthetic_png(8, 6, false);
        assert_bad("missing-iend", &good[..good.len() - 12]);
        // Trailing bytes after IEND.
        let mut t = good.clone();
        t.push(0);
        assert_bad("trailing-after-iend", &t);
        // Duplicate IHDR.
        let mut d = PNG_SIGNATURE.to_vec();
        d.extend(png_chunk(b"IHDR", &ihdr_data(8, 6)));
        d.extend(png_chunk(b"IHDR", &ihdr_data(8, 6)));
        d.extend(png_chunk(b"IDAT", &[1]));
        d.extend(png_chunk(b"IEND", &[]));
        assert_bad("dup-ihdr", &d);
        // Zero dimensions (valid CRC).
        let mut z = PNG_SIGNATURE.to_vec();
        z.extend(png_chunk(b"IHDR", &ihdr_data(0, 6)));
        z.extend(png_chunk(b"IDAT", &[1]));
        z.extend(png_chunk(b"IEND", &[]));
        assert_bad("zero-width", &z);
        // Wrong CRC.
        let mut w = good.clone();
        w[29] ^= 0xFF;
        assert_bad("wrong-crc", &w);
        // Declared lengths: absurd, over the 64 MiB chunk cap, past EOF.
        for (label, len) in [
            ("huge-declared-len", 0x7FFF_FFFFu32),
            ("over-cap-len", (MAX_PNG_CHUNK_BYTES + 1) as u32),
            ("len-past-end", 1000),
        ] {
            let mut h = PNG_SIGNATURE.to_vec();
            h.extend_from_slice(&len.to_be_bytes());
            h.extend_from_slice(b"IDAT");
            h.extend_from_slice(&[0, 0, 0, 0]);
            assert_bad(label, &h);
        }
        // Short / empty IHDR payloads.
        let mut s = PNG_SIGNATURE.to_vec();
        s.extend(png_chunk(b"IHDR", &[0, 0, 0, 8, 0, 0, 0, 6, 8, 2, 0, 0]));
        s.extend(png_chunk(b"IDAT", &[1]));
        s.extend(png_chunk(b"IEND", &[]));
        assert_bad("ihdr-len-12", &s);
        let mut s0 = PNG_SIGNATURE.to_vec();
        s0.extend(png_chunk(b"IHDR", &[]));
        s0.extend(png_chunk(b"IDAT", &[1]));
        s0.extend(png_chunk(b"IEND", &[]));
        assert_bad("ihdr-len-0", &s0);
        // IDAT before IHDR; no IDAT at all.
        let mut f = PNG_SIGNATURE.to_vec();
        f.extend(png_chunk(b"IDAT", &[1]));
        f.extend(png_chunk(b"IEND", &[]));
        assert_bad("idat-first", &f);
        let mut n = PNG_SIGNATURE.to_vec();
        n.extend(png_chunk(b"IHDR", &ihdr_data(8, 6)));
        n.extend(png_chunk(b"IEND", &[]));
        assert_bad("no-idat", &n);
        // Unknown critical chunk; non-alphabetic chunk type.
        let mut c = PNG_SIGNATURE.to_vec();
        c.extend(png_chunk(b"IHDR", &ihdr_data(8, 6)));
        c.extend(png_chunk(b"ABCD", &[9]));
        c.extend(png_chunk(b"IDAT", &[1]));
        c.extend(png_chunk(b"IEND", &[]));
        assert_bad("unknown-critical", &c);
        let mut na = PNG_SIGNATURE.to_vec();
        na.extend(png_chunk(b"IHDR", &ihdr_data(8, 6)));
        na.extend(png_chunk(b"IHD1", &[1]));
        na.extend(png_chunk(b"IDAT", &[1]));
        na.extend(png_chunk(b"IEND", &[]));
        assert_bad("nonalpha-type", &na);

        // Text chunk after IDAT is stripped from the output.
        let mut a = PNG_SIGNATURE.to_vec();
        a.extend(png_chunk(b"IHDR", &ihdr_data(8, 6)));
        a.extend(png_chunk(b"IDAT", &[1, 2, 3]));
        a.extend(png_chunk(b"tEXt", b"k\x00ZXQ-SENTINEL-PROMPT"));
        a.extend(png_chunk(b"IEND", &[]));
        let stripped = strip_png_metadata(&a).unwrap();
        assert!(!contains_bytes(&stripped.bytes, b"ZXQ-SENTINEL-PROMPT"));
        assert_eq!(
            png_chunk_types(&stripped.bytes),
            vec![*b"IHDR", *b"IDAT", *b"IEND"]
        );
        assert!(
            stripped.bytes.len() <= a.len(),
            "output never exceeds input"
        );
    }

    #[test]
    fn safetensors_hostile_headers_bounded() {
        let root = test_root("st-hostile");
        let code_of = |name: &str, bytes: &[u8]| -> ErrorCode {
            let p = root.join(name);
            write(&p, bytes);
            sniff_image_model(&p).unwrap_err().code
        };
        let invalid = ErrorCode::ModelFormatInvalid;
        let with_shape = |shape_json: &str| -> Vec<u8> {
            let j = format!(
                "{{\"model.diffusion_model.input_blocks.0.0.weight\":{{\"dtype\":\"F32\",\"shape\":{shape_json},\"data_offsets\":[0,0]}},
                  \"model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight\":{{\"dtype\":\"F32\",\"shape\":[320,768],\"data_offsets\":[0,0]}}}}"
            );
            let mut b = Vec::new();
            b.extend_from_slice(&(j.len() as u64).to_le_bytes());
            b.extend_from_slice(j.as_bytes());
            b
        };
        // Rank over cap, dim over cap, non-integer dims.
        assert_eq!(
            code_of("rank9.safetensors", &with_shape("[2,2,2,2,2,2,2,2,2]")),
            invalid
        );
        assert_eq!(
            code_of("dimover.safetensors", &with_shape("[100000001]")),
            invalid
        );
        assert_eq!(
            code_of("dimfloat.safetensors", &with_shape("[1.5]")),
            invalid
        );
        assert_eq!(code_of("dimneg.safetensors", &with_shape("[-1]")), invalid);
        assert_eq!(
            code_of("dimstr.safetensors", &with_shape("[\"x\"]")),
            invalid
        );
        // Absurd (but in-cap) dims: no shape product is ever computed, so
        // nothing can overflow; the file still sniffs by its attn2 shape.
        let huge = vec![
            (
                "model.diffusion_model.input_blocks.0.0.weight",
                vec![100_000_000u64; 8],
            ),
            (
                "model.diffusion_model.input_blocks.1.1.transformer_blocks.0.attn2.to_k.weight",
                vec![320, 768],
            ),
        ];
        let p = root.join("hugedims.safetensors");
        write(&p, &safetensors_bytes(&huge, None));
        assert_eq!(
            sniff_image_model(&p).unwrap().architecture,
            ImageArchitecture::Sd1
        );
        // Tensor count over cap (10001 entries).
        let mut entries = String::new();
        for i in 0..10001 {
            if i > 0 {
                entries.push(',');
            }
            entries.push_str(&format!(
                "\"t{i}\":{{\"dtype\":\"F32\",\"shape\":[320,768],\"data_offsets\":[0,0]}}"
            ));
        }
        let j = format!("{{{entries}}}");
        let mut b = Vec::new();
        b.extend_from_slice(&(j.len() as u64).to_le_bytes());
        b.extend_from_slice(j.as_bytes());
        assert_eq!(code_of("many.safetensors", &b), invalid);
        // Deeply nested JSON (serde recursion limit, no stack blowup).
        let deep = format!(
            "{{\"model.diffusion_model.input_blocks.0.0.weight\":{{\"dtype\":\"F32\",\"shape\":{}1{}}}}}",
            "[".repeat(300),
            "]".repeat(300)
        );
        let mut b = Vec::new();
        b.extend_from_slice(&(deep.len() as u64).to_le_bytes());
        b.extend_from_slice(deep.as_bytes());
        assert_eq!(code_of("deep.safetensors", &b), invalid);
        cleanup(&root);
    }

    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// Junctions inside images\/staging\temp must never be followed out of
    /// their root: deletions remove at most the link itself, and the
    /// finalize pipeline refuses a job directory that is not a real child
    /// of the staging root.
    #[cfg(windows)]
    #[test]
    fn junctions_never_followed_out_of_root() {
        let root = test_root("junctions");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let staging_dir = images_dir.join(".staging");
        std::fs::create_dir_all(&images_dir).unwrap();
        std::fs::create_dir_all(&staging_dir).unwrap();
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        write(&outside.join("victim.png"), b"outside-victim");
        write(&outside.join("keep.txt"), b"outside-keep");
        write(&outside.join("staged-out.png"), &synthetic_png(8, 6, false));

        // Junction as an images\ entry: deleting its row must not touch
        // the outside target (the link itself is left for reconciliation).
        let img_link = images_dir.join("evil.png");
        if !make_junction(&img_link, &outside) {
            eprintln!("SKIP: cannot create junction in this environment");
            cleanup(&root);
            return;
        }
        insert_image_row_direct(&storage, "junc-row", "evil.png");
        storage.delete_image("junc-row", &images_dir).unwrap();
        assert!(
            outside.join("victim.png").is_file(),
            "outside target untouched"
        );
        assert!(outside.join("keep.txt").is_file());

        // Reconcile: a job dir containing an inner junction, and a
        // top-level junction entry in staging. Both links/dirs go; the
        // outside target stays byte-identical.
        let job = staging_dir.join("job1");
        std::fs::create_dir_all(&job).unwrap();
        write(&job.join("output.png"), b"x");
        assert!(make_junction(&job.join("linkdir"), &outside));
        let top_link = staging_dir.join("toplink");
        assert!(make_junction(&top_link, &outside));
        let temp_sim = root.join("temp-sim");
        std::fs::create_dir_all(&temp_sim).unwrap();
        let report = storage
            .reconcile_image_storage(&images_dir, &staging_dir, &temp_sim, UNIX_EPOCH)
            .unwrap();
        assert_eq!(report.staging_entries_removed, 2);
        assert!(!job.exists());
        assert!(!top_link.exists(), "top-level junction link removed");
        assert!(
            outside.join("victim.png").is_file(),
            "inner junction not followed"
        );
        assert!(outside.join("keep.txt").is_file());

        // Prompt sweep: exact-name real dir (with inner junction) is
        // removed without following the link; an exact-name junction
        // itself is never touched.
        let pdir = temp_sim.join(format!("omnira-image-prompt-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&pdir).unwrap();
        write(&pdir.join("prompt.txt"), b"secret");
        assert!(make_junction(&pdir.join("linkdir"), &outside));
        let junction_named = temp_sim.join(format!("omnira-image-prompt-{}", Uuid::new_v4()));
        assert!(make_junction(&junction_named, &outside));
        let future = SystemTime::now() + Duration::from_secs(3600);
        let report = storage
            .reconcile_image_storage(&images_dir, &staging_dir, &temp_sim, future)
            .unwrap();
        assert_eq!(report.prompt_temp_dirs_removed, 1);
        assert!(!pdir.exists());
        assert!(
            junction_named.exists(),
            "junction with prompt name untouched"
        );
        assert!(outside.join("victim.png").is_file());
        assert!(outside.join("keep.txt").is_file());

        // Finalize: job directory replaced by a junction out of staging.
        let job_id = Uuid::new_v4().to_string();
        let job_link = staging_dir.join(&job_id);
        assert!(make_junction(&job_link, &outside));
        let err = storage
            .finalize_staged_image(
                &images_dir,
                &staging_dir,
                &job_id,
                &job_link.join("staged-out.png"),
                &test_record(8, 6),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert!(
            outside.join("staged-out.png").is_file(),
            "outside staged file untouched"
        );
        assert!(
            job_link.exists(),
            "junction left in place, not removed through"
        );
        // No final file written (the pre-existing evil.png junction from
        // the delete case above is the only .png entry in images\).
        assert_eq!(png_file_count(&images_dir), 1, "no final file written");
        assert!(storage.list_images(&images_dir).unwrap().is_empty());

        // Finalize: staged file reached through a junction inside a real
        // job directory is likewise refused.
        let job_id2 = Uuid::new_v4().to_string();
        let job_dir2 = create_image_job_staging_dir(&staging_dir, &job_id2).unwrap();
        assert!(make_junction(&job_dir2.join("linkdir"), &outside));
        let err = storage
            .finalize_staged_image(
                &images_dir,
                &staging_dir,
                &job_id2,
                &job_dir2.join("linkdir").join("staged-out.png"),
                &test_record(8, 6),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert_eq!(png_file_count(&images_dir), 1);
        assert!(storage.list_images(&images_dir).unwrap().is_empty());
        cleanup(&root);
    }

    #[test]
    fn finalize_oversized_staged_file_rejected() {
        let root = test_root("oversized");
        let storage = open_test_storage(&root);
        let images_dir = root.join("images");
        let staging_root = images_dir.join(".staging");
        let job_id = Uuid::new_v4().to_string();
        let job_dir = create_image_job_staging_dir(&staging_root, &job_id).unwrap();
        let staged = job_dir.join("output.png");
        // Sparse file one byte over the cap: rejected on declared size,
        // before the whole file is read into memory.
        let f = std::fs::File::create(&staged).unwrap();
        f.set_len((MAX_PNG_BYTES + 1) as u64).unwrap();
        drop(f);
        let err = storage
            .finalize_staged_image(
                &images_dir,
                &staging_root,
                &job_id,
                &staged,
                &test_record(8, 6),
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::OutputWriteFailed);
        assert_eq!(png_file_count(&images_dir), 0);
        assert!(storage.list_images(&images_dir).unwrap().is_empty());
        cleanup(&root);
    }
}
