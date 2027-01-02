use std::path::PathBuf;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum Error {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Parse error at byte {pos}: {msg}")]
    Parse { pos: usize, msg: String },

    #[error("Missing required field '{0}'")]
    MissingField(&'static str),

    #[error("write conflict: '{0}' changed since it was loaded")]
    Conflict(PathBuf),

    /// The initial target was not a regular file; no write was attempted.
    #[error("write target is not a regular file: {0}")]
    NonRegularWriteTarget(PathBuf),

    /// The file was replaced but did not read back as written.
    #[error("readback mismatch: '{0}' was replaced but did not read back as written")]
    ReadbackMismatch(PathBuf),

    #[error(
        "{} blocks write to '{path}'",
        match .lock_path {
            Some(lock) => format!("KiCad editor lock {}", lock.display()),
            None => "KiCad's API server".to_owned(),
        }
    )]
    KiCadEditorLocked {
        path: PathBuf,
        /// `None` when KiCad's API server is the evidence, not a lock file.
        lock_path: Option<PathBuf>,
        /// Why the lock path could not be inspected, when it could not.
        inspection_error: Option<String>,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

/// A schematic load failure with its original diagnostic and stage.
#[derive(Error, Debug)]
pub enum SchematicLoadError {
    #[error(transparent)]
    Document(Error),
    #[error(transparent)]
    Lock(Error),
    #[error(transparent)]
    Decode(Error),
}

impl From<SchematicLoadError> for Error {
    fn from(error: SchematicLoadError) -> Self {
        match error {
            SchematicLoadError::Document(error)
            | SchematicLoadError::Lock(error)
            | SchematicLoadError::Decode(error) => error,
        }
    }
}
