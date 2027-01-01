//! Text-based S-expression editor for KiCAD files.
//!
//! All modifications are performed as **targeted string edits** on the raw file
//! content rather than full parse → serialize round-trips. This preserves
//! KiCAD's exact formatting and avoids the "single-line collapse" corruption
//! that sexpdata.dumps() caused in the Python backend.
//!
//! # Usage Pattern (all handlers must follow this)
//!
//! ```rust,ignore
//! let content = read_consistent(&path)?;
//! let mut edits = Vec::new();
//! edits.push(SexpEdit::insert_before_closing(parent_close_offset, new_sexp));
//! edits.push(SexpEdit::replace_span(start, end, new_value));
//! let new_content = apply_edits(content, edits);
//! write_atomic_if_unchanged(&path, &content, &new_content)?;
//! ```
//!
//! Every edit's offsets refer to `content` as read, and edits should not
//! overlap; `apply_edits` orders them itself.

use crate::SexpError;
use crate::hex::encode_hex;
use fs4::FileExt;
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

// ─── Edit Types ───────────────────────────────────────────────────────────────

/// A single targeted text edit to apply to file content.
#[derive(Debug, Clone)]
pub struct SexpEdit {
    /// Byte offset where the edit starts.
    pub start: usize,
    /// Byte offset where the edit ends (exclusive). For pure insertions, end == start.
    pub end: usize,
    /// Replacement text (empty string = deletion).
    pub replacement: String,
}

impl SexpEdit {
    /// Insert `text` at the given byte offset (no deletion).
    pub fn insert(offset: usize, text: impl Into<String>) -> Self {
        SexpEdit {
            start: offset,
            end: offset,
            replacement: text.into(),
        }
    }

    /// Replace a span of bytes with new text.
    pub fn replace(start: usize, end: usize, text: impl Into<String>) -> Self {
        SexpEdit {
            start,
            end,
            replacement: text.into(),
        }
    }

    /// Delete a span of bytes.
    pub fn delete(start: usize, end: usize) -> Self {
        SexpEdit {
            start,
            end,
            replacement: String::new(),
        }
    }
}

// ─── Apply Edits ─────────────────────────────────────────────────────────────

/// Apply a list of edits to `content` and return the modified string.
///
/// The edits are applied from the last `start` to the first, and edits with
/// the same `start` in list order, so each one is spliced in front of the one
/// before: insertions `A` then `B` at the same offset come out as `BA`. The
/// caller does not need to sort them.
///
/// When no edit overlaps the next one in that order, the result is built in
/// one pass over the file after the edits are sorted, so the time grows with
/// the file plus the edits, not with their product. Otherwise all the edits
/// are applied one by one to the edited text, as before that pass existed.
/// That keeps the old results for edits that overlap (an `end` then counts in
/// text another edit already changed, so do not rely on them) and the old
/// panics for an edit outside the text.
pub fn apply_edits(content: String, mut edits: Vec<SexpEdit>) -> String {
    edits.sort_by_key(|e| std::cmp::Reverse(e.start));
    // Zero or one edit is applied in place: no second buffer, and no copy at
    // all when the text does not grow.
    if edits.len() > 1 && applies_in_one_pass(&content, &edits) {
        splice_in_one_pass(&content, &edits)
    } else {
        apply_one_by_one(content, edits)
    }
}

/// Whether every edit, sorted as `apply_edits` sorts them, lies in `content`
/// on character boundaries and ends at or before the start of the edit
/// before it. Then the edits never touch each other's text, and splicing
/// them all into `content` at once gives what applying them one by one gives.
fn applies_in_one_pass(content: &str, edits: &[SexpEdit]) -> bool {
    // `is_char_boundary` is also false past the end of `content`.
    let within = |e: &SexpEdit| {
        e.start <= e.end && content.is_char_boundary(e.start) && content.is_char_boundary(e.end)
    };
    edits.iter().all(within) && edits.windows(2).all(|w| w[1].end <= w[0].start)
}

/// Splice edits that `applies_in_one_pass` accepted into a new string, from
/// the first offset to the last.
fn splice_in_one_pass(content: &str, edits: &[SexpEdit]) -> String {
    let removed: usize = edits.iter().map(|e| e.end - e.start).sum();
    let added: usize = edits.iter().map(|e| e.replacement.len()).sum();
    let mut spliced = String::with_capacity(content.len() - removed + added);
    let mut copied = 0;
    for edit in edits.iter().rev() {
        spliced.push_str(&content[copied..edit.start]);
        spliced.push_str(&edit.replacement);
        copied = edit.end;
    }
    spliced.push_str(&content[copied..]);
    spliced
}

/// Apply sorted edits one at a time to the edited text. Each call copies the
/// text after the edit, so many edits on a large file take long. It runs for
/// zero or one edit, and for edits that overlap.
fn apply_one_by_one(mut content: String, edits: Vec<SexpEdit>) -> String {
    for edit in edits {
        assert!(edit.start <= edit.end, "Edit start > end");
        assert!(edit.end <= content.len(), "Edit end out of bounds");
        content.replace_range(edit.start..edit.end, &edit.replacement);
    }
    content
}

// ─── Line Endings ────────────────────────────────────────────────────────────

/// The line ending every line break of `content` uses: `"\r\n"` or `"\n"`,
/// or `None` when it uses both. Text without a line break counts as LF.
///
/// KiCad on Windows saves through a text-mode stream, so every line it writes
/// ends in CRLF (`FILE_OUTPUTFORMATTER` opens `"wt"`, `richio.h`;
/// `OpenUniqueSiblingTempFile` honours it with `_O_TEXT`,
/// `libs/kiplatform/os/windows/io.cpp`); elsewhere every line ends in LF.
/// Writers give inserted text this line ending. A mixed file, which only an
/// older writer or a hand edit leaves, gets text as it is, so its other
/// blocks keep their line endings, and an undo puts back the ones it had. A line break inside
/// a quoted string is part of the string's value, not a line ending
/// ([`breaks_between_tokens`]).
pub fn line_ending(content: &str) -> Option<&'static str> {
    let bytes = content.as_bytes();
    let (mut crlf, mut lf) = (false, false);
    for index in breaks_between_tokens(content) {
        if index > 0 && bytes[index - 1] == b'\r' {
            crlf = true;
        } else {
            lf = true;
        }
        if crlf && lf {
            return None;
        }
    }
    Some(if crlf { "\r\n" } else { "\n" })
}

/// `text` with every line break between tokens, `\n` or `\r\n`, written as
/// `eol`.
///
/// Text built for insertion breaks its lines with `\n`; this makes it match
/// the file it goes into, as KiCad's own save would. KiCad writes a line break
/// inside a quoted string as the escape `\n` (`OUTPUTFORMATTER::Quotes`,
/// `common/richio.cpp`), but the parser also reads a raw one there, and it
/// is then part of the value: such a break is left as it is
/// ([`breaks_between_tokens`]). KiCad itself cannot load that value, since
/// its lexer ends a string within its line (`DSNLEXER::NextTok`,
/// `common/dsnlexer.cpp`); this keeps what the caller gave. Carriage returns before a line break go with
/// it, so applying this twice gives the same text; any other `\r` is left as
/// it is.
pub fn with_line_ending(text: &str, eol: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut copied = 0;
    for newline in breaks_between_tokens(text) {
        out.push_str(text[copied..newline].trim_end_matches('\r'));
        out.push_str(eol);
        copied = newline + 1;
    }
    out.push_str(&text[copied..]);
    out
}

/// The byte offsets of the `\n`s in `text` that are not inside a quoted
/// string. A string runs from a `"` to the next `"` that no backslash
/// escapes, as `parser::parse_quoted_string` reads it; an atom cannot hold a
/// `"`.
fn breaks_between_tokens(text: &str) -> impl Iterator<Item = usize> + '_ {
    let (mut quoted, mut escaped) = (false, false);
    text.bytes().enumerate().filter_map(move |(index, byte)| {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
            None
        } else if byte == b'"' {
            quoted = true;
            None
        } else {
            (byte == b'\n').then_some(index)
        }
    })
}

/// `text` as a writer puts it into `document`: with `document`'s line ending
/// ([`line_ending`]), or unchanged when `document` mixes both.
pub fn as_written_into(text: &str, document: &str) -> String {
    match line_ending(document) {
        Some(eol) => with_line_ending(text, eol),
        None => text.to_owned(),
    }
}

/// `edits` with each replacement as a writer puts it into `document`
/// ([`as_written_into`]), for [`apply_edits`] on `document`. `document` is
/// read once, however many edits there are.
pub fn edits_as_written_into(mut edits: Vec<SexpEdit>, document: &str) -> Vec<SexpEdit> {
    if let Some(eol) = line_ending(document) {
        for edit in &mut edits {
            edit.replacement = with_line_ending(&edit.replacement, eol);
        }
    }
    edits
}

// ─── Atomic File Write ────────────────────────────────────────────────────────

/// Write `content` to `path` atomically with fsync.
///
/// Writes to a scratch sibling file first, then renames. This prevents
/// corrupted writes if the process is killed mid-write. The KiCAD MCP
/// protocol requires that reads immediately after writes see the new data,
/// so fsync is mandatory.
///
/// The scratch file is a sibling so the rename stays within one filesystem,
/// where it is atomic; a temp directory elsewhere would silently degrade to a
/// copy. A failed write attempts to remove it — best effort, since the removal
/// can itself fail on a locked or read-only directory, and a write already
/// failing is the wrong moment to start reporting a second error.
pub fn write_atomic(path: &Path, content: &str) -> Result<(), SexpError> {
    let _lock = lock_document_exclusive(path)?;
    write_atomic_unlocked(path, content)
}

/// Publish and read back a report, checking the caller's destination guard
/// immediately before replacement. The flag says whether an error followed
/// replacement; the original error stays intact for classification.
pub fn write_atomic_tracking_replace(
    path: &Path,
    content: &str,
    before_replace: impl FnOnce() -> Result<(), SexpError>,
) -> Result<(), (SexpError, bool)> {
    let _lock = lock_document_exclusive(path).map_err(|error| (error, false))?;
    let mut replaced = false;
    write_atomic_unlocked_with(
        path,
        content,
        || Ok(()),
        before_replace,
        || {
            replaced = true;
        },
    )
    .map_err(|error| (error, replaced))?;
    read_back(path, content).map_err(|error| (error, true))
}

pub(crate) fn write_atomic_unlocked(path: &Path, content: &str) -> Result<(), SexpError> {
    write_atomic_unlocked_with(path, content, || Ok(()), || Ok(()), || {})
}

pub(crate) fn write_atomic_unlocked_with(
    path: &Path,
    content: &str,
    check_guards: impl FnOnce() -> Result<(), SexpError>,
    before_replace: impl FnOnce() -> Result<(), SexpError>,
    after_publish: impl FnOnce(),
) -> Result<(), SexpError> {
    ensure_kicad_design_document_is_closed(path)?;
    let (tmp_path, mut file) = create_scratch_file(path)?;

    // Remove the scratch file unless the rename below succeeds.
    let mut cleanup = ScratchGuard(Some(tmp_path.clone()));

    if let Ok(metadata) = std::fs::metadata(path) {
        file.set_permissions(metadata.permissions())?;
    }

    file.write_all(content.as_bytes())?;
    file.flush()?;
    file.sync_all()?; // fsync — mandatory
    drop(file);

    // A lock may have appeared while the scratch file was being written.
    // Recheck after the guards, before the final target check and rename.
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::run_before_replace(path);
    check_guards()?;
    ensure_kicad_design_document_is_closed(path)?;
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::run_before_final_check(path);
    before_replace()?;
    std::fs::rename(&tmp_path, path)?;
    cleanup.disarm();
    after_publish();
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::check_after_publish(path)?;
    sync_parent_directory(parent_directory(path))?;
    Ok(())
}

/// Atomically replace `path` only when it still contains `expected`.
///
/// A document lock serializes participating writers. The exact source
/// comparison also catches outside saves visible before the final check;
/// writers that ignore the lock can still race the subsequent rename. The
/// replacement target must be a regular file, not a symbolic link. A
/// non-regular entry at the first check is invalid input; one found at the
/// final check is a conflict.
///
/// `Conflict` means nothing was written. `ReadbackMismatch` means the file
/// was replaced but the directory sync or readback could not verify the result.
pub fn write_atomic_if_unchanged(
    path: &Path,
    expected: &str,
    content: &str,
) -> Result<(), SexpError> {
    let _lock = lock_document_exclusive(path)?;

    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::run_before_compare(path);
    let check_revision = |initial: bool| {
        let matches_expected = || -> Result<bool, SexpError> {
            // Refuse non-files before opening: reads would follow symlinks
            // or block on a pipe, but rename would replace the entry itself.
            if !std::fs::symlink_metadata(path)?.is_file() {
                if initial {
                    return Err(SexpError::NonRegularWriteTarget {
                        path: path.to_path_buf(),
                    });
                }
                return Ok(false);
            }
            Ok(std::fs::read(path)? == expected.as_bytes())
        };
        match matches_expected() {
            Ok(true) => Ok(()),
            Ok(false) => Err(SexpError::Conflict {
                path: path.to_path_buf(),
            }),
            Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(SexpError::Conflict {
                    path: path.to_path_buf(),
                })
            }
            Err(error) => Err(error),
        }
    };
    check_revision(true)?;

    // Saving the scratch file can take time. Check again after staging so an
    // outside writer that changed the destination during that time wins.
    let mut replaced = false;
    let result = write_atomic_unlocked_with(
        path,
        content,
        || Ok(()),
        || check_revision(false),
        || replaced = true,
    );
    result.map_err(|error| {
        if replaced {
            SexpError::ReadbackMismatch {
                path: path.to_path_buf(),
            }
        } else {
            error
        }
    })?;
    read_back(path, content)
}

/// Delete `path` under the document lock if its current text matches `expected`.
/// Failure to read the file, including a missing file, is an I/O error.
///
/// `Conflict` means the file changed after the caller read it, and nothing
/// was deleted. `ReadbackMismatch` means the file was deleted but the
/// directory sync after it failed, so whether the removal is durable is not
/// known.
pub fn remove_if_unchanged(path: &Path, expected: &str) -> Result<(), SexpError> {
    let _lock = lock_document_exclusive(path)?;

    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::run_before_compare(path);
    let current = read_string_unlocked(path)?;
    if current != expected {
        return Err(SexpError::Conflict {
            path: path.to_path_buf(),
        });
    }
    std::fs::remove_file(path)?;
    let removed = |_: SexpError| SexpError::ReadbackMismatch {
        path: path.to_path_buf(),
    };
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::check_after_publish(path).map_err(removed)?;
    sync_parent_directory(parent_directory(path)).map_err(removed)
}

/// `ReadbackMismatch` unless `path` holds `written`, read after the rename
/// under the same lock. A failed read is one too: the file was replaced.
fn read_back(path: &Path, written: &str) -> Result<(), SexpError> {
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::run(path);
    match std::fs::read_to_string(path) {
        Ok(observed) if observed == written => Ok(()),
        _ => Err(SexpError::ReadbackMismatch {
            path: path.to_path_buf(),
        }),
    }
}

