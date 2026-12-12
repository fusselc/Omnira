//! GGUF header sanity check and metadata extraction
//! (docs/architecture.md section 7, Decision 11).
//!
//! Reads only the file header and metadata key-value section -- never the
//! tensor data -- so the check is cheap even for multi-gigabyte files.
//! Turns "silent launch failure against a corrupt or renamed file" into a
//! clear ModelFormatInvalid error at selection time.
//!
//! `inspect_detailed` additionally reads the tensor-info section (names and
//! shapes only, still never tensor data) for the Phase 7 image-model header
//! sniff in `image_storage.rs`. That reader shares the same bounded
//! parsing; callers must not log tensor names or metadata values.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use crate::errors::{AppError, ErrorCode};

const GGUF_MAGIC: u32 = 0x4655_4747; // "GGUF" little-endian
/// Metadata parsing safety bounds; a well-formed model stays far below these.
const MAX_KV_COUNT: u64 = 4096;
const MAX_STRING_LEN: u64 = 1 << 20;
/// Bounds for the detailed (image sniff) read.
const MAX_TENSOR_COUNT_DETAILED: u64 = 16384;
const MAX_TENSOR_DIMS: usize = 8;
const MAX_METADATA_HINTS: usize = 8;
const MAX_VALUE_DEPTH: usize = 16;

#[derive(Debug, Clone)]
pub struct GgufInfo {
    pub version: u32,
    /// `<arch>.context_length` from metadata, if present.
    pub trained_context_length: Option<u64>,
    /// `general.name` from metadata, if present.
    pub model_name: Option<String>,
    /// `general.architecture` from metadata, if present.
    pub general_architecture: Option<String>,
}

/// One tensor-info entry: name and shape only (never data).
#[derive(Debug, Clone)]
pub struct GgufTensorInfo {
    pub name: String,
    pub dims: Vec<u64>,
}

/// Detailed header read for image-model sniffing. `metadata_hints` holds at
/// most a few `(key, value)` pairs for architecture-identifying keys only;
/// values are for in-process classification and must never be logged.
#[derive(Debug, Clone)]
pub struct GgufDetailedInfo {
    pub version: u32,
    pub trained_context_length: Option<u64>,
    pub model_name: Option<String>,
    pub general_architecture: Option<String>,
    pub metadata_hints: Vec<(String, String)>,
    pub tensors: Vec<GgufTensorInfo>,
}

fn invalid(detail: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ModelFormatInvalid, Some(detail.into()))
}

struct Reader<R: Read> {
    inner: R,
}

impl<R: Read> Reader<R> {
    fn u32(&mut self) -> Result<u32, AppError> {
        let mut b = [0u8; 4];
        self.inner
            .read_exact(&mut b)
            .map_err(|e| invalid(format!("truncated header: {e}")))?;
        Ok(u32::from_le_bytes(b))
    }

    fn u64(&mut self) -> Result<u64, AppError> {
        let mut b = [0u8; 8];
        self.inner
            .read_exact(&mut b)
            .map_err(|e| invalid(format!("truncated header: {e}")))?;
        Ok(u64::from_le_bytes(b))
    }

    fn string(&mut self) -> Result<String, AppError> {
        let len = self.u64()?;
        if len > MAX_STRING_LEN {
            return Err(invalid(format!("metadata string too long: {len}")));
        }
        let mut buf = vec![0u8; len as usize];
        self.inner
            .read_exact(&mut buf)
            .map_err(|e| invalid(format!("truncated metadata string: {e}")))?;
        String::from_utf8(buf).map_err(|_| invalid("metadata string is not UTF-8"))
    }

    fn skip(&mut self, n: u64) -> Result<(), AppError> {
        let copied = std::io::copy(&mut self.inner.by_ref().take(n), &mut std::io::sink())
            .map_err(|e| invalid(format!("truncated metadata: {e}")))?;
        if copied != n {
            return Err(invalid(format!(
                "truncated metadata: expected {n} bytes, got {copied}"
            )));
        }
        Ok(())
    }

    /// Read a metadata value of the given GGUF type. Returns Some(u64) for
    /// integer values (so we can capture context_length), Some via `out_str`
    /// for strings, and None for everything else (skipped).
    fn value(
        &mut self,
        ty: u32,
        out_str: &mut Option<String>,
        depth: usize,
    ) -> Result<Option<u64>, AppError> {
        if depth > MAX_VALUE_DEPTH {
            return Err(invalid("metadata value nested too deeply"));
        }
        match ty {
            0 | 1 => {
                // u8 / i8
                self.skip(1)?;
                Ok(None)
            }
            2 | 3 => {
                self.skip(2)?;
                Ok(None)
            }
            4 => Ok(Some(self.u32()? as u64)),
            5 => {
                // i32
                self.skip(4)?;
                Ok(None)
            }
            6 => {
                // f32
                self.skip(4)?;
                Ok(None)
            }
            7 => {
                // bool
                self.skip(1)?;
                Ok(None)
            }
            8 => {
                *out_str = Some(self.string()?);
                Ok(None)
            }
            9 => {
                // array: elem type + count, then elements
                let elem_ty = self.u32()?;
                let count = self.u64()?;
                if count > 10_000_000 {
                    return Err(invalid(format!("metadata array too long: {count}")));
                }
                for _ in 0..count {
                    let mut ignored = None;
                    self.value(elem_ty, &mut ignored, depth + 1)?;
                }
                Ok(None)
            }
            10 => Ok(Some(self.u64()?)),
            11 => {
                // i64
                self.skip(8)?;
                Ok(None)
            }
            12 => {
                // f64
                self.skip(8)?;
                Ok(None)
            }
            other => Err(invalid(format!("unknown metadata value type {other}"))),
        }
    }
}

