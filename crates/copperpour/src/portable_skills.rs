//! Explicit, profile-independent installation of portable Markdown skills.
use crate::{
    install::{self, PendingPublication, sha256_hex, sync_parent_directory},
    manifest::SKILLS,
};
use anyhow::{Context, Result, bail};
use copperpour_sexp::{SexpError, writer::write_atomic_if_unchanged};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const MARKER: &str = ".copperpour-skills.json";

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ownership {
    // Keep the installed bytes so an upgrade can distinguish old bundled content
    // from local edits without assuming the running binary installed it.
    files: BTreeMap<String, String>,
}

pub fn run(command: &str, args: &[String]) -> Result<()> {
    let mut native_args = Vec::new();
    let mut explicit = None;
    let mut preset = None;
    let mut client_given = false;
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--skills-dir" {
            if explicit.is_some() {
                bail!("--skills-dir may only be specified once");
            }
            explicit = Some(
                args.get(index + 1)
                    .context("--skills-dir requires an absolute path")?
                    .clone(),
            );
            index += 2;
        } else if args[index] == "--client" {
            let value = args.get(index + 1).context(
                "--client requires claude, codex, gemini, cursor, or antigravity (alias agy)",
            )?;
            preset = preset_directory(&value.to_ascii_lowercase());
            client_given = true;
            native_args.push(args[index].clone());
            // The legacy parser still validates duplicates and unknown arguments.
            // Presets always resolve a portable target or fail before native dispatch.
            native_args.push(if preset.is_some() {
                "codex".to_owned()
            } else {
                value.clone()
            });
            index += 2;
        } else {
            native_args.push(args[index].clone());
            index += 1;
        }
    }
    let client = install::client_from_args(&native_args).context(
        "installer clients: claude (Claude Code), codex, gemini, cursor, antigravity (alias agy)",
    )?;
    // An explicit flag beats the environment: `--skills-dir` always wins, and an
    // explicit `--client` ignores COPPERPOUR_SKILLS_DIR, so a variable exported
    // for one client never silently redirects an install meant for another.
    let from_env = explicit.is_none() && !client_given;
    let target = match explicit {
        Some(path) => Some(std::ffi::OsString::from(path)),
        None if from_env => std::env::var_os("COPPERPOUR_SKILLS_DIR"),
        None => None,
    };
    let env_selected = from_env && target.is_some();
    if let Some(root) = target_path(target, preset, copperpour_core::app_dirs::home_dir)? {
        if env_selected {
            println!("Target from COPPERPOUR_SKILLS_DIR: {}", root.display());
        }
        return run_at(
            command,
            &root,
            copperpour_core::app_dirs::home_dir().as_deref(),
        );
    }
    match command {
        "init" => install::run_install(client),
        "status" => install::print_status(client),
        "uninstall" => install::run_uninstall(client),
        _ => unreachable!("installer subcommand"),
    }
}

/// Installer-only presets: MCP registration and server client selection are separate.
fn preset_directory(client: &str) -> Option<&'static str> {
    match client {
        "gemini" => Some(".gemini/skills"),
        "cursor" => Some(".cursor/skills"),
        "antigravity" | "agy" => Some(".gemini/config/skills"),
        _ => None,
    }
}

/// The skills directory of an installer preset that Settings also manages.
pub(crate) fn preset_skills_dir(home: &Path, client: &str) -> PathBuf {
    home.join(preset_directory(client).expect("client has a documented skills directory"))
}

