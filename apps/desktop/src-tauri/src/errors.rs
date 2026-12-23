//! Omnira error taxonomy.
//!
//! Every user-facing failure maps to exactly one `ErrorCode`. Lifecycle and
//! process errors are normalized here in the Rust core; streaming-time errors
//! are mapped in the frontend's dedicated streaming module. No ad hoc error
//! strings anywhere else. See docs/chat-provider.md.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    RuntimeMissing,
    RuntimeFailedToStart,
    ModelFileMissing,
    ModelFormatInvalid,
    ImageModelUnsupported,
    ModelLoadFailed,
    InsufficientMemory,
    GenerationCancelled,
    GenerationFailed,
    OutputWriteFailed,
    BackendUnavailable,
    UnauthorizedLocalRequest,
    UnknownRuntimeError,
}

/// The structured error surfaced to the frontend over IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppError {
    pub code: ErrorCode,
    /// Friendly, plain-language message shown to the user.
    pub message: String,
    /// What the user can try next.
    pub suggested_action: String,
    /// Technical detail for Advanced Diagnostics only.
    pub detail: Option<String>,
}

impl AppError {
    pub fn new(code: ErrorCode, detail: impl Into<Option<String>>) -> Self {
        let (message, suggested_action) = friendly_copy(code);
        Self {
            code,
            message: message.to_string(),
            suggested_action: suggested_action.to_string(),
            detail: detail.into(),
        }
    }

    /// Image-surface variant (Phase 7 Create path): same closed taxonomy,
    /// one code, but copy worded for image generation instead of chat
    /// (Step 7 Finding F3). Codes without an image-specific wording keep
    /// the shared copy. Chat-path construction keeps using `new`.
    pub fn new_for_image(code: ErrorCode, detail: impl Into<Option<String>>) -> Self {
        let (message, suggested_action) = friendly_copy_image(code);
        Self {
            code,
            message: message.to_string(),
            suggested_action: suggested_action.to_string(),
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)?;
        if let Some(d) = &self.detail {
            write!(f, " ({d})")?;
        }
        Ok(())
    }
}

impl std::error::Error for AppError {}

/// Canonical friendly copy per code (docs/design-principles.md).
fn friendly_copy(code: ErrorCode) -> (&'static str, &'static str) {
    match code {
        ErrorCode::RuntimeMissing => (
            "Omnira's chat engine is missing.",
            "Reinstall Omnira, or set a runtime path in Settings.",
        ),
        ErrorCode::RuntimeFailedToStart => (
            "The chat engine could not start.",
            "Try again; if it keeps failing, check Advanced Diagnostics.",
        ),
        ErrorCode::ModelFileMissing => (
            "This model's file has moved or been deleted.",
            "Locate the file again from the Models screen, or remove the entry.",
        ),
        ErrorCode::ModelFormatInvalid => (
            "This file does not look like a valid GGUF model.",
            "Choose a different .gguf file.",
        ),
        ErrorCode::ImageModelUnsupported => (
            "This image model is not supported yet.",
            "Choose an SD 1.x, SD 2.x, or SDXL image model.",
        ),
        ErrorCode::ModelLoadFailed => (
            "The model could not be loaded.",
            "Try a smaller model, or check Advanced Diagnostics.",
        ),
        ErrorCode::InsufficientMemory => (
            "There is not enough memory to run this model.",
            "Close other apps or try a smaller model.",
        ),
        ErrorCode::GenerationCancelled => (
            "Generation stopped.",
            "Your partial response has been kept.",
        ),
        ErrorCode::GenerationFailed => (
            "The response could not be completed.",
            "Try sending your message again.",
        ),
        ErrorCode::OutputWriteFailed => (
            "The image could not be saved.",
            "Check available disk space and try again.",
        ),
        ErrorCode::BackendUnavailable => (
            "Omnira's engine is not responding.",
            "Restart Omnira.",
        ),
        ErrorCode::UnauthorizedLocalRequest => (
            "A request was blocked for your security.",
            "Restart Omnira if chat stops working.",
        ),
        ErrorCode::UnknownRuntimeError => (
            "Something unexpected went wrong.",
            "Try again; details are in Advanced Diagnostics.",
        ),
    }
}