/// Test seam for another program saving a document between Copperpour's
/// rename and its readback, or between its read and its write, which no test
/// can time from outside. Built only with the `test-hooks` feature, which
/// dependents enable for their tests.
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_hooks {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};

    /// When an armed save runs.
    #[derive(PartialEq)]
    enum Moment {
        AfterReplace,
        BeforeCompare,
        RemoveBeforeCompare,
        BeforeReplace,
        BeforeFinalCheck,
        RemoveBeforeFinalCheck,
        DirectoryBeforeFinalCheck,
        SyncFailure,
        #[cfg(unix)]
        LinkBeforeFinalCheck,
    }

    type Armed = (PathBuf, Moment, Vec<u8>);
    static SAVES: Mutex<Vec<Armed>> = Mutex::new(Vec::new());

    fn saves() -> MutexGuard<'static, Vec<Armed>> {
        SAVES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The directory is canonical whether or not the file exists yet.
    pub(super) fn key(path: &Path) -> PathBuf {
        let directory = super::parent_directory(path);
        let directory = std::fs::canonicalize(directory).unwrap_or_else(|_| directory.into());
        directory.join(path.file_name().unwrap_or_default())
    }

    fn arm(path: &Path, when: Moment, bytes: Vec<u8>) {
        saves().push((key(path), when, bytes));
    }

    /// Save `content` to `path` after the next write replaces it, before
    /// that write reads it back.
    pub fn save_after_replace(path: &Path, content: impl Into<String>) {
        arm(path, Moment::AfterReplace, content.into().into_bytes());
    }

    /// Save `content` to `path` once the next write holds its lock, before
    /// that write compares the file with what its caller read.
    pub fn save_before_compare(path: &Path, content: impl Into<String>) {
        arm(path, Moment::BeforeCompare, content.into().into_bytes());
    }

    /// Delete `path` once the next write holds its lock, before that write
    /// compares the file with what its caller read.
    pub fn remove_before_compare(path: &Path) {
        arm(path, Moment::RemoveBeforeCompare, Vec::new());
    }

    /// Create `path`'s KiCad editor lock file with `content` right before the
    /// next write's final lock recheck and rename.
    pub fn lock_before_replace(path: &Path, content: impl Into<String>) {
        arm(path, Moment::BeforeReplace, content.into().into_bytes());
    }

    /// Save to a replacement target after the scratch write and final lock check.
    pub fn save_before_final_check(path: &Path, content: impl Into<String>) {
        save_bytes_before_final_check(path, content.into().into_bytes());
    }

    /// Play back bytes that are not necessarily valid UTF-8.
    pub fn save_bytes_before_final_check(path: &Path, bytes: Vec<u8>) {
        arm(path, Moment::BeforeFinalCheck, bytes);
    }

    /// Delete the target after staging but before the final revision check.
    pub fn remove_before_final_check(path: &Path) {
        arm(path, Moment::RemoveBeforeFinalCheck, Vec::new());
    }

    /// Swap the target for a directory containing `sentinel` before the final check.
    pub fn directory_before_final_check(path: &Path, sentinel: &str) {
        arm(
            path,
            Moment::DirectoryBeforeFinalCheck,
            sentinel.as_bytes().to_vec(),
        );
    }

    /// Replace the target entry with a symbolic link before the final check.
    #[cfg(unix)]
    pub fn link_before_final_check(path: &Path, target: &Path) {
        use std::os::unix::ffi::OsStrExt;
        arm(
            path,
            Moment::LinkBeforeFinalCheck,
            target.as_os_str().as_bytes().to_vec(),
        );
    }

    /// Fail directory sync after the next rename already published this file.
    /// This path-keyed hook is also available to dependent crates, unlike the
    /// thread-local sync fault used by the writer's own tests.
    pub fn fail_directory_sync_after_replace(path: &Path) {
        arm(path, Moment::SyncFailure, Vec::new());
    }

    /// Whether a save armed for `path` is still waiting for a write.
    pub fn armed(path: &Path) -> bool {
        let key = key(path);
        saves().iter().any(|(armed, _, _)| *armed == key)
    }

    pub(super) fn run(path: &Path) {
        run_at(path, Moment::AfterReplace);
    }

    pub(super) fn run_before_compare(path: &Path) {
        run_at(path, Moment::BeforeCompare);
        if take(path, Moment::RemoveBeforeCompare).is_some() {
            std::fs::remove_file(path).unwrap();
        }
    }

    pub(super) fn run_before_replace(path: &Path) {
        run_at(path, Moment::BeforeReplace);
    }

    pub(super) fn run_before_final_check(path: &Path) {
        run_at(path, Moment::BeforeFinalCheck);
        if take(path, Moment::RemoveBeforeFinalCheck).is_some() {
            std::fs::remove_file(path).unwrap();
        }
        if let Some(sentinel) = take(path, Moment::DirectoryBeforeFinalCheck) {
            std::fs::remove_file(path).unwrap();
            std::fs::create_dir(path).unwrap();
            std::fs::write(path.join("sentinel"), sentinel).unwrap();
        }
        #[cfg(unix)]
        if let Some(target) = take(path, Moment::LinkBeforeFinalCheck) {
            use std::os::unix::{ffi::OsStrExt, fs::symlink};
            std::fs::remove_file(path).unwrap();
            symlink(std::ffi::OsStr::from_bytes(&target), path).unwrap();
        }
    }

    pub(super) fn check_after_publish(path: &Path) -> Result<(), super::SexpError> {
        if take(path, Moment::SyncFailure).is_some() {
            return Err(std::io::Error::other("injected directory sync failure").into());
        }
        Ok(())
    }

    fn take(path: &Path, moment: Moment) -> Option<Vec<u8>> {
        let mut saves = saves();
        if saves.is_empty() {
            return None;
        }
        let key = key(path);
        let index = saves
            .iter()
            .position(|(armed, when, _)| *armed == key && *when == moment)?;
        Some(saves.remove(index).2)
    }

    fn run_at(path: &Path, moment: Moment) {
        let editor_lock = moment == Moment::BeforeReplace;
        if let Some(content) = take(path, moment) {
            if editor_lock {
                let lock =
                    super::kicad_editor_lock_path(path).expect("document has a KiCad lock path");
                std::fs::write(lock, content).unwrap();
            } else {
                std::fs::write(path, content).unwrap();
            }
        }
    }
}

/// Apply a read/modify/write transaction while holding the document lock.
///
/// An error from `update` means nothing was written. `ReadbackMismatch` means
/// the file was replaced but no longer holds the update.
pub fn transact_atomic<T>(
    path: &Path,
    update: impl FnOnce(&str) -> Result<(String, T), SexpError>,
) -> Result<T, SexpError> {
    let _lock = lock_document_exclusive(path)?;
    let current = read_string_unlocked(path)?;
    let (next, result) = update(&current)?;

    if next != current {
        write_atomic_unlocked(path, &next)?;
        read_back(path, &next)?;
    }

    Ok(result)
}

/// Read a complete document while participating in the document lock.
pub fn read_consistent(path: &Path) -> Result<String, SexpError> {
    read_consistent_with_stage(path).map_err(SexpError::from)
}

/// Read under the cooperative lock, preserving the stage of a failure.
pub fn read_consistent_with_stage(path: &Path) -> Result<String, crate::DocumentReadError> {
    use crate::DocumentReadError::{Document, Lock};

    let lock_path = document_lock_path(path)?;
    // Already held exclusively by this thread (a write resolving the
    // document's owners, #428): the shared lock could never be granted.
    if HELD_EXCLUSIVE.with(|held| held.borrow().contains(&lock_path)) {
        return read_string_unlocked(path).map_err(Document);
    }
    let lock = open_lock_file(&lock_path).map_err(Lock)?;
    <std::fs::File as FileExt>::lock_shared(&lock).map_err(|error| Lock(error.into()))?;
    read_string_unlocked(path).map_err(Document)
}

thread_local! {
    static HELD_EXCLUSIVE: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A document's cooperative lock, held exclusively by this thread until drop.
pub(crate) struct ExclusiveDocumentLock {
    lock_path: PathBuf,
    _file: std::fs::File,
}

impl Drop for ExclusiveDocumentLock {
    fn drop(&mut self) {
        HELD_EXCLUSIVE.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(index) = held.iter().position(|path| *path == self.lock_path) {
                held.swap_remove(index);
            }
        });
    }
}

/// Copperpour's cooperative lock on a folder, held by this thread until drop.
pub struct FolderLock {
    _lock: ExclusiveDocumentLock,
}

/// Take Copperpour's exclusive lock on `folder`, waiting while another call
/// holds it. A change to several files of one folder, such as a footprint
/// library's rename or delete, holds it from its first read to its last write,
/// so that two such calls do not interleave their files. The documents in the
/// folder keep their own locks, which this neither takes nor blocks.
pub fn lock_folder_exclusive(folder: &Path) -> Result<FolderLock, SexpError> {
    Ok(FolderLock {
        _lock: lock_document_exclusive(&folder.canonicalize()?)?,
    })
}

pub(crate) fn lock_document_exclusive(path: &Path) -> Result<ExclusiveDocumentLock, SexpError> {
    let lock_path = document_lock_path(path)?;
    let file = open_lock_file(&lock_path)?;
    <std::fs::File as FileExt>::lock(&file)?;
    HELD_EXCLUSIVE.with(|held| held.borrow_mut().push(lock_path.clone()));
    Ok(ExclusiveDocumentLock {
        lock_path,
        _file: file,
    })
}

pub(crate) fn read_string_unlocked(path: &Path) -> Result<String, SexpError> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len().min(usize::MAX as u64) as usize;
    let mut content = String::with_capacity(size);
    file.read_to_string(&mut content)?;
    Ok(content)
}

/// Refuse a `.kicad_sch` or `.kicad_pcb` mutation while KiCad's sibling lock
/// is present.
///
/// KiCad 10 writes only `username` and `hostname` into this file. There is no
/// PID, process start time, or document token with which to prove that a lock
/// is stale, especially for another host. Its contents are therefore neither
/// parsed nor trusted: any filesystem entry at the lock path blocks the write.
/// Reads and non-design-document writes are unaffected.
///
/// A document's owners, registered with [`set_editor_owners`], are checked the
/// same way: Eeschema locks only a project's root schematic and saves every
/// sheet from memory, so a child sheet is held while its root's lock exists.
pub fn ensure_kicad_design_document_is_closed(path: &Path) -> Result<(), SexpError> {
    let Some(lock_path) = kicad_editor_lock_path(path) else {
        return Ok(());
    };
    let inspect = |path: &Path| std::fs::symlink_metadata(path).map(|_| ());
    ensure_kicad_design_document_is_closed_with(path, &lock_path, inspect)?;

    let Some(owners) = EDITOR_OWNERS.get() else {
        return Ok(());
    };
    let owners = owners(path).map_err(|reason| SexpError::KiCadEditorLocked {
        path: path.to_path_buf(),
        lock_path: Some(lock_path.clone()),
        inspection_error: Some(reason),
    })?;
    for owner in owners {
        if let Some(owner_lock) = kicad_editor_lock_path(&owner)
            && owner_lock != lock_path
        {
            ensure_kicad_design_document_is_closed_with(&owner, &owner_lock, inspect)?;
        }
    }

    // A headless KiCad 11 API server holds a schematic without that lock (#1883).
    let refused = match OPEN_IN_KICAD.get().map_or(Ok(false), |open| open(path)) {
        Ok(false) => return Ok(()),
        Ok(true) => None,
        Err(reason) => Some(reason),
    };
    Err(SexpError::KiCadEditorLocked {
        path: path.to_path_buf(),
        lock_path: None,
        inspection_error: refused,
    })
}

/// Whether KiCad's API server says that it holds the document `path`. `Err`
/// means that it may and did not say, and refuses the write.
pub type OpenInKicad = fn(&Path) -> Result<bool, String>;

static OPEN_IN_KICAD: std::sync::OnceLock<OpenInKicad> = std::sync::OnceLock::new();

/// Registers how [`ensure_kicad_design_document_is_closed`] asks KiCad's API
/// server. The IPC client lives above this crate; the first registration wins.
pub fn set_open_in_kicad(open: OpenInKicad) {
    let _ = OPEN_IN_KICAD.set(open);
}

/// The documents an editor holds open along with `path`, whose locks therefore
/// guard it too. `Err` means they could not be established, and refuses the write.
pub type EditorOwners = fn(&Path) -> Result<Vec<PathBuf>, String>;

static EDITOR_OWNERS: std::sync::OnceLock<EditorOwners> = std::sync::OnceLock::new();

/// Registers how [`ensure_kicad_design_document_is_closed`] finds a document's
/// owners. Project discovery lives above this crate; the first registration wins.
pub fn set_editor_owners(owners: EditorOwners) {
    let _ = EDITOR_OWNERS.set(owners);
}

fn ensure_kicad_design_document_is_closed_with(
    path: &Path,
    lock_path: &Path,
    inspect: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), SexpError> {
    match inspect(lock_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(()) => Err(SexpError::KiCadEditorLocked {
            path: path.to_path_buf(),
            lock_path: Some(lock_path.to_path_buf()),
            inspection_error: None,
        }),
        Err(error) => Err(SexpError::KiCadEditorLocked {
            path: path.to_path_buf(),
            lock_path: Some(lock_path.to_path_buf()),
            inspection_error: Some(error.to_string()),
        }),
    }
}

/// KiCad's sibling editor-lock path for a schematic or board document:
/// `~<filename>.lck` in the same directory.
///
/// This derives identity only; callers decide what an observed or unreadable
/// lock means for their operation. Other file types return `None` so a caller
/// cannot accidentally treat an unrelated tilde file as editor state.
pub fn kicad_editor_lock_path(path: &Path) -> Option<PathBuf> {
    kicad_sibling_lock_path(path, &["kicad_sch", "kicad_pcb"])
}

/// KiCad's sibling lock path for a project file: `~<filename>.lck` in the same
/// directory. pcbnew, Eeschema and the project manager each create it for the
/// project they hold (measured on KiCad 10.0.5, #804).
///
/// Kept apart from [`kicad_editor_lock_path`], which every design-document
/// write consults: a project lock refuses only the tools that write the
/// project file. Other file types return `None`.
pub fn kicad_project_lock_path(path: &Path) -> Option<PathBuf> {
    kicad_sibling_lock_path(path, &["kicad_pro"])
}

fn kicad_sibling_lock_path(path: &Path, extensions: &[&str]) -> Option<PathBuf> {
    let resolved = path.canonicalize().unwrap_or_else(|_| {
        parent_directory(path)
            .canonicalize()
            .ok()
            .and_then(|parent| path.file_name().map(|name| parent.join(name)))
            .unwrap_or_else(|| path.to_path_buf())
    });
    let accepted = resolved
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|accepted| extension.eq_ignore_ascii_case(accepted))
        });
    if !accepted {
        return None;
    }
    let mut name = OsString::from("~");
    name.push(resolved.file_name()?);
    name.push(".lck");
    Some(resolved.with_file_name(name))
}