/// Read-only inspection of a portable skills directory for Settings.
pub(crate) fn settings_guidance(root: &Path) -> install::SettingsGuidance {
    let files = bundled();
    if check_path(root, Path::new(MARKER)).is_err() {
        return install::SettingsGuidance::new("out_of_sync", false);
    }
    let marker_bytes = match read_optional(&root.join(MARKER)) {
        Ok(bytes) => bytes,
        Err(_) => return install::SettingsGuidance::new("out_of_sync", false),
    };
    let Some(marker_bytes) = marker_bytes else {
        let mut any_present = false;
        let mut all_current = true;
        for (name, content) in &files {
            if check_path(root, Path::new(name)).is_err() {
                return install::SettingsGuidance::new("out_of_sync", false);
            }
            match read_optional(&root.join(name)) {
                Ok(Some(bytes)) => {
                    any_present = true;
                    if bytes != content.as_bytes() {
                        all_current = false;
                    }
                }
                Ok(None) => all_current = false,
                Err(_) => return install::SettingsGuidance::new("out_of_sync", false),
            }
        }
        return install::SettingsGuidance::new(
            if !any_present {
                "not_installed"
            } else if all_current {
                "current"
            } else {
                "out_of_sync"
            },
            false,
        );
    };

    let Ok(ownership) = serde_json::from_slice::<Ownership>(&marker_bytes) else {
        return install::SettingsGuidance::new("out_of_sync", false);
    };
    if check_owned_paths(root, &ownership).is_err() {
        return install::SettingsGuidance::new("out_of_sync", false);
    }

    let mut all_files_current = true;
    let mut marker_needs_refresh = false;
    let mut can_update = false;

    for (name, content) in &files {
        if check_path(root, Path::new(name)).is_err() {
            return install::SettingsGuidance::new("out_of_sync", false);
        }
        let path = root.join(name);
        let Ok(disk) = read_optional(&path) else {
            return install::SettingsGuidance::new("out_of_sync", false);
        };
        let recorded = ownership.files.get(name);
        match PendingPublication::find(&path) {
            Ok(Some(pending)) if publication_is_owned(&pending, recorded, &path) => {
                marker_needs_refresh = true;
                can_update = true;
            }
            Ok(Some(_)) if recorded.is_none() => {
                all_files_current = false;
                continue;
            }
            Err(_) => return install::SettingsGuidance::new("out_of_sync", false),
            Ok(_) => {}
        }
        match (disk, recorded) {
            (Some(bytes), Some(recorded)) if bytes == content.as_bytes() => {
                if recorded != content {
                    marker_needs_refresh = true;
                    can_update = true;
                }
            }
            (Some(bytes), None) if bytes == content.as_bytes() => {}
            (Some(bytes), Some(recorded)) if bytes == recorded.as_bytes() => {
                all_files_current = false;
                can_update = true;
            }
            (None, None) => {
                all_files_current = false;
                can_update = true;
            }
            (None, Some(_)) | (Some(_), _) => {
                all_files_current = false;
            }
        }
    }

    for (name, recorded) in &ownership.files {
        if files.contains_key(name) {
            continue;
        }
        let Ok(disk) = read_optional(&root.join(name)) else {
            return install::SettingsGuidance::new("out_of_sync", false);
        };
        match disk {
            None => {
                marker_needs_refresh = true;
                can_update = true;
            }
            Some(bytes) if bytes == recorded.as_bytes() => {
                all_files_current = false;
                can_update = true;
            }
            Some(_) => {
                all_files_current = false;
            }
        }
    }

    if all_files_current {
        if marker_needs_refresh {
            install::SettingsGuidance::new("ownership_out_of_sync", true)
        } else {
            install::SettingsGuidance::new("current", false)
        }
    } else {
        install::SettingsGuidance::new("out_of_sync", can_update)
    }
}

/// Update owned portable skills from Settings while preserving local edits and unowned files.
pub(crate) fn update_settings_guidance(home: &Path, root: &Path) -> Result<&'static str> {
    let _lock = install::lock_guidance_for_home(home)?;
    let files = bundled();
    let marker_path = root.join(MARKER);
    check_path(root, Path::new(MARKER))?;
    let Some(marker_bytes) = read_optional(&marker_path)? else {
        bail!(
            "No Copperpour skills ownership marker found in {}. Run `copperpour init --skills-dir \"{}\"` to install skills.",
            root.display(),
            root.display()
        );
    };
    let mut original_marker =
        String::from_utf8(marker_bytes).context("Invalid Copperpour skill record")?;
    let mut ownership: Ownership =
        serde_json::from_str(&original_marker).context("Invalid Copperpour skill record")?;
    check_owned_paths(root, &ownership)?;
    for name in files.keys() {
        check_path(root, Path::new(name))?;
    }

    let recovered = plan_publication_recovery(root, &files, &mut ownership)
        .and_then(|recovery| recovery.commit(&marker_path, &mut original_marker, &ownership))
        .map_err(|error| guidance_update_error(error, 0))?;
    let mut update = GuidanceUpdate::default();
    let applied = update_owned_skills(root, &files, &mut ownership, &mut update);
    // Persist verified items even when a later item failed. Keep the staging
    // links if saving the marker fails so a retry can prove what was created.
    let saved = if update.marker_changed {
        save_ownership(&marker_path, &mut original_marker, &ownership)
    } else {
        Ok(())
    };
    if let Err(save_error) = saved {
        let save_error = match applied {
            Err(error) if uncertain_write(&error) && !uncertain_write(&save_error) => {
                error.context(format!("Could not save ownership ({save_error:#})"))
            }
            Err(error) => save_error.context(format!("A skill update also failed ({error:#})")),
            Ok(()) => save_error,
        };
        return Err(guidance_update_error(save_error, update.changed_files));
    }
    for pending in update.publications {
        if let Err(error) = pending.remove() {
            tracing::warn!(%error, "could not clear portable guidance staging file");
        }
    }
    applied.map_err(|error| guidance_update_error(error, update.changed_files))?;

    Ok(if update.manual_review {
        "Updated any unedited skill files and kept your edits. Start a new session to use any \
         updates."
    } else if update.changed_files > 0 {
        "Skills updated. Start a new session in the client to use them."
    } else if update.marker_changed || recovered {
        "Updated Copperpour's record of skill files."
    } else {
        "Skills are already up to date."
    })
}

