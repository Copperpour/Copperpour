use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use copperpour_sexp::{writer::write_new_atomic_verified, SexpError};

use super::{sha256_hex, sync_parent_directory};

/// A second name for the inode published by a create-only guidance update. The
/// filename records the original digest even if that inode is edited in place.
pub(crate) struct PendingPublication {
    staged: PathBuf,
    pub(crate) digest: String,
}

impl PendingPublication {
    fn directory(target: &Path) -> PathBuf {
        let mut name = std::ffi::OsString::from(".copperpour-pending-");
        name.push(target.file_name().expect("managed file has a filename"));
        target.with_file_name(name)
    }

    pub(crate) fn find(target: &Path) -> io::Result<Option<Self>> {
        let dir = Self::directory(target);
        match fs::symlink_metadata(&dir) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
            Ok(meta) if !meta.is_dir() => {
                return Err(io::Error::other(
                    "guidance staging path must be a real directory",
                ));
            }
            Ok(_) => {}
        }

        let mut pending = None;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(digest) = name.to_str().filter(|name| {
                name.len() == 64
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) else {
                continue;
            };
            if pending.is_some() || !entry.file_type()?.is_file() {
                return Err(io::Error::other("invalid guidance staging entries"));
            }
            pending = Some(Self {
                staged: entry.path(),
                digest: digest.to_owned(),
            });
        }
        Ok(pending)
    }

    pub(crate) fn proves_publication(&self, target: &Path) -> bool {
        fs::symlink_metadata(target).is_ok_and(|meta| meta.is_file())
            && fs::read(target).is_ok_and(|bytes| sha256_hex(&bytes) == self.digest)
            && same_file::is_same_file(&self.staged, target).unwrap_or(false)
    }

    pub(crate) fn publish(
        target: &Path,
        expected: &str,
        digest: String,
    ) -> Result<Self, SexpError> {
        let dir = Self::directory(target);
        fs::create_dir_all(&dir)?;
        if !fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
            return Err(io::Error::other("guidance staging path must be a real directory").into());
        }
        sync_parent_directory(&dir)?;
        let staged = dir.join(&digest);
        write_new_atomic_verified(&staged, expected)
            .map_err(|error| io::Error::other(format!("could not stage guidance: {error}")))?;
        let publication = Self { staged, digest };
        // A competing file wins even if its bytes are identical. Its inode
        // cannot provide evidence that this create-only publication succeeded.
        fs::hard_link(&publication.staged, target)?;
        if sync_parent_directory(target).is_err() || !publication.proves_publication(target) {
            return Err(SexpError::ReadbackMismatch {
                path: target.to_owned(),
            });
        }
        Ok(publication)
    }

    pub(crate) fn remove(self) -> io::Result<()> {
        fs::remove_file(&self.staged)?;
        let dir = self.staged.parent().expect("guidance staging directory");
        match fs::remove_dir(dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => Ok(()),
            Err(error) => Err(error),
        }
    }
}