fn open_lock_file(lock_path: &Path) -> Result<std::fs::File, SexpError> {
    reject_non_file_lock_path(lock_path)?;
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|error| {
            // Bare, "No space left on device" reads as a full disk when it is
            // the lock directory's index that is full (#1770).
            let directory = crate::paths::display_path(parent_directory(lock_path));
            std::io::Error::new(
                error.kind(),
                format!(
                    "cannot open a lock file in Copperpour's lock directory {directory}: {error}"
                ),
            )
        })?;
    reject_non_file_lock_path(lock_path)?;
    if !lock.metadata()?.is_file() {
        return Err(SexpError::InvalidValue(format!(
            "document lock is not a regular file: {}",
            lock_path.display()
        )));
    }
    Ok(lock)
}

fn reject_non_file_lock_path(path: &Path) -> Result<(), SexpError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => Err(SexpError::InvalidValue(format!(
            "document lock must be a regular file, not a symlink or directory: {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn lock_state_root() -> Result<PathBuf, crate::DocumentReadError> {
    use crate::DocumentReadError::Lock;

    let configured = std::env::var_os("COPPERPOUR_STATE_DIR").filter(|value| !value.is_empty());
    match configured {
        Some(value) => {
            let root = PathBuf::from(value);
            if !root.is_absolute() {
                return Err(Lock(SexpError::InvalidValue(
                    "COPPERPOUR_STATE_DIR must be an absolute path".to_owned(),
                )));
            }
            Ok(root)
        }
        // Never relative to the working directory (#179), as
        // `copperpour_core::app_dirs::local_data_dir`.
        None => dirs::data_local_dir()
            .filter(|root| root.is_absolute())
            .map(|root| root.join("copperpour"))
            .ok_or_else(|| {
                Lock(SexpError::InvalidValue(
                    "no platform local-data directory is available (on Unix: HOME is relative, or unset with no account entry); set COPPERPOUR_STATE_DIR to an absolute path"
                        .to_owned(),
                ))
            }),
    }
}

fn document_lock_path(path: &Path) -> Result<PathBuf, crate::DocumentReadError> {
    let state_root = lock_state_root()?;
    document_lock_path_in(&state_root, path)
}

fn document_lock_path_in(
    state_root: &Path,
    path: &Path,
) -> Result<PathBuf, crate::DocumentReadError> {
    use crate::DocumentReadError::{Document, Lock};

    let parent = parent_directory(path);
    let canonical_parent = parent
        .canonicalize()
        .map_err(|error| Document(error.into()))?;
    let file_name = path.file_name().ok_or_else(|| {
        Document(SexpError::InvalidValue(format!(
            "document path has no filename: {}",
            path.display()
        )))
    })?;

    let lock_directory = prepare_lock_directory(state_root).map_err(Lock)?;
    Ok(lock_directory.join(document_lock_name(canonical_parent.as_os_str(), file_name)))
}

fn prepare_lock_directory(state_root: &Path) -> Result<PathBuf, SexpError> {
    let lock_directory = state_root.join("locks");
    // Every failure to prepare the lock directory is a lock-state failure
    // (#1395), never an error about the caller's document: a regular file
    // at `locks` fails directory creation with `AlreadyExists`, and a
    // state root that cannot be created fails with `NotFound` — neither
    // may be classified as the document being missing.
    let unavailable = |reason: String| SexpError::LockDirectoryUnavailable {
        lock_directory: lock_directory.clone(),
        reason,
    };
    std::fs::create_dir_all(&lock_directory).map_err(|error| unavailable(error.to_string()))?;
    let lock_directory_metadata = std::fs::symlink_metadata(&lock_directory)
        .map_err(|error| unavailable(error.to_string()))?;
    if !lock_directory_metadata.file_type().is_dir() {
        return Err(unavailable(
            "Copperpour lock state must be a real directory, not a symlink or file".to_string(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let directory =
            std::fs::File::open(&lock_directory).map_err(|error| unavailable(error.to_string()))?;
        if !directory
            .metadata()
            .map_err(|error| unavailable(error.to_string()))?
            .is_dir()
        {
            return Err(unavailable("is not a directory".to_string()));
        }
        directory
            .set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(|error| unavailable(error.to_string()))?;
    }

    Ok(lock_directory)
}

fn document_lock_name(canonical_parent: &OsStr, file_name: &OsStr) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"copperpour-document-lock-v1\0");
    hash_native_os_str(&mut hasher, canonical_parent);
    hash_native_os_str(&mut hasher, file_name);
    format!("{}.lock", encode_hex(&hasher.finalize()))
}

#[cfg(unix)]
fn hash_native_os_str(hasher: &mut Sha256, value: &OsStr) {
    use std::os::unix::ffi::OsStrExt;
    let bytes = value.as_bytes();
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

#[cfg(windows)]
fn hash_native_os_str(hasher: &mut Sha256, value: &OsStr) {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<_> = value.encode_wide().collect();
    hasher.update(((units.len() as u64) * 2).to_le_bytes());
    for unit in units {
        hasher.update(unit.to_le_bytes());
    }
}

/// Atomically create a new file without replacing an existing destination.
///
/// The new file takes the ordinary create mode — `0o666 & !umask` on Unix,
/// the same as any other newly created file.
pub fn write_new_atomic(path: &Path, content: &str) -> Result<(), SexpError> {
    let _lock = lock_document_exclusive(path)?;
    write_new_atomic_unlocked(path, content)
}

/// [`write_new_atomic`], then read the new file back under the same lock.
/// `ReadbackMismatch` when publication succeeded but durability or content
/// could not be verified.
pub fn write_new_atomic_verified(path: &Path, content: &str) -> Result<(), SexpError> {
    let _lock = lock_document_exclusive(path)?;
    let mut published = false;
    write_new_atomic_unlocked_with(path, content, || Ok(()), || published = true).map_err(
        |error| {
            if published {
                SexpError::ReadbackMismatch {
                    path: path.to_path_buf(),
                }
            } else {
                error
            }
        },
    )?;
    read_back(path, content)
}

/// What a create-only atomic write asks for as the new file's mode.
///
/// The replace path copies the destination's mode; a create has no
/// destination to copy from, so the caller has to say what the file is.
#[derive(Clone, Copy)]
enum NewFileMode {
    /// A design file or an exported artifact: `0o666 & !umask`, the mode the
    /// platform would give any other newly created file.
    Ordinary,
    /// Owner read/write and nothing else, whatever the umask says.
    Private,
}

pub(crate) fn write_new_atomic_unlocked(path: &Path, content: &str) -> Result<(), SexpError> {
    write_new_atomic_unlocked_with(path, content, || Ok(()), || {})
}

pub(crate) fn write_new_atomic_unlocked_with(
    path: &Path,
    content: &str,
    before_publish: impl FnOnce() -> Result<(), SexpError>,
    after_publish: impl FnOnce(),
) -> Result<(), SexpError> {
    write_new_atomic_unlocked_with_mode(
        path,
        content,
        NewFileMode::Ordinary,
        before_publish,
        after_publish,
    )
}

/// Create-only atomic write for content that must not leave the owner.
pub(crate) fn write_new_atomic_unlocked_private(
    path: &Path,
    content: &str,
) -> Result<(), SexpError> {
    write_new_atomic_unlocked_with_mode(path, content, NewFileMode::Private, || Ok(()), || {})
}

fn write_new_atomic_unlocked_with_mode(
    path: &Path,
    content: &str,
    _mode: NewFileMode,
    before_publish: impl FnOnce() -> Result<(), SexpError>,
    after_publish: impl FnOnce(),
) -> Result<(), SexpError> {
    ensure_kicad_design_document_is_closed(path)?;
    let parent = parent_directory(path);
    let mut builder = tempfile::Builder::new();
    builder.prefix(".copperpour-");
    // `tempfile` creates at 0o600 by design, which then survives the rename
    // and becomes the created file's permanent mode. Ask for the creation
    // mode the policy wants instead, and let the kernel apply the umask.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let requested = match _mode {
            NewFileMode::Ordinary => 0o666,
            NewFileMode::Private => 0o600,
        };
        builder.permissions(std::fs::Permissions::from_mode(requested));
    }
    let mut temporary = builder.tempfile_in(parent)?;
    // A creation mode is only a request: the umask still masks it, so 0o277
    // would leave private content at 0o400 and 0o677 at 0o000. Owner
    // read/write is a guarantee here, not a preference, so set it on the open
    // handle — before any content exists, and by descriptor rather than by
    // path, so no other name can be chmod-ed instead.
    #[cfg(unix)]
    if matches!(_mode, NewFileMode::Private) {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    temporary.write_all(content.as_bytes())?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    before_publish()?;
    ensure_kicad_design_document_is_closed(path)?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| SexpError::Io(error.error))?;
    after_publish();
    sync_parent_directory(parent)?;
    Ok(())
}

/// The directory containing `path`, falling back to `.` for a bare file name
/// (whose [`Path::parent`] is `Some("")`, not `None`).
pub fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(crate) fn sync_parent_directory(_parent: &Path) -> Result<(), SexpError> {
    #[cfg(test)]
    if FAIL_DIRECTORY_SYNC_AFTER.with(|remaining| match remaining.get() {
        Some(0) => {
            remaining.set(None);
            true
        }
        Some(count) => {
            remaining.set(Some(count - 1));
            false
        }
        None => false,
    }) {
        return Err(std::io::Error::other("injected directory sync failure").into());
    }
    #[cfg(unix)]
    std::fs::File::open(_parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_DIRECTORY_SYNC_AFTER: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

/// Open `path` for writing, failing if anything is already there.
///
/// The whole point is what it does *not* do: `File::create` truncates whatever
/// it finds and follows a symlink to write wherever it points.
fn open_exclusive(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// How many scratch names to try before giving up.
///
/// Reaching the end means something is generating files faster than this can
/// pick names, or is planting them deliberately. Either way, looping forever
/// would be worse than failing.
const SCRATCH_ATTEMPTS: u32 = 16;

/// Create a fresh scratch file, never opening one that already exists.
///
/// `File::create` truncates whatever it finds, and follows a symlink to write
/// wherever it points. In a directory the user does not solely control that is
/// the classic insecure-temp-file shape — a planted symlink turns this write
/// into a write somewhere else entirely. `create_new` refuses instead, and a
/// name that is somehow taken is simply exchanged for another.
fn create_scratch_file(path: &Path) -> Result<(PathBuf, std::fs::File), SexpError> {
    let mut last = None;
    for _ in 0..SCRATCH_ATTEMPTS {
        let candidate = scratch_path_for(path);
        match open_exclusive(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e.into()),
        }
    }
    Err(last
        .unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no scratch name free")
        })
        .into())
}

/// A scratch path in `path`'s directory, unique to this file and this write.
///
/// Uniqueness has to cover more than it looks. `with_extension("kicad_tmp")`
/// *replaces* the extension, so every file in a project collapsed to one
/// scratch path — `board.kicad_pcb`, `board.kicad_sch` and `board.kicad_pro`
/// all became `board.kicad_tmp`. Two overlapping writes then shared a scratch
/// file and could rename each other's half-written bytes over a user's board.
///
/// So the name is built from the full file name, and carries a process id and
/// a per-process counter: the file name separates a project's files, the pid
/// separates concurrent Copperpour processes, and the counter separates
/// concurrent writes within one process.
fn scratch_path_for(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    // Built as an OsString rather than through to_string_lossy: a file name is
    // arbitrary bytes on Unix and arbitrary UTF-16 on Windows, neither of which
    // is guaranteed to be valid Unicode, and lossy conversion would rewrite the
    // invalid parts to U+FFFD. Uniqueness does not depend on this — the pid and
    // counter carry that on their own, so two names that differ only in bytes
    // lossy conversion would flatten still get separate scratch files either
    // way — but a scratch file left by a killed process should be traceable to
    // the file it belonged to.
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| OsString::from("unnamed"));
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}.{n}.kicad_tmp", std::process::id()));

    let dir = parent_directory(path);
    dir.join(name)
}

/// Removes the scratch file on drop unless disarmed.
struct ScratchGuard(Option<PathBuf>);

impl ScratchGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            // Best effort by necessity: this runs while a write is already
            // failing, and a removal that fails too — a locked file, a
            // read-only directory — has no better outcome to report than the
            // error already on its way to the caller.
            let _ = std::fs::remove_file(path);
        }
    }
}

// ─── Balanced-Paren Block Finder ─────────────────────────────────────────────