#[derive(Default)]
struct GuidanceUpdate {
    changed_files: usize,
    marker_changed: bool,
    manual_review: bool,
    publications: Vec<PendingPublication>,
}

fn update_owned_skills(
    root: &Path,
    files: &BTreeMap<String, &str>,
    ownership: &mut Ownership,
    update: &mut GuidanceUpdate,
) -> Result<()> {
    let retired: Vec<String> = ownership
        .files
        .keys()
        .filter(|name| !files.contains_key(*name))
        .cloned()
        .collect();
    let mut removed_retired = Vec::new();
    for name in &retired {
        let path = root.join(name);
        match read_optional(&path)? {
            None => {
                ownership.files.remove(name);
                update.marker_changed = true;
            }
            Some(bytes) if bytes == ownership.files[name].as_bytes() => {
                fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
                ownership.files.remove(name);
                removed_retired.push(name.clone());
                update.changed_files += 1;
                update.marker_changed = true;
            }
            Some(_) => update.manual_review = true,
        }
    }
    remove_empty_skill_dirs(root, &removed_retired)?;

    for (name, &content) in files {
        let path = root.join(name);
        let disk = read_optional(&path)?;
        let recorded = ownership.files.get(name);
        // A staged file without matching evidence may have been deleted or
        // edited outside Copperpour. Leave it for manual review.
        let pending = recorded.is_none() && PendingPublication::find(&path)?.is_some();
        let write = match (disk, recorded) {
            _ if pending => {
                update.manual_review = true;
                continue;
            }
            (Some(bytes), Some(recorded)) if bytes == content.as_bytes() => {
                if recorded != content {
                    ownership.files.insert(name.clone(), content.to_owned());
                    update.marker_changed = true;
                }
                continue;
            }
            (Some(bytes), None) if bytes == content.as_bytes() => continue,
            (Some(bytes), Some(recorded)) if bytes == recorded.as_bytes() => {
                write_atomic_if_unchanged(&path, recorded, content)
            }
            (None, None) => {
                fs::create_dir_all(path.parent().context("skill parent")?)?;
                PendingPublication::publish(&path, content, sha256_hex(content.as_bytes()))
                    .map(|publication| update.publications.push(publication))
            }
            _ => {
                update.manual_review = true;
                continue;
            }
        };
        match write {
            Ok(()) => {
                ownership.files.insert(name.clone(), content.to_owned());
                update.changed_files += 1;
                update.marker_changed = true;
            }
            Err(SexpError::Conflict { .. }) => update.manual_review = true,
            Err(SexpError::Io(error)) if error.kind() == ErrorKind::AlreadyExists => {
                update.manual_review = true;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("update {}", path.display()));
            }
        }
    }
    Ok(())
}

fn uncertain_write(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<SexpError>(),
        Some(SexpError::ReadbackMismatch { .. })
    )
}

fn guidance_update_error(error: anyhow::Error, changed_files: usize) -> anyhow::Error {
    let outcome = if uncertain_write(&error) {
        "Skill update outcome is uncertain"
    } else {
        "Skill update did not finish"
    };
    error.context(format!(
        "{outcome} ({changed_files} confirmed file changes). Check the skill files and records \
         before trying again."
    ))
}

fn save_ownership(path: &Path, original: &mut String, ownership: &Ownership) -> Result<()> {
    let updated = serde_json::to_string_pretty(ownership)?;
    write_atomic_if_unchanged(path, original, &updated)
        .with_context(|| format!("update {}", path.display()))?;
    *original = updated;
    Ok(())
}

fn publication_is_owned(
    pending: &PendingPublication,
    recorded: Option<&String>,
    path: &Path,
) -> bool {
    match recorded {
        Some(recorded) => sha256_hex(recorded.as_bytes()) == pending.digest,
        None => pending.proves_publication(path),
    }
}

#[derive(Default)]
struct PublicationRecovery {
    publications: Vec<PendingPublication>,
    marker_changed: bool,
}