struct Parsed {
    version: u32,
    trained_context_length: Option<u64>,
    model_name: Option<String>,
    general_architecture: Option<String>,
    metadata_hints: Vec<(String, String)>,
    tensors: Vec<GgufTensorInfo>,
}

fn is_hint_key(key: &str) -> bool {
    key == "general.architecture"
        || key == "general.type"
        || key.ends_with(".architecture")
        || key.contains("model_type")
}

fn parse<R: Read>(r: &mut Reader<R>, read_tensors: bool) -> Result<Parsed, AppError> {
    if r.u32()? != GGUF_MAGIC {
        return Err(invalid("missing GGUF magic bytes"));
    }
    let version = r.u32()?;
    if !(1..=3).contains(&version) {
        return Err(invalid(format!("unsupported GGUF version {version}")));
    }
    let tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if kv_count > MAX_KV_COUNT {
        return Err(invalid(format!("implausible metadata count {kv_count}")));
    }

    let mut trained_context_length = None;
    let mut model_name = None;
    let mut general_architecture = None;
    let mut metadata_hints: Vec<(String, String)> = Vec::new();

    for _ in 0..kv_count {
        let key = r.string()?;
        let ty = r.u32()?;
        let mut str_val = None;
        let int_val = r.value(ty, &mut str_val, 0)?;

        if key.ends_with(".context_length") {
            trained_context_length = int_val;
        } else if key == "general.name" {
            model_name = str_val.clone();
        }
        if key == "general.architecture" {
            general_architecture = str_val.clone();
        }
        if is_hint_key(&key) && metadata_hints.len() < MAX_METADATA_HINTS {
            if let Some(s) = &str_val {
                metadata_hints.push((key.clone(), s.clone()));
            }
        }
    }

    let mut tensors = Vec::new();
    if read_tensors {
        // Tensor-info layout for GGUF v2/v3 (the versions the header parse
        // above already assumes): name, n_dims (u32), dims (u64 each),
        // type (u32), offset (u64). Tensor data itself is never read.
        if version < 2 {
            return Err(invalid("detailed GGUF inspection requires version 2 or 3"));
        }
        if tensor_count > MAX_TENSOR_COUNT_DETAILED {
            return Err(invalid(format!("implausible tensor count {tensor_count}")));
        }
        for _ in 0..tensor_count {
            let name = r.string()?;
            let n_dims = r.u32()? as usize;
            if n_dims > MAX_TENSOR_DIMS {
                return Err(invalid(format!("implausible tensor rank {n_dims}")));
            }
            let mut dims = Vec::with_capacity(n_dims);
            for _ in 0..n_dims {
                dims.push(r.u64()?);
            }
            let _ty = r.u32()?;
            let _offset = r.u64()?;
            tensors.push(GgufTensorInfo { name, dims });
        }
    }

    Ok(Parsed {
        version,
        trained_context_length,
        model_name,
        general_architecture,
        metadata_hints,
        tensors,
    })
}

fn open_reader(path: &Path) -> Result<Reader<BufReader<File>>, AppError> {
    if !path.is_file() {
        return Err(AppError::new(
            ErrorCode::ModelFileMissing,
            Some(format!("not found: {}", path.display())),
        ));
    }
    let file = File::open(path)?;
    Ok(Reader {
        inner: BufReader::new(file),
    })
}

/// Validate the GGUF header of `path` and extract basic metadata.
pub fn inspect(path: &Path) -> Result<GgufInfo, AppError> {
    let mut r = open_reader(path)?;
    let parsed = parse(&mut r, false)?;
    Ok(GgufInfo {
        version: parsed.version,
        trained_context_length: parsed.trained_context_length,
        model_name: parsed.model_name,
        general_architecture: parsed.general_architecture,
    })
}

/// Validate the GGUF header plus tensor-info section of `path` (names and
/// shapes only). Used by the Phase 7 image-model sniff; bounded exactly
/// like `inspect`, plus a tensor-count/rank cap, and never reads tensor
/// data.
pub fn inspect_detailed(path: &Path) -> Result<GgufDetailedInfo, AppError> {
    let mut r = open_reader(path)?;
    let parsed = parse(&mut r, true)?;
    Ok(GgufDetailedInfo {
        version: parsed.version,
        trained_context_length: parsed.trained_context_length,
        model_name: parsed.model_name,
        general_architecture: parsed.general_architecture,
        metadata_hints: parsed.metadata_hints,
        tensors: parsed.tensors,
    })
}