/// Find the byte range of the balanced-paren S-expression block starting at
/// `start_offset` in `content`. Returns `(block_start, block_end)` where
/// `content[block_start..block_end]` is the complete `(...)` block.
///
/// Used to delete entire symbol/wire/label blocks.
pub fn find_balanced_block(content: &str, start_offset: usize) -> Option<(usize, usize)> {
    let bytes = content.as_bytes();
    let mut i = start_offset;

    // Skip to opening paren
    while i < bytes.len() && bytes[i] != b'(' {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }

    let block_start = i;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape_next = false;

    while i < bytes.len() {
        let b = bytes[i];
        if escape_next {
            escape_next = false;
        } else if in_string {
            if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((block_start, i + 1));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }

    None // Unbalanced
}

/// Find the byte range of a block plus any leading whitespace/newline,
/// so deletion leaves clean formatting.
pub fn find_block_with_leading_whitespace(
    content: &str,
    start_offset: usize,
) -> Option<(usize, usize)> {
    let (block_start, block_end) = find_balanced_block(content, start_offset)?;

    // Walk backwards from block_start to consume leading whitespace
    let bytes = content.as_bytes();
    let mut ws_start = block_start;
    while ws_start > 0 && (bytes[ws_start - 1] == b' ' || bytes[ws_start - 1] == b'\t') {
        ws_start -= 1;
    }
    // Also consume a preceding newline if present
    if ws_start > 0 && bytes[ws_start - 1] == b'\n' {
        ws_start -= 1;
        if ws_start > 0 && bytes[ws_start - 1] == b'\r' {
            ws_start -= 1;
        }
    }

    Some((ws_start, block_end))
}

/// Byte offsets of every `(tag …)` block opening in `content`, at any
/// indentation and nesting depth.
///
/// Matches whole tags only — `find_block_starts(c, "symbol")` will not match
/// `(symbol_instances` — and skips matches inside quoted strings, so a property
/// value like `"(label foo)"` is never mistaken for a block.
///
/// Prefer this over `rfind("\n  (tag")`: KiCAD's own writers indent with tabs
/// while this crate's writer uses two spaces, so a fixed-width literal silently
/// finds nothing in eeschema-saved files.
pub fn find_block_starts(content: &str, tag: &str) -> Vec<usize> {
    block_starts(content, tag).collect()
}

/// [`find_block_starts`] as an iterator, so that a caller that needs only the
/// first block stops reading there.
fn block_starts<'a>(content: &'a str, tag: &'a str) -> impl Iterator<Item = usize> + 'a {
    let bytes = content.as_bytes();
    let mut in_string = false;
    let mut escape_next = false;

    (0..bytes.len()).filter(move |&i| {
        let b = bytes[i];
        if escape_next {
            escape_next = false;
        } else if in_string {
            if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'(' && content[i + 1..].starts_with(tag) {
            // The tag must be followed by a delimiter, not more identifier
            // characters: `(symbol` must not match inside `(symbol_instances`.
            let after = bytes.get(i + 1 + tag.len()).copied();
            return matches!(
                after,
                None | Some(b' ')
                    | Some(b'\t')
                    | Some(b'\n')
                    | Some(b'\r')
                    | Some(b'(')
                    | Some(b')')
            );
        }
        false
    })
}

/// Byte range of the innermost `(tag …)` block enclosing `pos`.
///
/// Indentation-agnostic; returns `(block_start, block_end)` where
/// `content[block_start..block_end]` is the complete block.
pub fn find_enclosing_block(content: &str, tag: &str, pos: usize) -> Option<(usize, usize)> {
    find_block_starts(content, tag)
        .into_iter()
        .rev()
        .filter(|&start| start <= pos)
        .find_map(|start| find_balanced_block(content, start).filter(|&(_, end)| end > pos))
}

/// The head tag of a `(tag …)` block, without parsing it.
pub fn block_tag(block: &str) -> Option<&str> {
    let after_paren = block.strip_prefix('(')?;
    let end = after_paren
        .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .unwrap_or(after_paren.len());
    Some(&after_paren[..end])
}

/// Byte ranges of the direct child S-expression blocks of the first
/// `(parent_tag …)` block in `content`.
///
/// This is indentation-agnostic and string-aware. It is intended for KiCAD
/// root files where callers need to distinguish top-level schematic/board
/// items from nested library definitions or properties. An unbalanced parent
/// has no children.
///
/// The file is read once up to the parent's closing parenthesis, and each
/// child once more by [`find_balanced_block`] (#1479).
pub fn find_direct_child_blocks(content: &str, parent_tag: &str) -> Vec<(usize, usize)> {
    let Some(parent_start) = block_starts(content, parent_tag).next() else {
        return Vec::new();
    };

    let bytes = content.as_bytes();
    let mut out = Vec::new();
    let mut in_string = false;
    let mut escape_next = false;
    let mut i = parent_start + 1;

    while i < bytes.len() {
        let b = bytes[i];
        if escape_next {
            escape_next = false;
        } else if in_string {
            if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'(' => {
                    // A child that does not close leaves the parent open too.
                    let Some(range) = find_balanced_block(content, i) else {
                        return Vec::new();
                    };
                    out.push(range);
                    i = range.1;
                    continue;
                }
                b')' => return out,
                _ => {}
            }
        }
        i += 1;
    }
    Vec::new()
}

/// Byte ranges of the direct `(tag …)` children of the first `(parent_tag …)`
/// block in `content`.
///
/// A child counts when [`parse_sexp`](crate::parser::parse_sexp) reads it and
/// its head, an atom or a quoted string, is `tag`; a child the parser refuses
/// is left out. The head is read here without building the child's tree
/// (#1479). A child whose head matches is then checked for what the parser
/// might refuse ([`parses_as_scanned`]); such a child still goes through the
/// parser.
pub fn direct_children_with_tag(content: &str, parent_tag: &str, tag: &str) -> Vec<(usize, usize)> {
    find_direct_child_blocks(content, parent_tag)
        .into_iter()
        .filter(|&(start, end)| {
            let child = &content[start..end];
            head_is(child, tag)
                && (parses_as_scanned(child)
                    || crate::parser::parse_sexp(child)
                        .ok()
                        .is_some_and(|node| node.head() == Some(tag)))
        })
        .collect()
}

/// Whether the head of `list`, a balanced `(…)` block, is `tag`, read as the
/// parser reads it (`parser.rs`): after the `(` and any space, tab, CR or LF
/// (`multispace0`), either a quoted string, unescaped
/// (`parse_quoted_string`), or an atom, which runs up to whitespace, a
/// parenthesis or a quote (`parse_atom`). A list that starts with a list, or
/// with nothing, has no head.
fn head_is(list: &str, tag: &str) -> bool {
    let rest = list[1..].trim_start_matches([' ', '\t', '\r', '\n']);
    if let Some(quoted) = rest.strip_prefix('"') {
        let mut escaped = false;
        let close = quoted.bytes().position(|b| {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                return true;
            }
            false
        });
        let Some(close) = close else {
            return false;
        };
        let raw = &quoted[..close];
        return if raw.contains('\\') {
            crate::parser::unescape(raw) == tag
        } else {
            raw == tag
        };
    }
    let atom = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"'))
        .map_or(rest, |end| &rest[..end]);
    !atom.is_empty() && atom == tag
}

/// Whether [`parse_sexp`](crate::parser::parse_sexp) surely reads `list`, a
/// balanced `(…)` block, as the scanners here bracket it. Outside strings it
/// may hold only printable ASCII, space, tab, CR and LF: the parser skips just
/// those four between tokens (`multispace0`) and ends an atom at any other
/// whitespace too (`char::is_whitespace`), so a list with, say, a no-break
/// space between tokens fails to parse. Lists must also stay below
/// [`MAX_NESTING_DEPTH`](crate::parser::MAX_NESTING_DEPTH) levels. A list
/// that is not plain this way is not decided here.
fn parses_as_scanned(list: &str) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape_next = false;
    for &b in list.as_bytes() {
        if escape_next {
            escape_next = false;
        } else if in_string {
            match b {
                b'\\' => escape_next = true,
                b'"' => in_string = false,
                _ => {}
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'(' => {
                    depth += 1;
                    if depth >= crate::parser::MAX_NESTING_DEPTH {
                        return false;
                    }
                }
                b')' => depth = depth.saturating_sub(1),
                b' ' | b'\t' | b'\r' | b'\n' | b'!'..=b'~' => {}
                _ => return false,
            }
        }
    }
    true
}

/// Byte range of the direct child of `(parent_tag …)` that encloses `pos`.
///
/// Unlike walking backward to a fixed indentation pattern, this cannot fall
/// back to the root of a tab-indented file and accidentally select the entire
/// document for deletion.
pub fn find_enclosing_direct_child_block(
    content: &str,
    parent_tag: &str,
    pos: usize,
) -> Option<(usize, usize)> {
    find_direct_child_blocks(content, parent_tag)
        .into_iter()
        .find(|&(start, end)| start <= pos && end > pos)
}

// ─── Strings ──────────────────────────────────────────────────────────────────

/// `value` escaped for a quoted S-expression string: backslash, double quote,
/// newline, carriage return and tab.
pub fn escape_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// `value` as a quoted S-expression string, escaped by [`escape_string`].
pub fn quote_string(value: &str) -> String {
    format!("\"{}\"", escape_string(value))
}

// ─── UUID Generation ─────────────────────────────────────────────────────────

/// Generate a new KiCAD-compatible UUID string.
/// KiCAD 9+ requires UUIDs to be quoted in S-expressions: `(uuid "abc-123")`.
pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

// ─── Test Support ─────────────────────────────────────────────────────────────

/// Running a file-mode probe in a child process under a chosen umask.
///
/// A umask is process-global, so a test that set one would decide the modes of
/// every file its parallel neighbours write. A probe is an `#[ignore]`d test
/// that creates files in a directory the parent names; the parent inspects
/// them once the child has exited.
#[cfg(all(test, unix))]
pub(crate) mod mode_probe {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    /// Names the directory the probe writes into.
    const PROBE_DIRECTORY: &str = "COPPERPOUR_PROBE_DIR";