impl PublicationRecovery {
    /// Record recovered ownership before replacing any previously published skill.
    fn commit(self, marker: &Path, original: &mut String, ownership: &Ownership) -> Result<bool> {
        if self.publications.is_empty() {
            return Ok(false);
        }
        if self.marker_changed {
            save_ownership(marker, original, ownership)?;
        } else {
            // A previous attempt may have made the marker visible before failing
            // its directory sync. Confirm it durably before discarding evidence.
            #[cfg(unix)]
            {
                fs::File::open(marker)?.sync_all()?;
                sync_parent_directory(marker)?;
            }
            if fs::read(marker)? != original.as_bytes() {
                return Err(SexpError::Conflict {
                    path: marker.to_owned(),
                }
                .into());
            }
        }
        for pending in self.publications {
            pending
                .remove()
                .context("clear portable guidance staging file")?;
        }
        Ok(true)
    }
}

/// Add proven records to the in-memory ownership view used for preflight.
fn plan_publication_recovery(
    root: &Path,
    files: &BTreeMap<String, &str>,
    ownership: &mut Ownership,
) -> Result<PublicationRecovery> {
    let mut recovery = PublicationRecovery::default();
    let mut names: Vec<_> = files.keys().cloned().collect();
    names.extend(
        ownership
            .files
            .keys()
            .filter(|name| !files.contains_key(*name))
            .cloned(),
    );
    for name in names {
        let path = root.join(&name);
        let Some(pending) = PendingPublication::find(&path)? else {
            continue;
        };
        let recorded = ownership.files.get(&name);
        if publication_is_owned(&pending, recorded, &path) {
            if recorded.is_none() {
                let content = fs::read_to_string(&path)?;
                if sha256_hex(content.as_bytes()) != pending.digest {
                    continue;
                }
                sync_parent_directory(&path)?;
                ownership.files.insert(name, content);
                recovery.marker_changed = true;
            }
            recovery.publications.push(pending);
        }
    }
    Ok(recovery)
}

fn check_owned_paths(root: &Path, ownership: &Ownership) -> Result<()> {
    for name in ownership.files.keys() {
        if !is_skill_file_key(name) {
            bail!(
                "ownership marker lists {name:?}, which is not a skill file path; preserve it and inspect manually"
            );
        }
        check_path(root, Path::new(name))?;
    }
    Ok(())
}

fn target_path(
    overridden: Option<std::ffi::OsString>,
    preset: Option<&str>,
    home: impl FnOnce() -> Option<PathBuf>,
) -> Result<Option<PathBuf>> {
    let target = match overridden {
        Some(path) => PathBuf::from(path),
        None => match preset {
            Some(relative) => home()
                .context(copperpour_core::app_dirs::NO_USER_DIR)?
                .join(relative),
            None => return Ok(None),
        },
    };
    let root: PathBuf = target.components().collect();
    if !root.is_absolute() {
        bail!("skills directory must be a nonempty absolute path");
    }
    Ok(Some(root))
}

fn bundled() -> BTreeMap<String, &'static str> {
    let mut files = BTreeMap::new();
    for skill in SKILLS {
        files.insert(format!("{}/SKILL.md", skill.name), skill.content);
        for (name, content) in skill.references {
            files.insert(format!("{}/references/{name}", skill.name), *content);
        }
    }
    files
}

// Never follow symlinks inside the target, including the ownership marker.
fn check_path(root: &Path, relative: &Path) -> Result<()> {
    let mut path = root.to_path_buf();
    for component in std::iter::once(None).chain(relative.components().map(Some)) {
        if let Some(component) = component {
            path.push(component);
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!(
                    "Copperpour does not write skill files through links. Replace {} with a regular file or folder and try again.",
                    path.display()
                )
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
        }
    }
    Ok(())
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

/// Whether a marker key names a skill file this installer could have written:
/// `<skill>/SKILL.md` or `<skill>/references/<file>`, built only from plain names.
/// Keys need not be bundled by this binary: a release may rename or drop a file
/// (b33babc4 renamed `konnect/` to `copperpour/`), and the install it left behind
/// must stay upgradable and removable. Anything else is refused, never trusted
/// as a path to read or delete.
fn is_skill_file_key(name: &str) -> bool {
    let parts: Vec<&str> = name.split('/').collect();
    let plain = |part: &str| {
        !part.is_empty()
            && !part.contains(['\\', ':'])
            && matches!(
                Path::new(part).components().collect::<Vec<_>>().as_slice(),
                [std::path::Component::Normal(only)] if only.to_str() == Some(part)
            )
    };
    parts.iter().all(|part| plain(part))
        && match parts.as_slice() {
            [_, file] => *file == "SKILL.md",
            [_, references, _] => *references == "references",
            _ => false,
        }
}

/// Remove `name` if it still holds exactly the bytes the marker recorded.
/// Returns whether the file is gone (removed or already missing).
fn remove_if_unchanged(root: &Path, name: &str, original: &str) -> Result<bool> {
    let path = root.join(name);
    match read_optional(&path)? {
        None => Ok(true),
        Some(bytes) if bytes == original.as_bytes() => {
            fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
            Ok(true)
        }
        Some(_) => Ok(false),
    }
}

/// Remove the now-empty `references/` and skill directories of `names`,
/// deepest first. Never removes the root or a directory that is not empty.
fn remove_empty_skill_dirs<'a>(
    root: &Path,
    names: impl IntoIterator<Item = &'a String>,
) -> Result<()> {
    let mut directories = std::collections::BTreeSet::new();
    for name in names {
        let mut parts = name.split('/');
        let skill = parts.next().unwrap_or_default();
        directories.insert(root.join(skill));
        if parts.next() == Some("references") {
            directories.insert(root.join(skill).join("references"));
        }
    }
    // Reverse lexical order visits `<skill>/references` before `<skill>`.
    for path in directories.into_iter().rev() {
        match fs::remove_dir(&path) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                ) => {}
            Err(error) => {
                return Err(error).with_context(|| format!("remove empty {}", path.display()));
            }
        }
    }
    Ok(())
}