/// Image-surface copy (docs/design-principles.md section 3): codes whose
/// shared wording names chat concepts (the chat engine, GGUF chat files,
/// sending a message, a smaller model) get image wording here. A shared
/// reword was rejected for these codes: the chat copy is correct as-is
/// and must not change, the runtime-path setting exists only for chat,
/// and the file-format/action nouns genuinely differ per surface.
/// `InsufficientMemory` covers both large-image causes in one action:
/// a loaded chat model (unload it) or none (smaller image size).
fn friendly_copy_image(code: ErrorCode) -> (&'static str, &'static str) {
    match code {
        ErrorCode::RuntimeMissing => (
            "The image engine is missing.",
            "Reinstall Omnira.",
        ),
        ErrorCode::RuntimeFailedToStart => (
            "The image engine could not start.",
            "Try again; if it keeps failing, check Advanced Diagnostics.",
        ),
        ErrorCode::ModelFileMissing => (
            "This model's file has moved or been deleted.",
            "Move the file back to its original location, or remove the entry.",
        ),
        ErrorCode::ModelFormatInvalid => (
            "This file does not look like a valid image model.",
            "Choose a .safetensors or .gguf image model file.",
        ),
        ErrorCode::InsufficientMemory => (
            "There is not enough memory to create this image.",
            "Close other apps, unload the chat model if it is running, or try a smaller image size.",
        ),
        ErrorCode::GenerationCancelled => (
            "Image generation stopped.",
            "No image was saved.",
        ),
        ErrorCode::GenerationFailed => (
            "The image could not be created.",
            "Try again, or choose a smaller image size. If it keeps failing, check Advanced Diagnostics.",
        ),
        other => friendly_copy(other),
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::new(ErrorCode::BackendUnavailable, Some(format!("sqlite: {e}")))
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::new(ErrorCode::UnknownRuntimeError, Some(format!("io: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_error_codes_have_friendly_copy() {
        let unsupported = AppError::new(ErrorCode::ImageModelUnsupported, None);
        assert_eq!(unsupported.code, ErrorCode::ImageModelUnsupported);
        assert!(!unsupported.message.is_empty());
        assert!(unsupported.suggested_action.contains("SDXL"));

        let output = AppError::new(ErrorCode::OutputWriteFailed, None);
        assert_eq!(output.code, ErrorCode::OutputWriteFailed);
        assert!(!output.message.is_empty());
        assert!(!output.suggested_action.is_empty());
    }

    /// Step 7 Finding F3: image-path errors must never carry chat copy.
    /// The code stays the shared taxonomy code; only the friendly
    /// wording is surface-aware.
    #[test]
    fn image_surface_copy_avoids_chat_language() {
        for code in [
            ErrorCode::RuntimeMissing,
            ErrorCode::RuntimeFailedToStart,
            ErrorCode::ModelFileMissing,
            ErrorCode::ModelFormatInvalid,
            ErrorCode::InsufficientMemory,
            ErrorCode::GenerationFailed,
            ErrorCode::GenerationCancelled,
        ] {
            let error = AppError::new_for_image(code, None);
            assert_eq!(error.code, code);
            let copy = format!("{} {}", error.message, error.suggested_action);
            assert!(!copy.contains("chat engine"), "{code:?} leaked chat copy: {copy}");
            assert!(!copy.contains("valid GGUF"), "{code:?} leaked chat copy: {copy}");
            assert!(!copy.contains("sending your message"), "{code:?} leaked chat copy: {copy}");
            assert!(!copy.contains("partial response"), "{code:?} leaked chat copy: {copy}");
        }

        let memory = AppError::new_for_image(ErrorCode::InsufficientMemory, None);
        // Both large-image causes get a useful action: a loaded chat
        // model can be unloaded; with none loaded, a smaller image helps.
        assert!(memory.suggested_action.contains("unload the chat model"));
        assert!(memory.suggested_action.contains("smaller image size"));

        // A device lost mid-generation stays GenerationFailed (it is not
        // always memory), so its action has to cover the memory case too.
        let failed = AppError::new_for_image(ErrorCode::GenerationFailed, None);
        assert!(failed.suggested_action.contains("smaller image size"));
        assert!(failed.suggested_action.contains("Advanced Diagnostics"));

        let format = AppError::new_for_image(ErrorCode::ModelFormatInvalid, None);
        assert!(format.message.contains("image model"));
        assert!(format.suggested_action.contains(".safetensors"));
    }

    /// The chat surface keeps its existing copy byte-for-byte.
    #[test]
    fn chat_surface_copy_is_unchanged() {
        let missing = AppError::new(ErrorCode::RuntimeMissing, None);
        assert_eq!(missing.message, "Omnira's chat engine is missing.");

        let failed = AppError::new(ErrorCode::RuntimeFailedToStart, None);
        assert_eq!(failed.message, "The chat engine could not start.");

        let format = AppError::new(ErrorCode::ModelFormatInvalid, None);
        assert_eq!(format.message, "This file does not look like a valid GGUF model.");

        let memory = AppError::new(ErrorCode::InsufficientMemory, None);
        assert_eq!(
            memory.suggested_action,
            "Close other apps or try a smaller model."
        );

        let generation = AppError::new(ErrorCode::GenerationFailed, None);
        assert_eq!(
            generation.suggested_action,
            "Try sending your message again."
        );
    }
}
