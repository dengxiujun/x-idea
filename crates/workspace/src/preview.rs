use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Preview {
    pub path: PathBuf,
    pub metadata: PreviewMetadata,
    pub content: PreviewContent,
}

#[derive(Clone, Debug)]
pub struct PreviewMetadata {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewContent {
    Text { text: String, had_bom: bool },
    Unavailable(PreviewUnavailableReason),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewUnavailableReason {
    TooLarge { size: u64, limit: u64 },
    Binary,
    UnsupportedEncoding,
}

/// Loads a bounded, read-only UTF-8 preview. Symbolic links and non-files are rejected.
pub fn load_preview(path: impl AsRef<Path>) -> Result<Preview, PreviewError> {
    let path = path.as_ref().to_path_buf();
    let metadata = std::fs::symlink_metadata(&path).map_err(|source| PreviewError::Io {
        path: path.clone(),
        source,
    })?;
    if !metadata.file_type().is_file() {
        return Err(PreviewError::NotRegularFile(path));
    }

    let preview_metadata = PreviewMetadata {
        size: metadata.len(),
        modified: metadata.modified().ok(),
    };
    if metadata.len() > MAX_PREVIEW_BYTES {
        return Ok(Preview {
            path,
            metadata: preview_metadata,
            content: PreviewContent::Unavailable(PreviewUnavailableReason::TooLarge {
                size: metadata.len(),
                limit: MAX_PREVIEW_BYTES,
            }),
        });
    }

    let file = File::open(&path).map_err(|source| PreviewError::Io {
        path: path.clone(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_PREVIEW_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| PreviewError::Io {
            path: path.clone(),
            source,
        })?;
    if bytes.len() as u64 > MAX_PREVIEW_BYTES {
        return Ok(Preview {
            path,
            metadata: preview_metadata,
            content: PreviewContent::Unavailable(PreviewUnavailableReason::TooLarge {
                size: metadata.len().max(bytes.len() as u64),
                limit: MAX_PREVIEW_BYTES,
            }),
        });
    }
    if bytes.contains(&0) {
        return Ok(Preview {
            path,
            metadata: preview_metadata,
            content: PreviewContent::Unavailable(PreviewUnavailableReason::Binary),
        });
    }

    let had_bom = bytes.starts_with(&[0xef, 0xbb, 0xbf]);
    let text_bytes = if had_bom { &bytes[3..] } else { &bytes };
    let content = match std::str::from_utf8(text_bytes) {
        Ok(text) => PreviewContent::Text {
            text: text.to_owned(),
            had_bom,
        },
        Err(_) => PreviewContent::Unavailable(PreviewUnavailableReason::UnsupportedEncoding),
    };

    Ok(Preview {
        path,
        metadata: preview_metadata,
        content,
    })
}

#[derive(Debug)]
pub enum PreviewError {
    Io { path: PathBuf, source: io::Error },
    NotRegularFile(PathBuf),
}

impl PreviewError {
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::Io { source, .. } if source.kind() == io::ErrorKind::NotFound
        )
    }
}

impl fmt::Display for PreviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::NotRegularFile(path) => {
                write!(formatter, "not a regular file: {}", path.display())
            }
        }
    }
}

impl std::error::Error for PreviewError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::NotRegularFile(_) => None,
        }
    }
}