fn write_marker(root: &Path, ownership: &Ownership) -> Result<()> {
    // One write per run, via rename, so a crash never leaves a torn marker.
    let temporary = root.join(format!("{MARKER}.tmp"));
    check_path(root, Path::new(&format!("{MARKER}.tmp")))?;
    fs::write(&temporary, serde_json::to_vec_pretty(ownership)?)
        .with_context(|| format!("write {}", temporary.display()))?;
    fs::rename(&temporary, root.join(MARKER))
        .with_context(|| format!("replace {}", root.join(MARKER).display()))
}

/// Whether Settings also updates this root, so that both must share a lock.
fn is_settings_target(root: &Path, home: &Path) -> bool {
    ["cursor", "antigravity"].iter().any(|client| {
        let target = preset_skills_dir(home, client);
        root == target
            || fs::canonicalize(root)
                .is_ok_and(|root| fs::canonicalize(target).is_ok_and(|target| root == target))
    })
}

fn run_at(command: &str, root: &Path, home: Option<&Path>) -> Result<()> {
    let lock = if command == "status" {
        None
    } else {
        home.filter(|home| is_settings_target(root, home))
            .map(install::lock_guidance_for_home)
            .transpose()?
    };
    let files = bundled();
    check_path(root, Path::new(MARKER))?;
    let mut original = read_optional(&root.join(MARKER))?
        .map(String::from_utf8)
        .transpose()
        .context("Invalid Copperpour skill record")?;
    let mut ownership: Ownership = match &original {
        Some(source) => serde_json::from_str(source).context("Invalid Copperpour skill record")?,
        None => Ownership::default(),
    };
    // A marker is data, never authority to access arbitrary paths.
    check_owned_paths(root, &ownership)?;
    // Preflight the complete catalog before recovering or mutating any file.
    for name in files.keys() {
        check_path(root, Path::new(name))?;
    }
    let recovery = if lock.is_some() && original.is_some() {
        plan_publication_recovery(root, &files, &mut ownership)?
    } else {
        PublicationRecovery::default()
    };
    // Files an earlier release installed that this binary no longer bundles.
    let retired: Vec<String> = ownership
        .files
        .keys()
        .filter(|name| !files.contains_key(*name))
        .cloned()
        .collect();
    if command == "init" {
        for (name, content) in &files {
            if let Some(bytes) = read_optional(&root.join(name))? {
                // Only a file the marker already owns may be replaced or adopted:
                // identical bytes alone could belong to another installation.
                let owned = match ownership.files.get(name) {
                    Some(recorded) => bytes == content.as_bytes() || bytes == recorded.as_bytes(),
                    None => false,
                };
                if !owned {
                    bail!(
                        "refusing to overwrite locally edited or unowned file {}",
                        root.join(name).display()
                    );
                }
            }
        }
    }
    if let Some(original) = &mut original {
        recovery.commit(&root.join(MARKER), original, &ownership)?;
    }
    match command {
        "init" => {
            fs::create_dir_all(root)?;
            // Retire files an earlier release installed, unless edited locally.
            for name in &retired {
                if remove_if_unchanged(root, name, &ownership.files[name])? {
                    ownership.files.remove(name);
                    println!("Removed retired {name}");
                } else {
                    println!("Preserved edited retired file {name}");
                }
            }
            remove_empty_skill_dirs(root, &retired)?;
            // Record ownership before writing: a partial failure never grants
            // permission to remove a pre-existing file with different bytes.
            for (name, content) in &files {
                ownership.files.insert(name.clone(), (*content).to_owned());
            }
            write_marker(root, &ownership)?;
            for (name, content) in &files {
                let path = root.join(name);
                fs::create_dir_all(path.parent().context("skill parent")?)?;
                fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
            }
            println!(
                "Installed {} portable skills in {} (skills only).",
                SKILLS.len(),
                root.display()
            );
        }
        "status" => {
            println!("Portable skills: {} (skills only)", root.display());
            for (name, content) in &files {
                let state = match read_optional(&root.join(name))? {
                    None => "missing",
                    Some(bytes) if bytes == content.as_bytes() => "current",
                    Some(_) => "different",
                };
                println!("{state}: {name}");
            }
            for name in &retired {
                if root.join(name).exists() {
                    println!("retired (removed by init or uninstall): {name}");
                }
            }
            println!(
                "Ownership marker: {}",
                if root.join(MARKER).exists() {
                    "present"
                } else {
                    "absent"
                }
            );
        }
        "uninstall" => {
            for (name, original) in &ownership.files {
                let existed = root.join(name).exists();
                if remove_if_unchanged(root, name, original)? {
                    if existed {
                        println!("Removed {name}");
                    }
                } else {
                    println!("Preserved edited file {name}");
                }
            }
            // Only empty skill directories the marker names may be removed.
            remove_empty_skill_dirs(root, ownership.files.keys())?;
            if root.join(MARKER).exists() {
                fs::remove_file(root.join(MARKER))?;
            }
            println!(
                "Portable uninstall complete; retained target {}.",
                root.display()
            );
        }
        _ => unreachable!("installer subcommand"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_recovers_a_new_skill_after_an_ownership_conflict() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "antigravity_recovers_a_new_skill_after_an_ownership_conflict",
        ) {
            return;
        }
        use copperpour_sexp::writer::test_hooks;

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = preset_skills_dir(home, "antigravity");
        let marker = root.join(MARKER);
        let files = bundled();
        let (name, new_content) = files.first_key_value().unwrap();
        let target = root.join(name);
        let mut ownership = Ownership::default();
        for (installed, content) in files.iter().skip(1) {
            let path = root.join(installed);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            ownership
                .files
                .insert(installed.clone(), (*content).to_owned());
        }
        let original = serde_json::to_string(&ownership).unwrap();
        fs::write(&marker, &original).unwrap();
        let competing = format!("{original}\n");
        test_hooks::save_before_compare(&marker, &competing);
        let first = update_settings_guidance(home, &root).unwrap_err();
        assert!(
            first
                .downcast_ref::<SexpError>()
                .is_some_and(|error| { matches!(error, SexpError::Conflict { .. }) }),
            "{first:#}"
        );
        assert!(!test_hooks::armed(&marker));
        assert_eq!(fs::read_to_string(&target).unwrap(), *new_content);
        assert_eq!(fs::read_to_string(&marker).unwrap(), competing);
        let status = serde_json::to_value(settings_guidance(&root)).unwrap();
        assert_eq!(status["state"], "ownership_out_of_sync");
        assert_eq!(status["can_update"], true);

        let second = update_settings_guidance(home, &root).unwrap();
        assert!(second.contains("record of skill files"), "{second}");
        let stored: Ownership = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(stored.files[name], *new_content);
    }

    #[test]
    fn antigravity_reports_and_records_partial_updates_after_uncertain_readback() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "antigravity_reports_and_records_partial_updates_after_uncertain_readback",
        ) {
            return;
        }
        use copperpour_sexp::writer::test_hooks;

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = preset_skills_dir(home, "antigravity");
        let marker = root.join(MARKER);
        let files = bundled();
        let mut ownership = Ownership::default();
        for (name, content) in &files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            ownership.files.insert(name.clone(), (*content).to_owned());
        }
        let mut names = files.keys();
        let earlier = names.next().unwrap();
        let uncertain = names.next().unwrap();
        for name in [earlier, uncertain] {
            fs::write(root.join(name), "older bundle").unwrap();
            ownership.files.insert(name.clone(), "older bundle".into());
        }
        fs::write(&marker, serde_json::to_string(&ownership).unwrap()).unwrap();
        test_hooks::save_after_replace(&root.join(uncertain), "external edit");
        let error = update_settings_guidance(home, &root).unwrap_err();
        assert!(
            matches!(error.downcast_ref::<SexpError>(), Some(SexpError::ReadbackMismatch { path }) if *path == root.join(uncertain)),
            "{error:#}"
        );
        assert!(error.to_string().contains("uncertain"), "{error:#}");
        assert!(error.to_string().contains("1 confirmed"), "{error:#}");
        let stored: Ownership = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(stored.files[earlier], files[earlier]);
        assert_eq!(stored.files[uncertain], "older bundle");
        assert_eq!(
            fs::read_to_string(root.join(earlier)).unwrap(),
            files[earlier]
        );
        assert_eq!(
            fs::read_to_string(root.join(uncertain)).unwrap(),
            "external edit"
        );
    }

    #[test]
    fn antigravity_retains_evidence_after_an_uncertain_marker_save() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "antigravity_retains_evidence_after_an_uncertain_marker_save",
        ) {
            return;
        }
        use copperpour_sexp::writer::test_hooks;

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = preset_skills_dir(home, "antigravity");
        let marker = root.join(MARKER);
        fs::create_dir_all(&root).unwrap();
        fs::write(&marker, r#"{"files":{}}"#).unwrap();
        test_hooks::fail_directory_sync_after_replace(&marker);
        let error = update_settings_guidance(home, &root).unwrap_err();
        assert!(
            matches!(error.downcast_ref::<SexpError>(), Some(SexpError::ReadbackMismatch { path }) if *path == marker),
            "{error:#}"
        );
        assert!(error.to_string().contains("uncertain"), "{error:#}");
        let files = bundled();
        let (name, content) = files.first_key_value().unwrap();
        let target = root.join(name);
        let stored: Ownership = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(stored.files[name], *content);
        assert!(
            PendingPublication::find(&target)
                .unwrap()
                .unwrap()
                .proves_publication(&target)
        );
        let status = serde_json::to_value(settings_guidance(&root)).unwrap();
        assert_eq!(status["state"], "ownership_out_of_sync");
        assert_eq!(status["can_update"], true);

        let message = update_settings_guidance(home, &root).unwrap();
        assert!(message.contains("record of skill files"), "{message}");
        assert!(PendingPublication::find(&target).unwrap().is_none());
        assert_eq!(fs::read_to_string(&target).unwrap(), *content);
    }

    #[test]
    fn antigravity_does_not_adopt_unproven_publications() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "antigravity_does_not_adopt_unproven_publications",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = preset_skills_dir(home, "antigravity");
        let marker = root.join(MARKER);
        let files = bundled();
        let mut items = files.iter();
        let (missing, _) = items.next().unwrap();
        let (replaced, replaced_content) = items.next().unwrap();
        let (edited, edited_content) = items.next().unwrap();
        for (name, content) in [
            (missing, &"older missing bundle"),
            (replaced, replaced_content),
            (edited, edited_content),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            PendingPublication::publish(&path, content, sha256_hex(content.as_bytes())).unwrap();
        }
        let missing_path = root.join(missing);
        let replaced_path = root.join(replaced);
        let edited_path = root.join(edited);
        fs::remove_file(&missing_path).unwrap();
        fs::remove_file(&replaced_path).unwrap();
        fs::write(&replaced_path, replaced_content).unwrap();
        fs::write(&edited_path, "edit to staged inode").unwrap();
        fs::write(&marker, r#"{"files":{}}"#).unwrap();

        let message = update_settings_guidance(home, &root).unwrap();
        assert!(message.contains("kept your edits"), "{message}");
        assert!(!missing_path.exists());
        assert_eq!(
            fs::read_to_string(replaced_path).unwrap(),
            *replaced_content
        );
        assert_eq!(
            fs::read_to_string(edited_path).unwrap(),
            "edit to staged inode"
        );
        let stored: Ownership = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        for key in [missing, replaced, edited] {
            assert!(!stored.files.contains_key(key), "{key} incorrectly adopted");
            assert!(
                PendingPublication::find(&root.join(key)).unwrap().is_some(),
                "{key}"
            );
        }
    }

    #[test]
    fn antigravity_saves_recovered_ownership_before_replacing_a_skill() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "antigravity_saves_recovered_ownership_before_replacing_a_skill",
        ) {
            return;
        }
        use copperpour_sexp::writer::test_hooks;

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = preset_skills_dir(home, "antigravity");
        let marker = root.join(MARKER);
        let files = bundled();
        let (name, current) = files.first_key_value().unwrap();
        let target = root.join(name);
        let older = "from the previous bundle";
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&marker, r#"{"files":{}}"#).unwrap();
        PendingPublication::publish(&target, older, sha256_hex(older.as_bytes())).unwrap();
        test_hooks::save_before_compare(&marker, r#"{"files":{}} "#);
        let error = update_settings_guidance(home, &root).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<SexpError>(),
                Some(SexpError::Conflict { .. })
            ),
            "{error:#}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), older);
        assert!(
            PendingPublication::find(&target)
                .unwrap()
                .unwrap()
                .proves_publication(&target)
        );

        update_settings_guidance(home, &root).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), *current);
        let stored: Ownership = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(stored.files[name], *current);
        assert!(PendingPublication::find(&target).unwrap().is_none());
    }

    #[test]
    fn antigravity_cli_preflights_edits_before_committing_recovered_ownership() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "antigravity_cli_preflights_edits_before_committing_recovered_ownership",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = preset_skills_dir(home, "antigravity");
        let marker = root.join(MARKER);
        let files = bundled();
        let mut names = files.keys();
        let pending = names.next().unwrap();
        let edited = names.next().unwrap();
        let target = root.join(pending);
        let edited_path = root.join(edited);
        for path in [&target, &edited_path] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let older = "from the previous bundle";
        PendingPublication::publish(&target, older, sha256_hex(older.as_bytes())).unwrap();
        fs::write(&edited_path, "user edit").unwrap();
        let original = r#"{"files":{}}"#;
        fs::write(&marker, original).unwrap();

        let error = run_at("init", &root, Some(home)).unwrap_err();
        assert!(error.to_string().contains("edited or unowned"), "{error:#}");
        assert_eq!(fs::read_to_string(&marker).unwrap(), original);
        assert!(
            PendingPublication::find(&target)
                .unwrap()
                .unwrap()
                .proves_publication(&target)
        );
        assert_eq!(fs::read_to_string(&edited_path).unwrap(), "user edit");

        fs::remove_file(edited_path).unwrap();
        run_at("init", &root, Some(home)).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), files[pending]);
        assert!(PendingPublication::find(&target).unwrap().is_none());
    }

    #[test]
    fn antigravity_recovery_commit_refuses_stale_marker_and_keeps_staging() {
        let temp = tempfile::tempdir().unwrap();
        let root = preset_skills_dir(temp.path(), "antigravity");
        let marker = root.join(MARKER);
        let files = bundled();
        let (name, content) = files.first_key_value().unwrap();
        let target = root.join(name);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        PendingPublication::publish(&target, content, sha256_hex(content.as_bytes())).unwrap();

        let mut ownership = Ownership::default();
        ownership.files.insert(name.clone(), (*content).to_owned());
        let mut original = serde_json::to_string(&ownership).unwrap();
        fs::write(&marker, &original).unwrap();

        let recovery = plan_publication_recovery(&root, &files, &mut ownership).unwrap();
        assert!(!recovery.marker_changed);
        assert_eq!(recovery.publications.len(), 1);

        let competing = r#"{"files":{}}"#;
        fs::write(&marker, competing).unwrap();
        let error = recovery
            .commit(&marker, &mut original, &ownership)
            .unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<SexpError>(),
                Some(SexpError::Conflict { path }) if *path == marker
            ),
            "{error:#}"
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), competing);
        assert!(
            PendingPublication::find(&target)
                .unwrap()
                .unwrap()
                .proves_publication(&target)
        );
    }

    #[test]
    fn presets_resolve_under_home_and_never_fall_back_when_home_is_unknown() {
        let temp = tempfile::tempdir().unwrap();
        for (client, relative) in [
            ("gemini", ".gemini/skills"),
            ("cursor", ".cursor/skills"),
            ("antigravity", ".gemini/config/skills"),
            ("agy", ".gemini/config/skills"),
        ] {
            let preset = preset_directory(client);
            assert!(preset.is_some());
            assert_eq!(
                target_path(None, preset, || Some(temp.path().to_path_buf())).unwrap(),
                Some(temp.path().join(relative))
            );
            assert!(target_path(None, preset, || None).is_err());
            assert_eq!(
                target_path(Some(temp.path().as_os_str().to_owned()), preset, || panic!(
                    "override must not resolve home"
                ))
                .unwrap(),
                Some(temp.path().to_path_buf())
            );
        }
        assert_eq!(
            target_path(None, None, || panic!(
                "native target resolves its own paths"
            ))
            .unwrap(),
            None
        );
        assert!(target_path(Some("".into()), Some(".cursor/skills"), || None).is_err());
    }

    #[test]
    fn marker_keys_must_be_skill_file_paths_but_need_not_be_bundled() {
        for key in [
            "copperpour/SKILL.md",
            "konnect/SKILL.md",
            "kicad-pcb/references/retired.md",
        ] {
            assert!(is_skill_file_key(key), "{key}");
        }
        for key in [
            "../outside",
            "../x/SKILL.md",
            "./SKILL.md",
            "copperpour/../SKILL.md",
            "/etc/SKILL.md",
            "SKILL.md",
            "copperpour/notes.md",
            "copperpour/references/../../x",
            "copperpour/references/",
            "copperpour//SKILL.md",
            "copperpour/scripts/run.sh",
            "copperpour\\SKILL.md",
            "C:/SKILL.md",
            "C:x/SKILL.md",
            ".copperpour-skills.json",
        ] {
            assert!(!is_skill_file_key(key), "{key}");
        }
    }
}