    /// Run `probe` under `umask`, and hand back the directory it wrote into.
    pub(crate) fn run_under_umask(probe: &str, umask: &str) -> tempfile::TempDir {
        let executable = std::env::current_exe().expect("test binary path");
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "umask {umask}; exec \"$0\" --exact --ignored {probe}"
            ))
            .arg(&executable)
            .env(PROBE_DIRECTORY, directory.path())
            // Keep any lock file a probe happens to need out of the
            // developer's own state directory.
            .env("COPPERPOUR_STATE_DIR", directory.path())
            .output()
            .expect("probe process runs");

        assert!(
            output.status.success(),
            "probe {probe} failed under umask {umask}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        directory
    }

    /// The directory the parent told this probe to write into.
    pub(crate) fn directory() -> PathBuf {
        std::env::var_os(PROBE_DIRECTORY)
            .map(PathBuf::from)
            .expect("a probe runs under run_under_umask")
    }

    /// Permission bits of `path`.
    pub(crate) fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("the probe created this file")
            .permissions()
            .mode()
            & 0o777
    }

    /// Assert that `what` is readable and writable by its owner and reachable
    /// by nobody else — together, exactly `0o600`.
    pub(crate) fn assert_owner_only(what: &str, mode: u32, umask: &str) {
        assert_eq!(
            mode & 0o600,
            0o600,
            "{what} must stay readable and writable by its owner under umask {umask}"
        );
        assert_eq!(
            mode & 0o177,
            0,
            "{what} must give no group or other access under umask {umask}"
        );
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_a_line_ending_only_when_every_break_uses_it() {
        assert_eq!(line_ending("(a\n\t(b)\n)\n"), Some("\n"));
        assert_eq!(line_ending("(a\r\n\t(b)\r\n)\r\n"), Some("\r\n"));
        assert_eq!(line_ending("(a)"), Some("\n"));
        assert_eq!(line_ending("\n(a\r\n)"), None);
        assert_eq!(line_ending("(a\r\n\t(b)\n)\r\n"), None);
        assert_eq!(as_written_into("(a\n)", "(x\r\n)"), "(a\r\n)");
        assert_eq!(as_written_into("(a\n)", "(x\r\n\n)"), "(a\n)");
        let edits = || vec![SexpEdit::insert(2, "\n\t(b)"), SexpEdit::delete(0, 1)];
        let replacements = |document| {
            edits_as_written_into(edits(), document)
                .into_iter()
                .map(|edit| edit.replacement)
                .collect::<Vec<_>>()
        };
        assert_eq!(replacements("(x\r\n)"), ["\r\n\t(b)", ""]);
        assert_eq!(replacements("(x\n)"), ["\n\t(b)", ""]);
        assert_eq!(replacements("(x\r\n\n)"), ["\n\t(b)", ""]);
        // A break inside a string is part of its value.
        assert_eq!(line_ending("(a \"x\ny\")\r\n"), Some("\r\n"));
        assert_eq!(line_ending("(a \"x\r\ny\")\n"), Some("\n"));
    }

    #[test]
    fn a_line_break_inside_a_string_is_kept() {
        assert_eq!(
            with_line_ending("(a \"x\ny\"\n\t(b \"\\\"\n\" c)\n)", "\r\n"),
            "(a \"x\ny\"\r\n\t(b \"\\\"\n\" c)\r\n)"
        );
        // An escaped backslash ends the escape; the string closes after it.
        assert_eq!(
            with_line_ending("(a \"x\\\\\"\n(b \"\r\n\"))", "\r\n"),
            "(a \"x\\\\\"\r\n(b \"\r\n\"))"
        );
        assert_eq!(
            with_line_ending("(a \"x\\\\\"\r\n(b))", "\n"),
            "(a \"x\\\\\"\n(b))"
        );
    }

    #[test]
    fn every_line_break_takes_the_files_line_ending() {
        let mixed = "\n\t(a\r\n\t\t(b \"x\\ny\")\n\t)\n";
        assert_eq!(
            with_line_ending(mixed, "\r\n"),
            "\r\n\t(a\r\n\t\t(b \"x\\ny\")\r\n\t)\r\n"
        );
        assert_eq!(
            with_line_ending(mixed, "\n"),
            "\n\t(a\n\t\t(b \"x\\ny\")\n\t)\n"
        );
        // A lone CR is not a line break, and text without one is unchanged.
        assert_eq!(with_line_ending("(a \r b)", "\r\n"), "(a \r b)");
        assert_eq!(with_line_ending("(a)", "\r\n"), "(a)");
        // Every CR before a break goes with it, so a second pass changes nothing.
        for eol in ["\n", "\r\n"] {
            let once = with_line_ending("(a\r\r\n\t(b)\r\n)", eol);
            assert_eq!(once, format!("(a{eol}\t(b){eol})"));
            assert_eq!(with_line_ending(&once, eol), once);
        }
    }

    #[test]
    fn a_file_is_removed_only_while_it_holds_what_was_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("R.kicad_mod");
        std::fs::write(&path, "(footprint \"R\")").unwrap();

        test_hooks::save_before_compare(&path, "(footprint \"R\" (layer \"F.Cu\"))");
        let error = remove_if_unchanged(&path, "(footprint \"R\")").unwrap_err();
        assert!(matches!(error, SexpError::Conflict { .. }), "{error:?}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "(footprint \"R\" (layer \"F.Cu\"))"
        );

        remove_if_unchanged(&path, "(footprint \"R\" (layer \"F.Cu\"))").unwrap();
        assert!(!path.exists());
        assert!(matches!(
            remove_if_unchanged(&path, "anything"),
            Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound
        ));
    }

    /// A directory sync that fails once the file is gone is a
    /// `ReadbackMismatch`, as after a replacement: the removal happened, but
    /// whether it is durable is not known.
    #[test]
    fn a_sync_failure_after_a_removal_is_a_readback_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("R.kicad_mod");
        std::fs::write(&path, "(footprint \"R\")").unwrap();
        // The production sync itself fails, not the test hook before it.
        FAIL_DIRECTORY_SYNC_AFTER.with(|remaining| remaining.set(Some(0)));
        let error = remove_if_unchanged(&path, "(footprint \"R\")").unwrap_err();
        assert!(
            matches!(&error, SexpError::ReadbackMismatch { path: reported } if *reported == path),
            "{error:?}"
        );
        assert!(!path.exists());
    }

    /// A folder lock is granted to one holder at a time, and again on drop.
    #[test]
    fn a_folder_lock_waits_for_its_holder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Library.pretty");
        std::fs::create_dir(&folder).unwrap();
        let held = lock_folder_exclusive(&folder).unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        let waiting = folder.clone();
        let other = std::thread::spawn(move || {
            let _lock = lock_folder_exclusive(&waiting).unwrap();
            sent.send(()).unwrap();
        });
        assert!(
            received
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "a second holder was let in"
        );
        drop(held);
        assert!(
            received
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok()
        );
        other.join().unwrap();
    }

    /// A write that resolves its document's owners reads that document while
    /// holding its exclusive lock (#428); a shared lock there never returns.
    #[test]
    fn the_thread_holding_a_document_lock_can_still_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("root.kicad_sch");
        std::fs::write(&path, "(kicad_sch)").unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        let reader = path.clone();
        std::thread::spawn(move || {
            let _held = lock_document_exclusive(&reader).unwrap();
            sent.send(read_consistent(&reader).unwrap()).unwrap();
        });
        let read = received.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(read.as_deref(), Ok("(kicad_sch)"));
        // Released on drop: another thread's shared read is granted again.
        assert_eq!(read_consistent(&path).unwrap(), "(kicad_sch)");
    }

    #[test]
    fn apply_edits_reverse_order() {
        let content = "hello world".to_string();
        let edits = vec![
            SexpEdit::insert(5, " beautiful"),
            SexpEdit::replace(0, 5, "goodbye"),
        ];
        let result = apply_edits(content, edits);
        assert_eq!(result, "goodbye beautiful world");
    }

    /// `apply_edits` as it was before #1480, kept to check the new one
    /// against: it must give the same text, or the same panic, for any edits.
    fn apply_edits_before_1480(mut content: String, mut edits: Vec<SexpEdit>) -> String {
        // Sort by start offset descending
        edits.sort_by_key(|e| std::cmp::Reverse(e.start));

        for edit in edits {
            assert!(edit.start <= edit.end, "Edit start > end");
            assert!(edit.end <= content.len(), "Edit end out of bounds");
            content.replace_range(edit.start..edit.end, &edit.replacement);
        }

        content
    }

    /// The text `apply` returns, or its panic message.
    fn outcome(apply: impl FnOnce() -> String) -> Result<String, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(apply)).map_err(|panic| {
            panic
                .downcast_ref::<&str>()
                .map(|message| (*message).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default()
        })
    }

    /// Asserts that `apply_edits` gives what the loop before #1480 gives.
    fn assert_as_before(content: &str, edits: &[SexpEdit]) -> Result<String, String> {
        let now = outcome(|| apply_edits(content.to_owned(), edits.to_vec()));
        let before = outcome(|| apply_edits_before_1480(content.to_owned(), edits.to_vec()));
        assert_eq!(now, before, "edits {edits:?}");
        now
    }

    fn sorted(edits: &[SexpEdit]) -> Vec<SexpEdit> {
        let mut edits = edits.to_vec();
        edits.sort_by_key(|e| std::cmp::Reverse(e.start));
        edits
    }

    #[test]
    fn insertions_at_one_offset_come_out_last_first() {
        let edits = [SexpEdit::insert(3, "A"), SexpEdit::insert(3, "B")];
        assert!(applies_in_one_pass("0123456789", &sorted(&edits)));
        assert_eq!(
            assert_as_before("0123456789", &edits).unwrap(),
            "012BA3456789"
        );

        let edits = [SexpEdit::replace(3, 5, "R"), SexpEdit::insert(3, "I")];
        assert!(applies_in_one_pass("0123456789", &sorted(&edits)));
        assert_eq!(
            assert_as_before("0123456789", &edits).unwrap(),
            "012IR56789"
        );

        let edits = [SexpEdit::insert(5, "I"), SexpEdit::replace(3, 5, "R")];
        assert!(applies_in_one_pass("0123456789", &sorted(&edits)));
        assert_eq!(
            assert_as_before("0123456789", &edits).unwrap(),
            "012RI56789"
        );
    }

    #[test]
    fn disjoint_edits_are_spliced_into_a_new_string() {
        // The only outward sign of the path taken: the loop shrinks the
        // text in its own buffer, the pass allocates the final length.
        let content = String::from("0123456789");
        let capacity = content.capacity();
        let edits = vec![SexpEdit::delete(1, 2), SexpEdit::delete(5, 6)];
        let spliced = apply_edits(content, edits);
        assert_eq!(spliced, "02346789");
        assert!(spliced.capacity() < capacity);
    }

    #[test]
    fn overlapping_edits_are_applied_one_by_one() {
        // The replacement's `end` counts in the text the insertion changed.
        let edits = [SexpEdit::insert(3, "I"), SexpEdit::replace(3, 5, "R")];
        assert!(!applies_in_one_pass("0123456789", &sorted(&edits)));
        assert_eq!(
            assert_as_before("0123456789", &edits).unwrap(),
            "012R456789"
        );

        let edits = [SexpEdit::replace(2, 6, "x"), SexpEdit::delete(4, 8)];
        assert!(!applies_in_one_pass("0123456789", &sorted(&edits)));
        assert_eq!(assert_as_before("0123456789", &edits).unwrap(), "01x");
    }

    #[test]
    fn edits_outside_the_text_panic_as_before() {
        let text = "a\u{b5}b0123";
        for edits in [
            vec![SexpEdit::insert(1, "x"), SexpEdit::replace(6, 4, "y")],
            vec![SexpEdit::insert(1, "x"), SexpEdit::insert(9, "y")],
            vec![SexpEdit::insert(0, "x"), SexpEdit::replace(2, 3, "y")],
            vec![SexpEdit::insert(0, "x"), SexpEdit::insert(2, "y")],
            vec![SexpEdit::insert(4, "x"), SexpEdit::replace(0, 2, "y")],
            vec![SexpEdit::insert(0, "x"), SexpEdit::replace(5, 9, "y")],
            // Deleting the end first makes the later edit fall outside.
            vec![SexpEdit::delete(3, 7), SexpEdit::replace(1, 5, "y")],
        ] {
            assert!(assert_as_before(text, &edits).is_err(), "edits {edits:?}");
        }
    }

    /// A small deterministic generator, so a failure names its seed.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % bound.max(1) as u64) as usize
        }
    }

    /// Edits at character boundaries of `content`: replacements, deletions and
    /// insertions, some at the same offset, some where another edit ends, and
    /// with `overlap` one edit that reaches into the next. In random order.
    fn generated_edits(content: &str, count: usize, overlap: bool, rng: &mut Lcg) -> Vec<SexpEdit> {
        const TEXTS: [&str; 5] = ["", " ", "(at 1 2)", "\u{b5}\u{20ac}", "\r\n  (x)"];
        let mut offsets: Vec<usize> = (0..count * 2)
            .map(|_| {
                let mut offset = rng.below(content.len() + 1);
                while !content.is_char_boundary(offset) {
                    offset -= 1;
                }
                offset
            })
            .collect();
        offsets.sort_unstable();
        let mut edits = Vec::new();
        for pair in offsets.chunks(2) {
            let (start, end) = (pair[0], pair[1]);
            let text = TEXTS[rng.below(TEXTS.len())];
            edits.push(match rng.below(6) {
                0 => SexpEdit::insert(start, text),
                1 => SexpEdit::delete(start, end),
                2 => SexpEdit::insert(end, text),
                _ => SexpEdit::replace(start, end, text),
            });
            match rng.below(4) {
                0 => edits.push(SexpEdit::insert(start, TEXTS[rng.below(TEXTS.len())])),
                1 => edits.push(SexpEdit::insert(end, "adjacent")),
                _ => {}
            }
        }
        if overlap {
            // The same deletion twice: the second one removes the text after
            // the first.
            let mut start = rng.below(content.len());
            while !content.is_char_boundary(start) {
                start -= 1;
            }
            let end = start + content[start..].chars().next().map_or(0, char::len_utf8);
            edits.push(SexpEdit::delete(start, end));
            edits.push(SexpEdit::delete(start, end));
        }
        for at in (1..edits.len()).rev() {
            edits.swap(at, rng.below(at + 1));
        }
        if !overlap {
            // An insertion listed before a replacement at its offset would
            // land inside the replaced text (see the test above).
            edits.sort_by_key(|e| e.start == e.end);
        }
        edits
    }

    #[test]
    fn generated_edits_on_kicad_files_match_the_loop_before_1480() {
        let files = [
            include_str!("../tests/fixtures/pic_programmer.kicad_pcb"),
            include_str!("../tests/fixtures/board_bounds/bounds_annotation_layers.kicad_pcb"),
            include_str!("../tests/fixtures/variants/ecc83-pp.kicad_sch"),
        ];
        for (file, content) in files.iter().enumerate() {
            for seed in 0..40 {
                let mut rng = Lcg(seed * 3 + file as u64);
                let count = [1, 2, 5, 40, 300][seed as usize % 5];
                let overlap = seed % 4 == 3;
                let edits = generated_edits(content, count, overlap, &mut rng);
                let result = assert_as_before(content, &edits);
                let accepted = applies_in_one_pass(content, &sorted(&edits));
                assert_eq!(accepted, !overlap, "seed {seed}");
                if !overlap {
                    assert!(result.is_ok(), "seed {seed}: {result:?}");
                }
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn any_edits_give_what_the_loop_before_1480_gives(
            content in "[ab()\u{b5}\u{20ac}\n]{0,24}",
            edits in proptest::collection::vec((0usize..40, 0usize..40, "[xy\u{b5}]{0,3}"), 0..6),
        ) {
            let edits: Vec<SexpEdit> = edits
                .into_iter()
                .map(|(start, end, text)| SexpEdit::replace(start, end, text))
                .collect();
            let _ = assert_as_before(&content, &edits);
        }

        #[test]
        fn disjoint_edits_take_one_pass_and_give_what_the_loop_before_1480_gives(
            content in "[ab()\u{b5}\u{20ac}\n]{0,24}",
            picks in proptest::collection::vec(
                (0usize..64, 0usize..64, "[xy\u{b5}]{0,3}", 0usize..64),
                2..8,
            ),
        ) {
            let boundaries: Vec<usize> = content
                .char_indices()
                .map(|(at, _)| at)
                .chain([content.len()])
                .collect();
            let mut offsets: Vec<usize> = picks
                .iter()
                .flat_map(|(a, b, ..)| [boundaries[a % boundaries.len()], boundaries[b % boundaries.len()]])
                .collect();
            offsets.sort_unstable();
            let mut listed: Vec<(usize, SexpEdit)> = picks
                .iter()
                .zip(offsets.chunks(2))
                .map(|((_, _, text, order), span)| (*order, SexpEdit::replace(span[0], span[1], text.clone())))
                .collect();
            listed.sort_by_key(|(order, _)| *order);
            let mut edits: Vec<SexpEdit> = listed.into_iter().map(|(_, edit)| edit).collect();
            // Spans before insertions at their offset, as in `generated_edits`.
            edits.sort_by_key(|e| e.start == e.end);
            proptest::prop_assert!(applies_in_one_pass(&content, &sorted(&edits)));
            proptest::prop_assert!(assert_as_before(&content, &edits).is_ok());
        }
    }

    /// Times `apply_edits` against the loop before #1480 on the file named by
    /// `COPPERPOUR_APPLY_EDITS_BENCH`, with single-space insertions spread
    /// evenly through it, and prints one Markdown table row per edit count:
    ///
    /// ```text
    /// COPPERPOUR_APPLY_EDITS_BENCH=<file> cargo test -p copperpour-sexp --release --lib \
    ///     apply_edits_timing -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "timing: set COPPERPOUR_APPLY_EDITS_BENCH to a file and build with --release"]
    fn apply_edits_timing() {
        let Some(path) = std::env::var("COPPERPOUR_APPLY_EDITS_BENCH")
            .ok()
            .filter(|path| !path.is_empty())
        else {
            eprintln!("apply_edits_timing: set COPPERPOUR_APPLY_EDITS_BENCH to a file");
            return;
        };
        if cfg!(debug_assertions) {
            eprintln!("apply_edits_timing: this is a debug build; time with --release");
        }
        let content = std::fs::read_to_string(&path).unwrap();
        // The fastest of five runs, or of fewer when one takes over a second.
        let time = |apply: &dyn Fn(String, Vec<SexpEdit>) -> String, edits: &[SexpEdit]| {
            let mut best = std::time::Duration::MAX;
            let mut result = String::new();
            for _ in 0..5 {
                let (input, edits) = (content.clone(), edits.to_vec());
                let started = std::time::Instant::now();
                let output = apply(input, edits);
                best = best.min(started.elapsed());
                result = output;
                if best.as_secs() >= 1 {
                    break;
                }
            }
            (best, result)
        };
        println!(
            "| `{path}` ({} bytes) | edits | before | after |",
            content.len()
        );
        println!("|---|---|---|---|");
        for count in [1, 10, 100, 1000, 5000] {
            let edits: Vec<SexpEdit> = (1..=count)
                .map(|at| {
                    let mut offset = at * content.len() / (count + 1);
                    while !content.is_char_boundary(offset) {
                        offset -= 1;
                    }
                    SexpEdit::insert(offset, " ")
                })
                .collect();
            let (before, expected) = time(&apply_edits_before_1480, &edits);
            let (after, result) = time(&apply_edits, &edits);
            assert!(result == expected, "{count} edits: the output differs");
            println!("| | {count} | {before:.1?} | {after:.1?} |");
        }
    }

    #[test]
    fn find_balanced_block_simple() {
        let content = "  (wire (start 1 2) (end 3 4))  ";
        let (s, e) = find_balanced_block(content, 0).unwrap();
        assert_eq!(&content[s..e], "(wire (start 1 2) (end 3 4))");
    }

    #[test]
    fn find_balanced_block_nested() {
        let content = r#"(symbol "U1" (at 10 20 0) (property "Value" "STM32"))"#;
        let (s, e) = find_balanced_block(content, 0).unwrap();
        assert_eq!(&content[s..e], content);
    }

    #[test]
    fn find_balanced_block_quoted_paren() {
        // Parens inside strings must not affect depth count
        let content = r#"(text "hello (world)") "#;
        let (s, e) = find_balanced_block(content, 0).unwrap();
        assert_eq!(&content[s..e], r#"(text "hello (world)")"#);
    }
}

#[cfg(test)]
mod block_start_tests {
    use super::*;

    /// The two indentation styles a .kicad_sch can arrive in: eeschema saves
    /// with tabs, this crate's writer emits two spaces.
    const TABS: &str = "(kicad_sch\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(property \"Reference\" \"R1\")\n\t)\n)";
    const SPACES: &str = "(kicad_sch\n  (symbol\n    (lib_id \"Device:R\")\n    (property \"Reference\" \"R1\")\n  )\n)";

    #[test]
    fn finds_block_starts_at_any_indentation() {
        for (label, content) in [("tabs", TABS), ("spaces", SPACES)] {
            let starts = find_block_starts(content, "symbol");
            assert_eq!(starts.len(), 1, "{label}");
            assert!(content[starts[0]..].starts_with("(symbol"), "{label}");
        }
    }

    #[test]
    fn tag_match_requires_a_delimiter() {
        // `(symbol` must not match inside `(symbol_instances`.
        let content = "(root (symbol_instances (path \"/\")) (symbol (lib_id \"x\")))";
        let starts = find_block_starts(content, "symbol");
        assert_eq!(starts.len(), 1);
        assert!(content[starts[0]..].starts_with("(symbol (lib_id"));
    }

    #[test]
    fn matches_inside_quoted_strings_are_ignored() {
        let content = "(root (property \"Note\" \"see (symbol foo)\") (symbol (lib_id \"x\")))";
        let starts = find_block_starts(content, "symbol");
        assert_eq!(starts.len(), 1, "the quoted '(symbol' is data, not a block");
        assert!(content[starts[0]..].starts_with("(symbol (lib_id"));
    }

    #[test]
    fn enclosing_block_is_the_innermost_match() {
        let content =
            "(kicad_sch (lib_symbols (symbol \"Device:R\" (symbol \"R_1_1\" (pin HERE)))))";
        let pos = content.find("HERE").unwrap();
        let (start, end) = find_enclosing_block(content, "symbol", pos).unwrap();
        assert!(
            content[start..end].starts_with("(symbol \"R_1_1\""),
            "expected the innermost enclosing symbol, got {}",
            &content[start..start + 20]
        );
        assert!(end > pos);
    }

    #[test]
    fn enclosing_block_spans_the_whole_block_from_tab_indented_input() {
        let pos = TABS.find("\"R1\"").unwrap();
        let (start, end) = find_enclosing_block(TABS, "symbol", pos).unwrap();
        assert!(TABS[start..end].starts_with("(symbol"));
        assert!(TABS[start..end].contains("(lib_id \"Device:R\")"));
        assert!(TABS[start..end].ends_with(')'));
    }

    #[test]
    fn no_enclosing_block_when_position_is_outside() {
        // Position before any symbol block.
        assert!(find_enclosing_block(TABS, "symbol", 2).is_none());
        // Tag that isn't present at all.
        let pos = TABS.find("\"R1\"").unwrap();
        assert!(find_enclosing_block(TABS, "wire", pos).is_none());
    }

    #[test]
    fn direct_children_ignore_indentation_and_nested_blocks() {
        for (label, indent, child_indent) in [("tabs", "\t", "\t\t"), ("spaces", "  ", "    ")] {
            let content = format!(
                "(kicad_sch\n{indent}(uuid \"root\")\n{indent}(lib_symbols\n{child_indent}(symbol \"Nested\" (uuid \"nested\"))\n{indent})\n{indent}(wire\n{child_indent}(pts (xy 0 0) (xy 1 0))\n{child_indent}(uuid \"wire\")\n{indent})\n)"
            );
            let blocks = find_direct_child_blocks(&content, "kicad_sch");
            assert_eq!(blocks.len(), 3, "{label}");
            assert!(
                blocks
                    .iter()
                    .any(|&(start, end)| content[start..end].starts_with("(wire")),
                "{label}"
            );
            assert!(
                !blocks
                    .iter()
                    .any(|&(start, end)| content[start..end].starts_with("(symbol")),
                "{label}: nested symbol must not be returned as a root child"
            );
        }
    }

    #[test]
    fn enclosing_direct_child_selects_wire_not_root_or_neighbor() {
        let content = "(kicad_sch\n\t(uuid \"root\")\n\t(wire\n\t\t(pts (xy 0 0) (xy 1 0))\n\t\t(uuid \"target\")\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)";
        let pos = content.find("\"target\"").unwrap();
        let (start, end) = find_enclosing_direct_child_block(content, "kicad_sch", pos).unwrap();
        assert!(content[start..end].starts_with("(wire"));
        assert!(!content[start..end].contains("sheet_instances"));
    }
}

#[cfg(test)]
mod direct_children_tests {
    use super::*;

    /// `find_block_starts` as it was before #1479, kept to check the new one
    /// against.
    fn find_block_starts_before_1479(content: &str, tag: &str) -> Vec<usize> {
        let bytes = content.as_bytes();
        let mut out = Vec::new();
        let mut in_string = false;
        let mut escape_next = false;

        for i in 0..bytes.len() {
            let b = bytes[i];
            if escape_next {
                escape_next = false;
            } else if in_string {
                if b == b'\\' {
                    escape_next = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else if b == b'"' {
                in_string = true;
            } else if b == b'(' && content[i + 1..].starts_with(tag) {
                let after = bytes.get(i + 1 + tag.len()).copied();
                let delimited = matches!(
                    after,
                    None | Some(b' ')
                        | Some(b'\t')
                        | Some(b'\n')
                        | Some(b'\r')
                        | Some(b'(')
                        | Some(b')')
                );
                if delimited {
                    out.push(i);
                }
            }
        }
        out
    }

    /// `find_direct_child_blocks` as it was before #1479, kept to check the
    /// new one against.
    fn find_direct_child_blocks_before_1479(
        content: &str,
        parent_tag: &str,
    ) -> Vec<(usize, usize)> {
        let Some(parent_start) = find_block_starts_before_1479(content, parent_tag)
            .into_iter()
            .next()
        else {
            return Vec::new();
        };
        let Some((_, parent_end)) = find_balanced_block(content, parent_start) else {
            return Vec::new();
        };

        let bytes = content.as_bytes();
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escape_next = false;
        let mut i = parent_start;

        while i < parent_end {
            let b = bytes[i];
            if escape_next {
                escape_next = false;
            } else if in_string {
                if b == b'\\' {
                    escape_next = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else {
                match b {
                    b'"' => in_string = true,
                    b'(' if depth == 1 => {
                        let Some(range) = find_balanced_block(content, i) else {
                            break;
                        };
                        out.push(range);
                        i = range.1;
                        continue;
                    }
                    b'(' => depth += 1,
                    b')' => {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        out
    }

    /// `direct_children_with_tag` as it was before #1479: it parsed every
    /// child to read its head.
    fn direct_children_with_tag_before_1479(
        content: &str,
        parent_tag: &str,
        tag: &str,
    ) -> Vec<(usize, usize)> {
        find_direct_child_blocks_before_1479(content, parent_tag)
            .into_iter()
            .filter(|&(start, end)| {
                crate::parser::parse_sexp(&content[start..end])
                    .ok()
                    .is_some_and(|node| node.head() == Some(tag))
            })
            .collect()
    }

    /// Asserts that both functions give what they gave before #1479, and
    /// returns how many children have the tag.
    fn assert_as_before(content: &str, parent_tag: &str, tag: &str) -> usize {
        assert_eq!(
            find_block_starts(content, parent_tag),
            find_block_starts_before_1479(content, parent_tag),
            "{parent_tag:?} in {content:?}"
        );
        assert_eq!(
            find_direct_child_blocks(content, parent_tag),
            find_direct_child_blocks_before_1479(content, parent_tag),
            "children of {parent_tag:?} in {content:?}"
        );
        let now = direct_children_with_tag(content, parent_tag, tag);
        assert_eq!(
            now,
            direct_children_with_tag_before_1479(content, parent_tag, tag),
            "{tag:?} children of {parent_tag:?} in {content:?}"
        );
        now.len()
    }

    /// `depth` lists, one inside the other, around `inner`.
    fn nested(depth: usize, inner: &str) -> String {
        format!("{}{inner}{}", "(x ".repeat(depth), ")".repeat(depth))
    }

    #[test]
    fn heads_are_read_as_the_parser_reads_them() {
        let cases: &[(&str, &str, usize)] = &[
            // Quoted heads count, and whitespace after the parenthesis.
            (
                "(r (at 1) (\"at\" 2) ( at 3) (at\t4) (\r\nat 5) (at))",
                "at",
                6,
            ),
            ("(r (at\"x\") (at(x)) (at)(at 1))", "at", 4),
            // An atom ends at whitespace, a parenthesis or a quote, not before.
            ("(r (atx 1) (a t) (\"at \" 1))", "at", 0),
            // Escapes in a quoted head are read; an unknown one is kept.
            ("(r (\"a\\\"t\" 1) (\"a\\\\t\" 2))", "a\"t", 1),
            ("(r (\"a\\\"t\" 1) (\"a\\\\t\" 2))", "a\\t", 1),
            ("(r (\"a\\qt\" 1))", "a\\qt", 1),
            ("(r (\"a\\nt\" 1))", "a\nt", 1),
            // An empty quoted head is the empty tag; an empty list or a list
            // head is no head at all.
            ("(r (\"\" 1) () (() 1) ( ))", "", 1),
            ("(r (\"\" 1) () (() 1) ( ))", "x", 0),
            // A tag that is no atom never matches an atom head.
            ("(r (a b) (\"a b\"))", "a b", 1),
        ];
        for &(content, tag, count) in cases {
            assert_eq!(
                assert_as_before(content, "r", tag),
                count,
                "{tag:?} in {content:?}"
            );
        }
    }

    #[test]
    fn a_child_the_parser_refuses_stays_out() {
        let cases: &[(&str, usize)] = &[
            // A no-break space or another non-ASCII space between tokens: the
            // parser fails; inside a string it is data.
            (
                "(r (at 1\u{a0}2) (at \"1\u{a0}2\") (at\u{a0}1) (\u{a0}at 1) (at 1\u{3000}) (at \"x\" 1\u{a0}2) (at \"\\\"\" 1\u{a0}2))",
                1,
            ),
            // Vertical tab and form feed are whitespace that the parser does
            // not skip between tokens.
            ("(r (at 1\u{b}2) (at 1\u{c}2) (at \"\u{b}\u{c}\"))", 1),
            // Non-ASCII atoms and control characters that are no whitespace
            // parse; they are only not decided by the scan.
            ("(r (at \u{b5}) (at a\u{1f}b) (at \u{7f}) (at\u{b5} 1))", 3),
        ];
        for &(content, count) in cases {
            assert_eq!(assert_as_before(content, "r", "at"), count, "{content:?}");
        }
        assert_eq!(assert_as_before("(r (at\u{b5} 1))", "r", "at\u{b5}"), 1);
    }

    #[test]
    fn a_child_nested_past_the_parsers_limit_stays_out() {
        let limit = crate::parser::MAX_NESTING_DEPTH;
        // The child is the first level of its own parse.
        for (levels, count) in [(limit - 2, 1), (limit - 1, 1), (limit, 1), (limit + 1, 0)] {
            let content = format!("(r (at {}) (at 1))", nested(levels - 1, "end"));
            assert_eq!(
                assert_as_before(&content, "r", "at"),
                count + 1,
                "{levels} levels"
            );
        }
    }

    #[test]
    fn strings_parents_and_nesting_are_scanned_as_before() {
        let cases: &[(&str, &str, usize)] = &[
            // Parentheses and tags inside strings, escaped quotes, a child
            // inside a child with the same tag.
            (
                "(r (p \"x (at 1)\" (at 2)) (at \"\\\" (at\" 3) (at (at 4)) \"(at 5)\")",
                "at",
                2,
            ),
            // Only the first parent counts; a parent inside a string does not.
            ("(r (at 1)) (r (at 2) (at 3))", "at", 1),
            ("(q \"(r (at 1))\") (r(at 2)(at 3))", "at", 2),
            ("(r_x (at 1)) (r (at 2))", "at", 1),
            // An unbalanced parent or child gives nothing, as does no parent.
            ("(r (at 1)", "at", 0),
            ("(r (at 1) (at \"2)))", "at", 0),
            ("(r (at 1) (at 2)", "at", 0),
            ("(q (at 1))", "at", 0),
            ("", "at", 0),
            ("(r)", "at", 0),
            // Text after the parent's end is not read.
            ("(r (at 1)) (at 2) )", "at", 1),
        ];
        for &(content, tag, count) in cases {
            assert_eq!(assert_as_before(content, "r", tag), count, "{content:?}");
        }
    }

    /// The `.kicad_pcb` and `.kicad_sch` fixtures of this crate that KiCad
    /// wrote: those whose header names `eeschema` or `pcbnew` as generator,
    /// less `variants/ecc83-pp.kicad_sch`, whose variant clause was typed by
    /// hand into KiCad's file (`variants/README.md`). A test about KiCad's
    /// serialization must read KiCad's bytes, so a file another writer made
    /// (`placement_fixture.kicad_sch`) stays out too.
    fn kicad_fixtures() -> Vec<(std::path::PathBuf, String)> {
        let mut pending =
            vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")];
        let mut files = Vec::new();
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("kicad_pcb" | "kicad_sch")
                ) {
                    let content = std::fs::read_to_string(&path).unwrap();
                    let generator = content
                        .find("(generator ")
                        .map(|at| &content[at..])
                        .and_then(|rest| rest.split_once(')'))
                        .map(|(head, _)| head);
                    let edited_by_hand = path.ends_with("variants/ecc83-pp.kicad_sch");
                    if matches!(
                        generator,
                        Some("(generator \"eeschema\"" | "(generator \"pcbnew\"")
                    ) && !edited_by_hand
                    {
                        files.push((path, content));
                    }
                }
            }
        }
        files.sort();
        assert!(files.len() >= 30, "{} fixtures", files.len());
        files
    }

    /// The tag of the first list in `content`.
    fn root_tag(content: &str) -> &str {
        let rest = &content[content.find('(').unwrap() + 1..];
        &rest[..rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap()]
    }

    /// Every tag that opens a list in `content`.
    fn list_tags(content: &str) -> std::collections::BTreeSet<&str> {
        content
            .match_indices('(')
            .filter_map(|(at, _)| {
                let rest = &content[at + 1..];
                let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
                (end > 0).then(|| &rest[..end])
            })
            .collect()
    }

    #[test]
    fn kicad_files_give_what_the_parse_before_1479_gives() {
        let mut matched = 0;
        for (path, content) in kicad_fixtures() {
            for parent in list_tags(&content) {
                let children = find_direct_child_blocks_before_1479(&content, parent);
                let mut tags: std::collections::BTreeSet<String> = children
                    .iter()
                    .filter_map(|&(start, end)| {
                        crate::parser::parse_sexp(&content[start..end])
                            .ok()?
                            .head()
                            .map(str::to_owned)
                    })
                    .collect();
                tags.extend(["".to_owned(), "no_such_tag".to_owned()]);
                for tag in &tags {
                    let count = assert_as_before(&content, parent, tag);
                    assert!(
                        tag.is_empty() || tag == "no_such_tag" || count > 0,
                        "{}: no {tag:?} in {parent:?}",
                        path.display()
                    );
                    matched += count;
                }
            }
        }
        assert!(matched > 5_000, "{matched}");
    }

    /// KiCad's own files never need the parser: every direct child of every
    /// fixture's root is plain enough for the scan alone.
    #[test]
    fn kicad_files_take_the_scan_alone() {
        for (path, content) in kicad_fixtures() {
            let root = root_tag(&content);
            let children = find_direct_child_blocks(&content, root);
            assert!(children.len() > 3, "{}", path.display());
            for (start, end) in children {
                assert!(
                    parses_as_scanned(&content[start..end]),
                    "{}: {}",
                    path.display(),
                    &content[start..(start + 80).min(end)]
                );
            }
        }
    }

    /// The children of a generated `(r …)` and a tag to look for. Each child
    /// is a list whose head is an atom, a quoted string or a list, and whose
    /// items are atoms, strings and lists. One child in eight also holds a
    /// byte the parser treats specially, which may leave it or the parent
    /// unbalanced.
    fn generated_case() -> impl proptest::strategy::Strategy<Value = (Vec<String>, &'static str)> {
        use proptest::prelude::*;
        use proptest::string::string_regex;
        let leaf = string_regex("[ar]{1,2}|\"[ar() ]{0,3}\"|\"a\\\\\"r\"").unwrap();
        let odd =
            string_regex("[ \t\n\u{b}\u{a0}\u{b5}()\"\\\\]|\"[ar\\\\\"\u{a0}]{0,3}\"").unwrap();
        let item = leaf.prop_recursive(3, 24, 4, |inner| {
            (proptest::collection::vec(inner, 0..4), "[ \n]{0,2}")
                .prop_map(|(items, gap)| format!("({gap}{})", items.join(" ")))
        });
        let head = prop_oneof![
            4 => string_regex("a|r|ar").unwrap(),
            2 => string_regex("\"(a|r|ar)\"").unwrap(),
            1 => string_regex("\"a\\\\\"r\"|\"\"|\\(a\\)").unwrap(),
        ];
        let child = (
            head,
            "[ \n]{0,1}",
            proptest::collection::vec(item, 0..4),
            proptest::option::weighted(0.125, (odd, 0usize..5)),
        )
            .prop_map(|(head, gap, mut items, odd)| {
                if let Some((odd, at)) = odd {
                    items.insert(at.min(items.len()), odd);
                }
                format!("({gap}{head} {})", items.join(" "))
            });
        (
            proptest::collection::vec(child, 1..6),
            prop_oneof![
                3 => proptest::sample::select(vec!["a", "r", "ar"]),
                1 => proptest::sample::select(vec!["a\"r", ""]),
            ],
        )
    }

    /// The generated cases reach the head scan: many of them (107 of 256
    /// when written) have a child with the tag.
    #[test]
    fn generated_cases_mostly_find_the_tag() {
        use proptest::strategy::{Strategy, ValueTree};
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        let strategy = generated_case();
        let found = (0..256)
            .filter(|_| {
                let (children, tag) = strategy.new_tree(&mut runner).unwrap().current();
                let content = format!("(r {})", children.join(" "));
                !direct_children_with_tag(&content, "r", tag).is_empty()
            })
            .count();
        assert!(found >= 80, "{found} of 256");
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(1024))]
        #[test]
        fn any_text_gives_what_the_parse_before_1479_gives((children, tag) in generated_case()) {
            let content = format!("(r {})", children.join(" "));
            assert_as_before(&content, "r", tag);
        }
    }

    /// Times both functions against their copies from before #1479 on the
    /// file named by `COPPERPOUR_DIRECT_CHILDREN_BENCH`, for its root's
    /// `footprint` children (a `.kicad_pcb`) or `symbol` children (a
    /// `.kicad_sch`), or `COPPERPOUR_DIRECT_CHILDREN_TAG`'s, and prints
    /// Markdown table rows:
    ///
    /// ```text
    /// COPPERPOUR_DIRECT_CHILDREN_BENCH=<file> cargo test -p copperpour-sexp --release --lib \
    ///     direct_children_timing -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "timing: set COPPERPOUR_DIRECT_CHILDREN_BENCH to a file and build with --release"]
    fn direct_children_timing() {
        let Some(path) = std::env::var("COPPERPOUR_DIRECT_CHILDREN_BENCH")
            .ok()
            .filter(|path| !path.is_empty())
        else {
            eprintln!("direct_children_timing: set COPPERPOUR_DIRECT_CHILDREN_BENCH to a file");
            return;
        };
        if cfg!(debug_assertions) {
            eprintln!("direct_children_timing: this is a debug build; time with --release");
        }
        let content = std::fs::read_to_string(&path).unwrap();
        let root = root_tag(&content);
        let tag = std::env::var("COPPERPOUR_DIRECT_CHILDREN_TAG")
            .ok()
            .filter(|tag| !tag.is_empty())
            .unwrap_or_else(|| {
                if root == "kicad_sch" {
                    "symbol"
                } else {
                    "footprint"
                }
                .to_owned()
            });
        // The fastest of five runs, or of fewer when one takes over a second.
        let time = |run: &dyn Fn() -> Vec<(usize, usize)>| {
            let mut best = std::time::Duration::MAX;
            let mut result = Vec::new();
            for _ in 0..5 {
                let started = std::time::Instant::now();
                let output = run();
                best = best.min(started.elapsed());
                result = output;
                if best.as_secs() >= 1 {
                    break;
                }
            }
            (best, result)
        };
        println!(
            "| `{path}` ({} bytes) | call | blocks | before | after |",
            content.len()
        );
        println!("|---|---|---|---|---|");
        let (before, expected) = time(&|| find_direct_child_blocks_before_1479(&content, root));
        let (after, result) = time(&|| find_direct_child_blocks(&content, root));
        assert!(
            result == expected,
            "find_direct_child_blocks: the output differs"
        );
        println!(
            "| | `find_direct_child_blocks` `{root}` | {} | {before:.1?} | {after:.1?} |",
            result.len()
        );
        let (before, expected) =
            time(&|| direct_children_with_tag_before_1479(&content, root, &tag));
        let (after, result) = time(&|| direct_children_with_tag(&content, root, &tag));
        assert!(
            result == expected,
            "direct_children_with_tag: the output differs"
        );
        println!(
            "| | `direct_children_with_tag` `{root}` / `{tag}` | {} | {before:.1?} | {after:.1?} |",
            result.len()
        );
    }
}

#[cfg(test)]
mod atomic_write_tests {
    use super::*;

    #[test]
    fn reading_a_document_never_creates_a_project_sidecar() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, "(kicad_sch)").unwrap();

        assert_eq!(read_consistent(&path).unwrap(), "(kicad_sch)");

        let names: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("design.kicad_sch")]);
    }

    #[test]
    fn lock_identity_is_stable_and_separates_equal_filenames() {
        let state = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_path = first.path().join("design.kicad_sch");
        let second_path = second.path().join("design.kicad_sch");

        let first_lock = document_lock_path_in(state.path(), &first_path).unwrap();
        assert_eq!(
            first_lock,
            document_lock_path_in(state.path(), &first_path).unwrap()
        );
        assert_ne!(
            first_lock,
            document_lock_path_in(state.path(), &second_path).unwrap()
        );
        assert_eq!(first_lock.parent().unwrap(), state.path().join("locks"));
    }

    // Lock names are stable from this release onward (`copperpour-document-lock-v1`),
    // computed with Python's hashlib. Older writers using `konnect-document-lock-v1`
    // must be stopped before upgrading so mixed-version writers do not overlap.
    #[cfg(unix)]
    #[test]
    fn lock_name_is_stable_across_releases() {
        assert_eq!(
            document_lock_name(
                OsStr::new("/home/user/project"),
                OsStr::new("board.kicad_pcb")
            ),
            "1029cceb29c3c77313dc75e80ffc02c24290d67dc368b40ae38b34f4f3283d4d.lock"
        );
    }

    #[cfg(windows)]
    #[test]
    fn lock_name_is_stable_across_releases() {
        assert_eq!(
            document_lock_name(
                OsStr::new(r"C:\Users\user\project"),
                OsStr::new("board.kicad_pcb")
            ),
            "5763cc13c2216c6e9200eca8a2ddc3c4b90267d49db5f02066320037b58776ef.lock"
        );
    }

    #[test]
    fn document_lock_state_root_defaults_to_copperpour() {
        const CHILD: &str = "COPPERPOUR_TEST_LOCK_STATE_DIR_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let xdg = temp.path().join("xdg-data");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "writer::atomic_write_tests::document_lock_state_root_defaults_to_copperpour",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env_remove("COPPERPOUR_STATE_DIR")
                .env("XDG_DATA_HOME", &xdg)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let state_root = lock_state_root().unwrap();
        assert_eq!(
            state_root.file_name(),
            Some(OsStr::new("copperpour")),
            "default lock state root must end in copperpour: {}",
            state_root.display()
        );
    }

    #[cfg(windows)]
    #[test]
    fn lock_identity_length_prefixes_windows_native_components() {
        use std::os::windows::ffi::OsStringExt;

        // Without component lengths these pairs both encode as
        // 61 00 00 62 00 63 00 when separated by one zero byte.
        let first_parent = std::ffi::OsString::from_wide(&[0x0061]);
        let first_name = std::ffi::OsString::from_wide(&[0x0062, 0x0063]);
        let second_parent = std::ffi::OsString::from_wide(&[0x0061, 0x6200]);
        let second_name = std::ffi::OsString::from_wide(&[0x0063]);

        assert_ne!(
            document_lock_name(&first_parent, &first_name),
            document_lock_name(&second_parent, &second_name)
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn lock_identity_accepts_a_non_unicode_new_filename() {
        let state = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join(non_unicode_name());

        let lock = document_lock_path_in(state.path(), &path).unwrap();

        assert_eq!(
            lock.extension().and_then(|value| value.to_str()),
            Some("lock")
        );
        assert!(!path.exists(), "lock identity must not create the target");
    }

    #[cfg(unix)]
    #[test]
    fn document_lock_refuses_a_symlink_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let victim = directory.path().join("victim");
        let lock = directory.path().join("planted.lock");
        std::fs::write(&victim, "unchanged").unwrap();
        symlink(&victim, &lock).unwrap();

        assert!(open_lock_file(&lock).is_err());
        assert_eq!(std::fs::read_to_string(victim).unwrap(), "unchanged");
    }

    #[cfg(unix)]
    #[test]
    fn document_lock_refuses_a_symlinked_lock_directory() {
        use std::os::unix::fs::symlink;

        let state = tempfile::tempdir().unwrap();
        let redirected = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        symlink(redirected.path(), state.path().join("locks")).unwrap();

        let error = document_lock_path_in(state.path(), &project.path().join("design.kicad_sch"))
            .unwrap_err();

        assert!(error.to_string().contains("real directory"));
        assert!(
            std::fs::read_dir(redirected.path())
                .unwrap()
                .next()
                .is_none()
        );
    }

    /// A regular file where the lock directory belongs (#1395: Windows
    /// error 183 from directory creation), and a state root that cannot
    /// be created at all, are lock-state failures naming the lock
    /// directory — never raw I/O errors about the caller's document.
    #[test]
    fn document_lock_refuses_an_unpreparable_lock_directory_as_lock_state() {
        let project = tempfile::tempdir().unwrap();
        let document = project.path().join("design.kicad_sch");

        let state = tempfile::tempdir().unwrap();
        let locks = state.path().join("locks");
        std::fs::write(&locks, "not a directory").unwrap();
        let error = document_lock_path_in(state.path(), &document).unwrap_err();
        match &error {
            crate::DocumentReadError::Lock(SexpError::LockDirectoryUnavailable {
                lock_directory,
                reason,
            }) => {
                assert_eq!(lock_directory, &locks);
                assert!(!reason.is_empty(), "{error}");
            }
            other => panic!("expected a lock-directory failure, got {other:?}"),
        }
        assert!(
            error.to_string().contains("Copperpour lock directory"),
            "{error}"
        );

        let blocker = project.path().join("blocker");
        std::fs::write(&blocker, "not a directory").unwrap();
        let error = document_lock_path_in(&blocker.join("state"), &document).unwrap_err();
        assert!(
            matches!(
                error,
                crate::DocumentReadError::Lock(SexpError::LockDirectoryUnavailable { .. })
            ),
            "expected a lock-directory failure, got {error:?}"
        );
    }

    #[test]
    fn a_lock_file_that_cannot_be_created_names_the_lock_directory() {
        let state = tempfile::tempdir().unwrap();
        let locks = state.path().join("locks");

        let error = open_lock_file(&locks.join("document.lock")).unwrap_err();

        assert!(
            matches!(&error, SexpError::Io(io) if io.kind() == std::io::ErrorKind::NotFound),
            "{error:?}"
        );
        let shown = crate::paths::display_path(&locks);
        assert!(error.to_string().contains(&shown), "{error}");
    }

    /// The precondition for the collision, stated without threads.
    ///
    /// This is what `with_extension` did, and why every file in a project
    /// shared one scratch file.
    #[test]
    fn a_projects_files_do_not_share_a_scratch_path() {
        let pcb = scratch_path_for(Path::new("proj/board.kicad_pcb"));
        let sch = scratch_path_for(Path::new("proj/board.kicad_sch"));
        let pro = scratch_path_for(Path::new("proj/board.kicad_pro"));

        assert_ne!(pcb, sch);
        assert_ne!(sch, pro);
        assert_ne!(pcb, pro);

        // Demonstrates the old derivation collapsing them, so the test says
        // what it is guarding against.
        assert_eq!(
            Path::new("proj/board.kicad_pcb").with_extension("kicad_tmp"),
            Path::new("proj/board.kicad_sch").with_extension("kicad_tmp"),
        );
    }

    /// Uniqueness comes from the pid and counter, not from the file name.
    ///
    /// Worth stating outright: names that are *identical*, let alone names that
    /// merely look alike after some lossy transform, cannot collide. Anything
    /// the name contributes is for legibility.
    #[test]
    fn identical_names_in_one_directory_still_get_distinct_scratch_paths() {
        let p = Path::new("proj/board.kicad_pcb");
        let paths: Vec<_> = (0..64).map(|_| scratch_path_for(p)).collect();
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len(), "scratch paths repeated");
    }

    /// The file name reaches the scratch name byte-for-byte.
    ///
    /// A name is arbitrary bytes on Unix and arbitrary UTF-16 on Windows;
    /// neither is guaranteed to be valid Unicode. Going through a lossy string
    /// conversion would rewrite the invalid parts to U+FFFD, leaving a scratch
    /// file that cannot be traced back to the file it belonged to.
    #[test]
    fn a_non_unicode_file_name_survives_intact() {
        let name = non_unicode_name();
        let path = Path::new("proj").join(&name);

        // Sanity: the fixture has to be genuinely non-Unicode, or this test
        // proves nothing. A lossy round-trip must change it.
        let lossy = std::ffi::OsString::from(name.to_string_lossy().into_owned());
        assert_ne!(
            os_bytes(&name),
            os_bytes(&lossy),
            "fixture is valid Unicode, so it cannot demonstrate anything"
        );

        let scratch = scratch_path_for(&path);
        let scratch_name = scratch.file_name().unwrap().to_os_string();
        let bytes = os_bytes(&scratch_name);

        assert!(
            bytes.starts_with(&os_bytes(&name)),
            "the original name was not preserved: {scratch_name:?}"
        );
        assert!(
            !bytes.starts_with(&os_bytes(&lossy)),
            "the name went through a lossy conversion: {scratch_name:?}"
        );
    }

    #[cfg(unix)]
    fn non_unicode_name() -> std::ffi::OsString {
        use std::os::unix::ffi::OsStringExt;
        // 0xFF is never valid UTF-8.
        std::ffi::OsString::from_vec(b"board\xFF.kicad_pcb".to_vec())
    }

    #[cfg(windows)]
    fn non_unicode_name() -> std::ffi::OsString {
        use std::os::windows::ffi::OsStringExt;
        // An unpaired high surrogate is never valid UTF-16.
        let mut units: Vec<u16> = "board".encode_utf16().collect();
        units.push(0xD800);
        units.extend(".kicad_pcb".encode_utf16());
        std::ffi::OsString::from_wide(&units)
    }

    #[cfg(unix)]
    fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
        use std::os::unix::ffi::OsStrExt;
        s.as_bytes().to_vec()
    }

    #[cfg(windows)]
    fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
        use std::os::windows::ffi::OsStrExt;
        s.encode_wide().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn the_scratch_file_is_a_sibling_of_its_destination() {
        // A rename across filesystems is not atomic, so the scratch file has
        // to live beside the destination rather than in a temp dir.
        let p = Path::new("proj/nested/board.kicad_pcb");
        assert_eq!(scratch_path_for(p).parent(), p.parent());
    }

    #[test]
    fn a_bare_filename_lands_in_the_current_directory() {
        assert_eq!(
            scratch_path_for(Path::new("board.kicad_pcb")).parent(),
            Some(Path::new("."))
        );
    }

    #[test]
    fn parent_directory_resolves_bare_and_rooted_paths() {
        assert_eq!(
            parent_directory(Path::new("board.kicad_pcb")),
            Path::new(".")
        );
        assert_eq!(
            parent_directory(Path::new("./board.kicad_pcb")),
            Path::new(".")
        );
        assert_eq!(
            parent_directory(Path::new("sub/board.kicad_pcb")),
            Path::new("sub")
        );
        assert_eq!(
            parent_directory(Path::new("/board.kicad_pcb")),
            Path::new("/")
        );
        assert_eq!(parent_directory(Path::new("/")), Path::new("."));
        assert_eq!(parent_directory(Path::new("")), Path::new("."));
    }

    #[test]
    fn bare_filename_shares_lock_and_hook_identity_with_absolute_cwd_path() {
        let state = tempfile::tempdir().unwrap();
        let cwd = std::env::current_dir().unwrap();
        let bare = Path::new("copperpour_bare_identity_test.kicad_pcb");
        let absolute = cwd.join(bare);

        assert_eq!(
            document_lock_path_in(state.path(), bare).unwrap(),
            document_lock_path_in(state.path(), &absolute).unwrap()
        );
        assert_eq!(test_hooks::key(bare), test_hooks::key(&absolute));
    }

    #[test]
    fn a_successful_write_leaves_no_scratch_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        write_atomic(&path, "(kicad_pcb)").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "(kicad_pcb)");
        assert!(
            !leftover_scratch_files(dir.path()),
            "scratch file left behind after a successful write"
        );
    }

    #[test]
    fn a_failed_write_leaves_no_scratch_file() {
        // Renaming onto an existing directory fails on every platform, which
        // exercises the path where the scratch file is already written.
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("board.kicad_pcb");
        std::fs::create_dir(&blocked).unwrap();

        assert!(write_atomic(&blocked, "(kicad_pcb)").is_err());
        assert!(
            !leftover_scratch_files(dir.path()),
            "a failed write must not litter the project directory"
        );
    }

    fn leftover_scratch_files(dir: &Path) -> bool {
        std::fs::read_dir(dir).unwrap().any(|e| {
            e.unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "kicad_tmp")
        })
    }

    #[test]
    fn opening_a_scratch_file_refuses_an_existing_path() {
        // The property `create_new` buys, tested where it can actually be
        // observed. Squatting the name write_atomic would pick next proves
        // nothing — the counter has already moved past it by the time the
        // write runs — so the opener is exercised directly.
        let dir = tempfile::tempdir().unwrap();
        let occupied = dir.path().join("board.kicad_pcb.1.0.kicad_tmp");
        std::fs::write(&occupied, "not mine").unwrap();

        let err = open_exclusive(&occupied).expect_err("must not open an existing path");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read_to_string(&occupied).unwrap(),
            "not mine",
            "the existing file was truncated"
        );
    }

    /// The bug itself: concurrent writers must never mix their content.
    ///
    /// Every writer sends a distinct byte repeated far past a page, so any
    /// interleaving is visible as a file that is not uniformly one byte. With
    /// a shared scratch path this fails; with one per writer it cannot, since
    /// each rename publishes a file no other writer ever touched.
    #[test]
    fn concurrent_writers_never_interleave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, "seed").unwrap();

        let bytes = *b"abcdefgh";
        std::thread::scope(|s| {
            for b in bytes {
                let path = path.clone();
                s.spawn(move || {
                    let content = String::from_utf8(vec![b; 400_000]).unwrap();
                    for _ in 0..10 {
                        write_atomic(&path, &content).unwrap();
                    }
                });
            }
        });

        let out = std::fs::read_to_string(&path).unwrap();
        assert_eq!(out.len(), 400_000, "file is not one writer's full content");
        let first = out.as_bytes()[0];
        assert!(
            out.bytes().all(|b| b == first),
            "content from two writers was mixed into one file"
        );
        assert!(!leftover_scratch_files(dir.path()));
    }

    /// The project-layout case from the issue: a schematic and a board written
    /// at the same time must not land on each other.
    #[test]
    fn a_schematic_and_a_board_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let pcb = dir.path().join("board.kicad_pcb");
        let sch = dir.path().join("board.kicad_sch");

        let pcb_content = "(kicad_pcb)".repeat(30_000);
        let sch_content = "(kicad_sch)".repeat(30_000);

        std::thread::scope(|s| {
            for _ in 0..4 {
                let (p, c) = (pcb.clone(), pcb_content.clone());
                s.spawn(move || {
                    for _ in 0..10 {
                        write_atomic(&p, &c).unwrap();
                    }
                });
                let (p, c) = (sch.clone(), sch_content.clone());
                s.spawn(move || {
                    for _ in 0..10 {
                        write_atomic(&p, &c).unwrap();
                    }
                });
            }
        });

        assert_eq!(std::fs::read_to_string(&pcb).unwrap(), pcb_content);
        assert_eq!(std::fs::read_to_string(&sch).unwrap(), sch_content);
        assert!(!leftover_scratch_files(dir.path()));
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_replaces_a_symlink_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        let path = directory.path().join("board.kicad_pcb");
        std::fs::write(&target, "keep me").unwrap();
        symlink(&target, &path).unwrap();

        write_atomic(&path, "new board").unwrap();

        assert_eq!(std::fs::read_to_string(target).unwrap(), "keep me");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new board");
        assert!(
            !std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn atomic_create_never_overwrites_an_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("project.kicad_pro");
        std::fs::write(&path, "user project").unwrap();

        let error = write_new_atomic(&path, "replacement").unwrap_err();

        assert!(matches!(error, SexpError::Io(_)));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "user project");
    }

    #[test]
    fn kicad_editor_lock_path_is_exact_for_schematics_and_boards() {
        assert_eq!(
            kicad_editor_lock_path(Path::new("project/design.kicad_sch")),
            Some(PathBuf::from("project/~design.kicad_sch.lck"))
        );
        assert_eq!(
            kicad_editor_lock_path(Path::new("project/design.kicad_pcb")),
            Some(PathBuf::from("project/~design.kicad_pcb.lck"))
        );
        assert_eq!(
            kicad_editor_lock_path(Path::new("project/design.kicad_pro")),
            None
        );
    }

    #[test]
    fn kicad_project_lock_path_is_exact_for_projects_only() {
        assert_eq!(
            kicad_project_lock_path(Path::new("project/design.kicad_pro")),
            Some(PathBuf::from("project/~design.kicad_pro.lck"))
        );
        assert_eq!(
            kicad_project_lock_path(Path::new("project/design.kicad_pcb")),
            None
        );
        assert_eq!(
            kicad_project_lock_path(Path::new("project/design.kicad_sch")),
            None
        );
    }

    #[test]
    fn conditional_write_rejects_a_kicad_schematic_lock() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        let lock = directory.path().join("~design.kicad_sch.lck");
        std::fs::write(&path, "expected").unwrap();
        std::fs::write(
            &lock,
            r#"{"username":"copperpour-test","hostname":"test-host"}"#,
        )
        .unwrap();

        assert_eq!(read_consistent(&path).unwrap(), "expected");

        let error = write_atomic_if_unchanged(&path, "expected", "edited").unwrap_err();

        assert_eq!(std::fs::read_to_string(path).unwrap(), "expected");
        assert!(lock.exists());
        assert!(matches!(
            error,
            SexpError::KiCadEditorLocked {
                path: blocked_path,
                lock_path,
                ..
            } if blocked_path.ends_with("design.kicad_sch")
                && lock_path.as_ref().is_some_and(|lock| lock.ends_with("~design.kicad_sch.lck"))
        ));
    }

    #[test]
    fn an_uninspectable_board_lock_retains_distinct_evidence() {
        let path = Path::new("design.kicad_pcb");
        let lock = Path::new("~design.kicad_pcb.lck");

        let error = ensure_kicad_design_document_is_closed_with(path, lock, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "mock access denied",
            ))
        })
        .unwrap_err();

        assert!(matches!(
            error,
            SexpError::KiCadEditorLocked {
                inspection_error: Some(message),
                ..
            } if message.contains("mock access denied")
        ));
    }

    #[test]
    fn a_lock_appearing_after_the_first_gate_blocks_atomic_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_pcb");
        let lock = directory.path().join("~design.kicad_pcb.lck");
        std::fs::write(&path, "expected").unwrap();

        let error = write_atomic_unlocked_with(
            &path,
            "replacement",
            || {
                std::fs::write(&lock, "appeared during write").unwrap();
                Ok(())
            },
            || Ok(()),
            || {},
        )
        .unwrap_err();

        assert!(matches!(error, SexpError::KiCadEditorLocked { .. }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "expected");
        assert!(lock.exists());
    }

    #[test]
    fn a_lock_appearing_after_the_first_gate_blocks_atomic_creation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new.kicad_sch");
        let lock = directory.path().join("~new.kicad_sch.lck");
        let error = write_new_atomic_unlocked_with(
            &path,
            "candidate",
            || {
                std::fs::write(&lock, "appeared during write").unwrap();
                Ok(())
            },
            || {},
        )
        .unwrap_err();
        assert!(matches!(error, SexpError::KiCadEditorLocked { .. }));
        assert!(!path.exists());
        assert!(lock.exists());
    }

    #[test]
    fn atomic_schematic_create_rejects_a_preexisting_kicad_lock() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new.kicad_sch");
        let lock = directory.path().join("~new.kicad_sch.lck");
        std::fs::write(lock, "").unwrap();

        let error = write_new_atomic(&path, "new schematic").unwrap_err();

        assert!(matches!(error, SexpError::KiCadEditorLocked { .. }));
        assert!(!path.exists());
    }

    #[test]
    fn conditional_write_rejects_a_stale_revision() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, "newer").unwrap();

        let error = write_atomic_if_unchanged(&path, "older", "my edit").unwrap_err();

        assert!(matches!(error, SexpError::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "newer");
    }

    #[test]
    fn verified_creation_reports_uncertainty_after_parent_sync_failure() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let content = "{\"transport\":\"stdio\"}";

        FAIL_DIRECTORY_SYNC_AFTER.with(|remaining| remaining.set(Some(0)));
        let error = write_new_atomic_verified(&path, content).unwrap_err();

        assert!(
            matches!(error, SexpError::ReadbackMismatch { path: ref created } if created == &path)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        let conflict = write_new_atomic_verified(&path, "{}").unwrap_err();
        assert!(
            matches!(conflict, SexpError::Io(error) if error.kind() == std::io::ErrorKind::AlreadyExists)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
    }

    /// #418: a save between the rename and the readback is not a refusal.
    /// The file was replaced, so each writer says so with its own variant.
    #[test]
    fn a_save_after_the_replacement_is_a_readback_mismatch() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        type Write = fn(&Path) -> Result<(), SexpError>;
        let writes: [(&str, Write); 3] = [
            ("write_atomic_if_unchanged", |path| {
                write_atomic_if_unchanged(path, "expected", "edited")
            }),
            ("transact_atomic", |path| {
                transact_atomic(path, |_| Ok(("edited".to_string(), ())))
            }),
            ("write_new_atomic_verified", |path| {
                std::fs::remove_file(path)?;
                write_new_atomic_verified(path, "edited")
            }),
        ];
        for (writer, write) in writes {
            std::fs::write(&path, "expected").unwrap();
            test_hooks::save_after_replace(&path, "newer");

            let error = write(&path).unwrap_err();

            assert!(!test_hooks::armed(&path), "{writer} skipped the readback");
            assert!(
                matches!(&error, SexpError::ReadbackMismatch { path: reported } if *reported == path),
                "{writer}: {error:?}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer", "{writer}");
        }
    }

    #[test]
    fn conditional_write_commits_a_matching_revision() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, "expected").unwrap();

        write_atomic_if_unchanged(&path, "expected", "edited").unwrap();

        assert_eq!(std::fs::read_to_string(path).unwrap(), "edited");
    }

    #[cfg(unix)]
    #[test]
    fn conditional_write_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, "expected").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();

        write_atomic_if_unchanged(&path, "expected", "edited").unwrap();

        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn atomic_create_honors_the_process_umask() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("solo.kicad_sch");

        write_new_atomic(&path, "(kicad_sch)").unwrap();

        // Covers the public, locked entry point under whatever umask this run
        // happens to have; the probe test below pins the policy itself across
        // chosen umasks. An ordinary create in the same directory draws the
        // mode the kernel gives a 0o666 open, so the comparison holds under
        // any umask while still failing for tempfile's 0o600 default.
        let control = directory.path().join("control");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&control)
            .unwrap();
        let expected = std::fs::metadata(&control).unwrap().permissions().mode() & 0o777;
        let actual = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;

        assert_eq!(
            actual, expected,
            "a created design file must follow the umask, not tempfile's 0o600 default"
        );
    }

    #[cfg(unix)]
    const CREATED_MODE_PROBE: &str = "writer::atomic_write_tests::report_created_file_modes";
    #[cfg(unix)]
    const ORDINARY_PROBE_FILE: &str = "solo.kicad_sch";
    #[cfg(unix)]
    const PRIVATE_PROBE_FILE: &str = ".copperpour-private.json";

    #[cfg(unix)]
    #[test]
    #[ignore = "probe: run by created_file_modes_follow_the_creation_policy under an explicit umask"]
    fn report_created_file_modes() {
        let directory = mode_probe::directory();

        write_new_atomic_unlocked(&directory.join(ORDINARY_PROBE_FILE), "(kicad_sch)").unwrap();
        write_new_atomic_unlocked_private(&directory.join(PRIVATE_PROBE_FILE), "{}").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn created_file_modes_follow_the_creation_policy() {
        // The ordinary expectations are POSIX's promise for a create that asks
        // for 0o666 — `0o666 & !umask` — written out as literals rather than
        // recomputed from the writer, so changing the writer cannot move them.
        // 0o277 and 0o677 are the cases that matter for private content: they
        // mask owner bits, so a creation mode alone would leave private
        // content at 0o400 or 0o000.
        for (umask, ordinary) in [
            ("000", 0o666),
            ("002", 0o664),
            ("022", 0o644),
            ("077", 0o600),
            ("277", 0o400),
            ("677", 0o000),
        ] {
            let directory = mode_probe::run_under_umask(CREATED_MODE_PROBE, umask);

            assert_eq!(
                mode_probe::mode_of(&directory.path().join(ORDINARY_PROBE_FILE)),
                ordinary,
                "a created design file must be 0o666 & !umask under umask {umask}"
            );
            mode_probe::assert_owner_only(
                "private content",
                mode_probe::mode_of(&directory.path().join(PRIVATE_PROBE_FILE)),
                umask,
            );
        }
    }

    #[test]
    fn concurrent_conditional_writes_have_exactly_one_winner() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, "expected").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));

        let handles = ["first", "second"].map(|content| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                write_atomic_if_unchanged(&path, "expected", content)
            })
        });
        barrier.wait();
        let results = handles.map(|handle| handle.join().unwrap());

        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(SexpError::Conflict { .. })))
                .count(),
            1
        );
        let final_content = std::fs::read_to_string(path).unwrap();
        assert!(final_content == "first" || final_content == "second");
    }
}
