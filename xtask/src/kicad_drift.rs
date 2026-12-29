//! `cargo xtask kicad-drift <kicad-checkout> <tag> [<since>]` reports what a KiCad
//! release changes in the vendored IPC protocol, and what is gone from KiCad or new (#67).
//!
//! KiCad's source already holds the lists, so none is kept here: the `.proto` files,
//! the API commands of each handler KiCad creates, with those it inherits, the
//! `kicad-cli` commands by their names in `kicad_cli.cpp`, their options by source file,
//! the file format versions, the design rule keywords, and the DRC and ERC checks. A
//! command that a `.proto` file declares and no handler answers is not listed, as KiCad
//! refuses it.
//!
//! The protocol is compared with `crates/copperpour-ipc/proto/`, the lists with
//! `<since>`, by default the commit in `proto-manifest.toml`. KiCad is read from the
//! checkout's git objects, and no file there or here changes.

use prost_types::field_descriptor_proto::Label;
use prost_types::{DescriptorProto, EnumDescriptorProto};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::process::Command;

/// What each field or enum value is, by its type and number, and what each message or enum
/// is, by its name and `None`.
pub type Protocol = BTreeMap<(String, Option<i32>), String>;

/// Names by where KiCad declares them, such as `pcbnew/footprint` and `GetItems`.
pub type Names = BTreeSet<(String, String)>;

pub const API: &str = "API commands";
const COMMANDS: &str = "kicad-cli commands";
const OPTIONS: &str = "kicad-cli options";
const FORMATS: &str = "file format versions";
const RULES: &str = "design rule keywords";
const CHECKS: &str = "DRC and ERC checks";

/// Each list and the KiCad files that hold it, as git pathspecs.
const LISTS: [(&str, &[&str]); 6] = [
    (API, &["*/api/api_handler_*.cpp", "*/api/api_handler_*.h"]),
    (COMMANDS, &["kicad/kicad_cli.cpp"]),
    (OPTIONS, &["kicad/cli/command*"]),
    (FORMATS, &["*/pcb_io_kicad_sexpr.h", "*_file_versions.h"]),
    (RULES, &["common/drc_rules.keywords"]),
    (
        CHECKS,
        &["pcbnew/drc/drc_item.cpp", "eeschema/erc/erc_item.cpp"],
    ),
];

pub fn run(args: &[String]) {
    let (kicad, tag, since) = match args {
        [kicad, tag] => (kicad, tag, None),
        [kicad, tag, since] => (kicad, tag, Some(since.as_str())),
        _ => {
            eprintln!("usage: cargo xtask kicad-drift <kicad-checkout> <tag> [<since>]");
            std::process::exit(2);
        }
    };
    match drift(&crate::repo_root(), Path::new(kicad), tag, since) {
        Ok(report) => print!("{report}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

fn drift(root: &Path, kicad: &Path, tag: &str, since: Option<&str>) -> Result<String, String> {
    let ipc = root.join("crates/copperpour-ipc");
    let manifest = manifest(root)?;
    let (vendored_tag, vendored_commit) = (pinned(&manifest, "tag")?, pinned(&manifest, "commit")?);

    let old = lists(kicad, since.unwrap_or(&vendored_commit))?;
    let new = lists(kicad, tag)?;
    let vendored = protocol(&files(&ipc, None, &["proto"])?)?;
    let copied = protocol(&files(kicad, Some(&vendored_commit), &["api/proto"])?)?;
    let released = protocol(&files(kicad, Some(tag), &["api/proto"])?)?;

    // Each list's title, its names, and whether to look them up in Copperpour's source.
    let mut changes = Vec::new();
    // A format version is replaced, never dropped.
    for (list, _) in LISTS.iter().filter(|(list, _)| *list != FORMATS) {
        let gone = added(list, &new[list], &old[list]);
        changes.push((format!("Gone {list}"), gone, true));
    }
    for (list, _) in LISTS {
        let added = added(list, &old[list], &new[list]);
        changes.push((format!("New {list}"), added, matches!(list, API | CHECKS)));
    }
    let marked = changes.iter().filter(|(.., mark)| *mark);
    let marked = marked.flat_map(|(_, names, _)| names);
    let named = named(root, marked.map(|(_, name)| &**name))?;

    let breaks = changed(&vendored, &copied, &released);
    let lacks = missing(&vendored, &released);
    // Each section's title, how many it lists, and its lines.
    let mut sections = vec![
        (
            "Changed in the vendored protocol".to_string(),
            breaks.len(),
            breaks,
        ),
        (
            "Not in the vendored protocol".to_string(),
            lacks.len(),
            lacks,
        ),
    ];
    for (title, names, mark) in changes {
        let count = names.len();
        let mut lines = Vec::<String>::new();
        for (place, name) in names {
            let star = if mark && named.contains(name) {
                " *"
            } else {
                ""
            };
            // The options of one file share a line.
            match lines.last_mut() {
                Some(line) if name.starts_with("--") && line.starts_with(&format!("{place} ")) => {
                    *line += &format!(" {name}{star}");
                }
                _ => lines.push(format!("{place} {name}{star}")),
            }
        }
        sections.push((title, count, lines));
    }
    sections.retain(|(_, count, _)| *count > 0);

    let mut report = match since {
        Some(since) => {
            format!("KiCad {since} -> {tag}, the protocol from the vendored {vendored_tag}\n")
        }
        None => format!("KiCad {vendored_tag} -> {tag}\n"),
    };
    for (title, count, lines) in &sections {
        report += &format!("\n{title} ({count}):\n  {}\n", lines.join("\n  "));
    }
    report += if sections.is_empty() {
        "no drift\n"
    } else {
        "\n* in Copperpour's source; looked up for API commands, checks and what is gone\n"
    };
    Ok(report)
}

/// `proto-manifest.toml`, which says what `proto/` was copied from.
pub fn manifest(root: &Path) -> Result<toml::Table, String> {
    std::fs::read_to_string(root.join("crates/copperpour-ipc/proto-manifest.toml"))
        .map_err(|error| error.to_string())
        .and_then(|text| {
            text.parse()
                .map_err(|error: toml::de::Error| error.to_string())
        })
        .map_err(|error| format!("proto-manifest.toml: {error}"))
}

/// The text at `key` in the manifest or one of its tables.
pub fn pinned(manifest: &toml::Table, key: &str) -> Result<String, String> {
    let value = manifest.get(key).and_then(toml::Value::as_str);
    let value = value.ok_or_else(|| format!("proto-manifest.toml has no `{key}`"))?;
    Ok(value.to_string())
}

/// Every list in the source of one KiCad release.
fn lists(kicad: &Path, revision: &str) -> Result<BTreeMap<&'static str, Names>, String> {
    let mut lists = BTreeMap::new();
    for (list, paths) in LISTS {
        let files = sources(kicad, revision, list, paths)?;
        let found: Names = match list {
            API => api_commands(&files, &created(kicad, revision)?),
            _ => files
                .iter()
                .flat_map(|(path, text)| names(list, path, text))
                .collect(),
        };
        if found.is_empty() {
            return Err(none(revision, list, &paths.join(", ")));
        }
        lists.insert(list, found);
    }
    Ok(lists)
}

/// The files that hold one list, by path.
fn sources(
    kicad: &Path,
    revision: &str,
    list: &str,
    paths: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    for path in paths {
        let found = self::files(kicad, Some(revision), &[path])?;
        if found.is_empty() {
            return Err(none(revision, list, path));
        }
        files.extend(found);
    }
    Ok(files)
}

/// A file KiCad moved must stop the report, not leave a section out of it.
fn none(revision: &str, list: &str, paths: &str) -> String {
    format!("{revision}: found no {list} in {paths}")
}

/// The API commands of one KiCad release, and the message KiCad answers each with.
pub fn handlers(kicad: &Path, revision: &str) -> Result<(Names, BTreeMap<String, String>), String> {
    let (list, paths) = LISTS[0];
    let files = sources(kicad, revision, list, paths)?;
    let commands = api_commands(&files, &created(kicad, revision)?);
    if commands.is_empty() {
        return Err(none(revision, list, &paths.join(", ")));
    }
    let calls = files.values().flat_map(|text| registered(text));
    let answers = calls.map(|(name, answer)| (name.to_string(), answer.to_string()));
    Ok((commands, answers.collect()))
}

/// `pcbnew/footprint` for `pcbnew/api/api_handler_footprint.cpp`, and `kicad/pcb_drc` for
/// `kicad/cli/command_pcb_drc.cpp`.
fn place(path: &str) -> String {
    let (program, _) = path.split_once('/').unwrap_or((path, ""));
    let file = path.rsplit('/').next().unwrap_or(path);
    let file = file.split('.').next().unwrap_or(file);
    let file = file
        .trim_start_matches("api_handler_")
        .trim_start_matches("command_");
    format!("{program}/{file}")
}

/// The handler classes KiCad creates, such as `footprint`. It never creates `board`, which
/// two editors inherit, but does create `libraries`, which two others inherit.
fn created(kicad: &Path, revision: &str) -> Result<HashSet<String>, String> {
    // std::make_unique<API_HANDLER_FOOTPRINT>( ...
    let creates = ["-h", "-o", "-E", "-e", "make_unique<API_HANDLER_[A-Z_]+"];
    let args = [&GREP[..], &creates, &[revision, "--", "*.cpp"]].concat();
    let found = git(kicad, &args)?.to_lowercase();
    let classes = found
        .lines()
        .filter_map(|line| line.split_once("api_handler_"));
    Ok(classes.map(|(_, class)| class.to_string()).collect())
}

/// The commands each class of `created` answers: those it registers, in the file named after
/// it, and those of the classes it inherits.
fn api_commands(files: &BTreeMap<String, String>, created: &HashSet<String>) -> Names {
    let class = |place: &str| place.split('/').next_back().unwrap_or_default().to_string();
    let mut own = BTreeMap::new();
    let mut bases = BTreeMap::new();
    for (path, text) in files {
        if path.ends_with(".cpp") {
            let names: Vec<&str> = registered(text).map(|(name, _)| name).collect();
            own.insert(class(&place(path)), (place(path), names));
        } else if let Some(base) = text.split("public API_HANDLER_").nth(1) {
            // class API_HANDLER_FOOTPRINT : public API_HANDLER_BOARD
            let base = base.split_whitespace().next().unwrap_or_default();
            bases.insert(class(&place(path)), base.to_lowercase());
        }
    }
    let mut commands = Names::new();
    for (handler, (place, _)) in own.iter().filter(|(class, _)| created.contains(*class)) {
        let mut class = Some(handler);
        while let Some(name) = class {
            let names = own.get(name).into_iter().flat_map(|(_, names)| names);
            commands.extend(names.map(|name| (place.clone(), name.to_string())));
            class = bases.get(name);
        }
    }
    commands
}

/// Each command a handler's source registers, and the message it answers with.
fn registered(text: &str) -> impl Iterator<Item = (&str, &str)> {
    // registerHandler<kiapi::common::commands::GetVersion, GetVersionResponse>( ...
    let calls = text.split("registerHandler<").skip(1);
    calls.filter_map(|call| {
        let (name, answer) = call.split('>').next()?.split_once(',')?;
        Some((last(name), last(answer)))
    })
}

/// `GetVersion` for `kiapi::common::commands::GetVersion`.
fn last(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name).trim()
}

/// The names of any other `list` in the text of the KiCad file at `path`.
fn names(list: &str, path: &str, text: &str) -> Names {
    let is_name = |name: &&str| {
        let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c);
        !name.is_empty() && name.chars().all(allowed)
    };
    let found: Vec<&str> = match list {
        // static std::vector<COMMAND_ENTRY> commandStack = { { &pcbCmd, { { &pcbDrcCmd }, ...
        COMMANDS => text
            .split_once("commandStack = {")
            .and_then(|(_, stack)| stack.split("};").next())
            .into_iter()
            .flat_map(|stack| stack.split('&').skip(1))
            .filter_map(|command| command.split(|c: char| !c.is_ascii_alphanumeric()).next())
            .map(|command| command.trim_end_matches("Cmd"))
            .collect(),
        // The file is listed too, with no option: see `added`.
        OPTIONS => text
            .split('"')
            .filter(|text| text.starts_with("--"))
            .filter(is_name)
            .chain([""])
            .collect(),
        // //#define SEXPR_BOARD_FILE_VERSION    20260101  // PCB variants
        FORMATS => return text.lines().filter_map(format_version).collect(),
        // DRC_ITEM DRC_ITEM::clearance( DRCE_CLEARANCE, _HKI( "..." ), wxT( "clearance" ) );
        CHECKS => text
            .split("wxT(")
            .skip(1)
            .filter_map(|call| call.split('"').nth(1))
            .filter(is_name)
            .collect(),
        _ => text.lines().filter(is_name).collect(),
    };
    let names = found.into_iter().map(str::to_string);
    names.map(|name| (place(path), name)).collect()
}

/// Each version of a file format, with what KiCad says it changed, if anything.
fn format_version(line: &str) -> Option<(String, String)> {
    let line = line
        .trim_start_matches('/')
        .strip_prefix("#define SEXPR_")?;
    let (format, line) = line.split_once("_FILE_VERSION")?;
    let (version, change) = line.split_once("//").unwrap_or((line, ""));
    let version = format!("{} {}", version.trim(), change.trim());
    Some((format.to_lowercase(), version.trim().to_string()))
}

/// The names of `list` that `new` has and `old` lacks.
fn added<'a>(list: &str, old: &'a Names, new: &'a Names) -> Vec<&'a (String, String)> {
    // KiCad moves options between a family's files and the one they share, such as
    // pcb_export_svg and pcb_export_base, and renames files. So a moved option does not
    // count, nor does a known one in a file `old` lacks.
    let shares = |base: &str, place: &str| {
        let family = base.strip_suffix("base");
        family.is_some_and(|family| place.starts_with(family))
    };
    let counts = |(place, name): &&(String, String)| {
        let mut left = old.difference(new).filter(|(_, left)| left == name);
        let moved = left.any(|(from, _)| shares(from, place) || shares(place, from));
        let file_known = old.contains(&(place.clone(), String::new()));
        !moved && (file_known || !old.iter().any(|(_, known)| known == name))
    };
    let mut added: Vec<_> = new.difference(old).collect();
    added.retain(|entry| list != OPTIONS || counts(entry));
    added
}

pub fn protocol(protos: &BTreeMap<String, String>) -> Result<Protocol, String> {
    Ok(by_file(protos)?.into_values().flatten().collect())
}

/// What each file declares, by its path from the protocol's root.
pub fn by_file(protos: &BTreeMap<String, String>) -> Result<BTreeMap<String, Protocol>, String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut copies = Vec::new();
    for (path, text) in protos {
        // Imports name a file from the protocol's root, such as board/board.proto.
        let (_, path) = path.split_once("proto/").unwrap_or(("", path));
        let copy = dir.path().join(path);
        std::fs::create_dir_all(copy.parent().expect("a file has a parent"))
            .and_then(|()| std::fs::write(&copy, text))
            .map_err(|error| format!("{}: {error}", copy.display()))?;
        copies.push(copy);
    }
    let set = prost_build::Config::new()
        .protoc_arg("--experimental_allow_proto3_optional")
        .load_fds(&copies, &[dir.path()])
        .map_err(|error| error.to_string())?;
    let files = set.file.iter().map(|file| {
        let mut protocol = Protocol::new();
        let scope = format!(".{}", file.package());
        add_messages(&scope, &file.message_type, &mut protocol);
        add_enums(&scope, &file.enum_type, &mut protocol);
        (file.name().to_string(), protocol)
    });
    Ok(files.collect())
}

fn add_messages(scope: &str, messages: &[DescriptorProto], protocol: &mut Protocol) {
    for message in messages {
        let name = format!("{scope}.{}", message.name());
        for field in &message.field {
            let label = match field.label() {
                Label::Repeated => "repeated ",
                _ if field.proto3_optional() => "optional ",
                _ => "",
            };
            let kind = match &field.type_name {
                Some(name) => short(name),
                None => field
                    .r#type()
                    .as_str_name()
                    .trim_start_matches("TYPE_")
                    .to_lowercase(),
            };
            let field_is = format!("{label}{kind} {}", field.name());
            protocol.insert((short(&name), field.number), field_is);
        }
        add_messages(&name, &message.nested_type, protocol);
        add_enums(&name, &message.enum_type, protocol);
        protocol.insert((short(&name), None), "message".to_string());
    }
}

fn add_enums(scope: &str, enums: &[EnumDescriptorProto], protocol: &mut Protocol) {
    for kind in enums {
        let name = short(&format!("{scope}.{}", kind.name()));
        for value in &kind.value {
            // `allow_alias` lets several names share a number.
            let names = protocol.entry((name.clone(), value.number)).or_default();
            if !names.is_empty() {
                names.push_str(", ");
            }
            names.push_str(value.name());
        }
        protocol.insert((name, None), "enum".to_string());
    }
}

fn short(name: &str) -> String {
    name.trim_start_matches(".kiapi.")
        .trim_start_matches('.')
        .to_string()
}

/// What `vendored` says otherwise than `released`. What only `vendored` has counts if
/// the release it was `copied` from had it: a file under `[newer]` may be ahead.
pub fn changed(vendored: &Protocol, copied: &Protocol, released: &Protocol) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, was) in vendored {
        let (name, number) = key;
        let item = number.map_or(name.clone(), |number| format!("{name} {number}"));
        match released.get(key) {
            Some(now) if now != was => lines.push(format!("{item}: {was} -> {now}")),
            // A message or enum that is gone says so once, not for each field.
            None if copied.contains_key(key)
                && (number.is_none() || released.contains_key(&(name.clone(), None))) =>
            {
                lines.push(format!("{item}: {was} gone"));
            }
            _ => {}
        }
    }
    lines
}

/// The fields and values `released` has in a vendored message or enum and `vendored` does
/// not. Decoding drops such a field.
pub fn missing(vendored: &Protocol, released: &Protocol) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, what) in released {
        let (name, number) = key;
        let known = vendored.contains_key(&(name.clone(), None));
        if let Some(number) = number.filter(|_| known && !vendored.contains_key(key)) {
            lines.push(format!("{name} {number}: {what}"));
        }
    }
    lines
}

/// Those of `names` that stand as a word in Copperpour's source.
fn named<'a>(root: &Path, names: impl Iterator<Item = &'a str>) -> Result<HashSet<String>, String> {
    let patterns: Vec<&str> = names.flat_map(|name| ["-e", name]).collect();
    if patterns.is_empty() {
        return Ok(HashSet::new());
    }
    let words = ["-o", "-h", "-w", "-F"];
    let args = [&GREP[..], &words, &patterns, &["--", "crates/*/src/*.rs"]].concat();
    Ok(git(root, &args)?.lines().map(str::to_string).collect())
}

/// The text files at `paths` in a git checkout, by path: `revision`'s, or the working tree's.
pub fn files(
    checkout: &Path,
    revision: Option<&str>,
    paths: &[&str],
) -> Result<BTreeMap<String, String>, String> {
    // An empty pattern matches every line, so one call reads every file.
    let mut args = [&GREP[..], &["--null", "-e", ""]].concat();
    args.push(revision.unwrap_or("--untracked"));
    args.push("--");
    args.extend(paths);
    let mut files = BTreeMap::<String, String>::new();
    for line in git(checkout, &args)?.lines() {
        // <revision>:<path>\0<text>, or <path>\0<text> from the working tree.
        let (path, text) = line.split_once('\0').unwrap_or((line, ""));
        let path = path.rsplit_once(':').map_or(path, |(_, path)| path);
        let file = files.entry(path.to_string()).or_default();
        file.push_str(text);
        file.push('\n');
    }
    Ok(files)
}

/// `git grep` with its output free of the user's settings, and no file taken for a binary.
const GREP: [&str; 5] = [
    "grep",
    "--no-color",
    "--no-line-number",
    "--no-column",
    "--text",
];

pub fn git(checkout: &Path, args: &[&str]) -> Result<String, String> {
    let mut git = Command::new("git");
    // A hook's environment names the repository it runs in.
    for variable in ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"] {
        git.env_remove(variable);
    }
    let output = git
        .arg("-C")
        .arg(checkout)
        .args(args)
        .output()
        .map_err(|error| format!("git: {error}"))?;
    // A grep that matches nothing exits with 1 and prints nothing.
    let silent = output.stdout.is_empty() && output.stderr.is_empty();
    if !output.status.success() && !(output.status.code() == Some(1) && silent) {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {}: {}", args[0], error.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const API_PROTO: &str = "api/proto/board/types.proto";
    const VENDORED: &str = "crates/copperpour-ipc/proto/board/types.proto";
    pub const MANIFEST: &str = "crates/copperpour-ipc/proto-manifest.toml";
    const CLI: &str = "kicad/kicad_cli.cpp";
    const FRAME: &str = "pcbnew/frame.cpp";
    const PCB: &str = "pcbnew/api/api_handler_pcb.cpp";
    const PCB_CLASS: &str = "pcbnew/api/api_handler_pcb.h";
    const SCH: &str = "eeschema/api/api_handler_sch.cpp";
    const DRC: &str = "kicad/cli/command_pcb_drc.cpp";
    const RENDER: &str = "kicad/cli/command_pcb_render.cpp";
    const SHARED: &str = "kicad/cli/command.h";
    const SVG: &str = "kicad/cli/command_pcb_export_svg.cpp";
    const EXPORT: &str = "kicad/cli/command_pcb_export_base.cpp";
    const BOM: &str = "kicad/cli/command_sch_export_bom.cpp";
    const SCH_FORMAT: &str = "eeschema/sch_file_versions.h";
    const FORMAT: &str = "pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr.h";
    const KEYWORDS: &str = "common/drc_rules.keywords";
    const DRC_ITEM: &str = "pcbnew/drc/drc_item.cpp";
    const ERC_ITEM: &str = "eeschema/erc/erc_item.cpp";

    /// Writes each file, an empty text removing it, and commits them all under `tag`.
    pub fn release(dir: &Path, tag: &str, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if text.is_empty() {
                std::fs::remove_file(path).unwrap();
            } else {
                std::fs::write(path, text).unwrap();
            }
        }
        let user = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", tag];
        git(dir, &["add", "."]).unwrap();
        git(dir, &[&user[..], &commit].concat()).unwrap();
        git(dir, &["tag", "--no-sign", tag]).unwrap();
    }

    /// One repository that stands for both checkouts: a Copperpour, and the KiCad release
    /// it vendors, cut down to a few declarations in KiCad's form.
    pub fn checkout() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]).unwrap();
        let proto = "syntax = \"proto3\"; package kiapi.board.types;
            message Pad { int32 size = 1; int32 drill = 2; message Hole { int32 x = 1; } }
            message Line { int32 width = 1; }
            enum PadType { PT_PTH = 0; }";
        // A later release's message, vendored ahead of it as under the manifest's [newer].
        let vendored = format!("{proto} message PageSettings {{ int32 width = 1; }}");
        release(
            dir.path(),
            "vendored",
            &[
                (MANIFEST, "tag = \"10.0.8\"\ncommit = \"vendored\"\n"),
                (VENDORED, &vendored),
                ("crates/a/src/lib.rs", "GetItems, \"clearance\", \"stub\""),
                (API_PROTO, proto),
                // A setting that has git take a text file for a binary.
                (".gitattributes", "*.keywords -diff\n"),
                (
                    FRAME,
                    "make_unique<API_HANDLER_PCB>( a ); make_unique<API_HANDLER_SCH>( b );",
                ),
                (PCB_CLASS, "class API_HANDLER_PCB : public API_HANDLER\n{"),
                (
                    PCB,
                    "registerHandler<GetItems, GetItemsResponse>( &H::a );
                     registerHandler<kiapi::common::commands::GetTitle,
                                     Title>( &H::b );",
                ),
                (SCH, "registerHandler<GetItems, GetItemsResponse>( &H::a );"),
                (
                    CLI,
                    "commandStack = { { &pcbCmd, { { &pcbDrcCmd } } } }; &otherCmd",
                ),
                (DRC, "\"--format\" \"--refill\" \"-f\""),
                (RENDER, "\"--format\""),
                (SHARED, "#define ARG_OUTPUT \"--output\""),
                (SVG, "\"--units\""),
                (EXPORT, "\"--layers\""),
                (BOM, "\"--fields\""),
                (
                    FORMAT,
                    "#define SEXPR_BOARD_FILE_VERSION 20260101 // Variants
#define SEXPR_FOOTPRINT_LIB_FILE_VERSION 20260101",
                ),
                (SCH_FORMAT, "#define SEXPR_SCHEMATIC_FILE_VERSION 20260101"),
                (KEYWORDS, "clearance\n"),
                (ERC_ITEM, "_HKI( \"Pins\" ), wxT( \"pin_to_pin\" ) );"),
                (DRC_ITEM, "_HKI( \"Clearance\" ), wxT( \"clearance\" ) );"),
            ],
        );
        dir
    }

    /// The release after the vendored one.
    pub fn next_release(dir: &Path) {
        release(
            dir,
            "11.0.0",
            &[
                (
                    API_PROTO,
                    "syntax = \"proto3\"; package kiapi.board.types;
                     message Distance { int64 value_nm = 1; }
                     message Pad {
                         Distance size = 1;
                         repeated string notes = 3;
                         message Hole { optional int32 x = 1; int32 y = 2; }
                     }
                     enum PadType {
                         option allow_alias = true;
                         PT_PTH = 0; PT_THROUGH = 0; PT_SMD = 1;
                     }",
                ),
                // The board editor's commands move to a class the footprint editor inherits.
                (
                    "include/api/api_handler_board.h",
                    "class API_HANDLER_BOARD : public API_HANDLER\n{",
                ),
                (
                    "pcbnew/api/api_handler_board.cpp",
                    "registerHandler<GetTitle, Title>( &H::b );
                     registerHandler<FlipItems, Empty>( &H::c );",
                ),
                (
                    PCB_CLASS,
                    "class API_HANDLER_PCB : public API_HANDLER_BOARD\n{",
                ),
                (PCB, "registerHandler<GetItems, GetItemsResponse>( &H::a );"),
                (
                    "pcbnew/api/api_handler_footprint.h",
                    "class API_HANDLER_FOOTPRINT : public API_HANDLER_BOARD\n{",
                ),
                (
                    "pcbnew/api/api_handler_footprint.cpp",
                    "registerHandler<GetItems, GetItemsResponse>( &H::a );",
                ),
                // A handler that KiCad creates, and another class inherits too.
                (
                    "common/api/api_handler_libraries.cpp",
                    "registerHandler<GetLibraryItems, Items>( &H::e );",
                ),
                (
                    "eeschema/api/api_handler_sch_libraries.h",
                    "class API_HANDLER_SCH_LIBRARIES : public API_HANDLER_LIBRARIES\n{",
                ),
                (
                    "eeschema/api/api_handler_sch_libraries.cpp",
                    "// No command of its own.",
                ),
                (
                    FRAME,
                    "make_unique<API_HANDLER_PCB>( a ); make_unique<API_HANDLER_SCH>( b );
                     make_unique<API_HANDLER_FOOTPRINT>( c );
                     make_unique<API_HANDLER_LIBRARIES>();
                     make_unique<API_HANDLER_SCH_LIBRARIES>( d );",
                ),
                (SCH, "registerHandler<GetNets, NetsResponse>( &H::d );"),
                (
                    CLI,
                    "commandStack = { { &pcbCmd, { { &pcbDrcCmd }, { &pcbDiffCmd } } } };",
                ),
                (DRC, "\"--format\""),
                (RENDER, "\"--format\" \"--refill\""),
                (
                    SHARED,
                    "#define ARG_OUTPUT \"--output\"\n#define ARG_VARIANT \"--variant\"",
                ),
                (SVG, "\"--dpi\" \"--mode\""),
                (EXPORT, "\"--layers\" \"--units\""),
                (BOM, ""),
                (
                    "kicad/cli/command_export_bom.cpp",
                    "\"--fields\" \"--scope\"",
                ),
                (
                    FORMAT,
                    "//#define SEXPR_BOARD_FILE_VERSION    20260101  // Variants
#define SEXPR_BOARD_FILE_VERSION      20260508  // Native ellipse primitive
#define SEXPR_FOOTPRINT_LIB_FILE_VERSION  20260508",
                ),
                (KEYWORDS, "clearance\nstub\n"),
                (DRC_ITEM, "_HKI( \"Stub\" ), wxT( \"stub\" ) );"),
            ],
        );
    }

    #[test]
    fn reports_what_a_release_changes_drops_and_adds() {
        let dir = checkout();
        next_release(dir.path());
        assert_eq!(
            drift(dir.path(), dir.path(), "11.0.0", None).unwrap(),
            "KiCad 10.0.8 -> 11.0.0

Changed in the vendored protocol (5):
  board.types.Line: message gone
  board.types.Pad 1: int32 size -> board.types.Distance size
  board.types.Pad 2: int32 drill gone
  board.types.Pad.Hole 1: int32 x -> optional int32 x
  board.types.PadType 0: PT_PTH -> PT_PTH, PT_THROUGH

Not in the vendored protocol (3):
  board.types.Pad 3: repeated string notes
  board.types.Pad.Hole 2: int32 y
  board.types.PadType 1: PT_SMD

Gone API commands (1):
  eeschema/sch GetItems *

Gone kicad-cli options (1):
  kicad/pcb_drc --refill

Gone DRC and ERC checks (1):
  pcbnew/drc_item clearance *

New API commands (7):
  common/libraries GetLibraryItems
  eeschema/sch GetNets
  eeschema/sch_libraries GetLibraryItems
  pcbnew/footprint FlipItems
  pcbnew/footprint GetItems *
  pcbnew/footprint GetTitle
  pcbnew/pcb FlipItems

New kicad-cli commands (1):
  kicad/kicad_cli pcbDiff

New kicad-cli options (5):
  kicad/command --variant
  kicad/export_bom --scope
  kicad/pcb_export_svg --dpi --mode
  kicad/pcb_render --refill

New file format versions (2):
  board 20260508 Native ellipse primitive
  footprint_lib 20260508

New design rule keywords (1):
  common/drc_rules stub

New DRC and ERC checks (1):
  pcbnew/drc_item stub *

* in Copperpour's source; looked up for API commands, checks and what is gone
"
        );
    }

    /// The lists start from the release named; the protocol stays the vendored one's.
    #[test]
    fn an_earlier_release_moves_the_lists_and_not_the_protocol() {
        let dir = checkout();
        next_release(dir.path());
        release(dir.path(), "11.0.1", &[(KEYWORDS, "clearance\n")]);
        assert_eq!(
            drift(dir.path(), dir.path(), "11.0.1", Some("11.0.0")).unwrap(),
            "KiCad 11.0.0 -> 11.0.1, the protocol from the vendored 10.0.8

Changed in the vendored protocol (5):
  board.types.Line: message gone
  board.types.Pad 1: int32 size -> board.types.Distance size
  board.types.Pad 2: int32 drill gone
  board.types.Pad.Hole 1: int32 x -> optional int32 x
  board.types.PadType 0: PT_PTH -> PT_PTH, PT_THROUGH

Not in the vendored protocol (3):
  board.types.Pad 3: repeated string notes
  board.types.Pad.Hole 2: int32 y
  board.types.PadType 1: PT_SMD

Gone design rule keywords (1):
  common/drc_rules stub *

* in Copperpour's source; looked up for API commands, checks and what is gone
"
        );
    }

    #[test]
    fn the_vendored_release_shows_no_drift() {
        let dir = checkout();
        assert_eq!(
            drift(dir.path(), dir.path(), "vendored", None).unwrap(),
            "KiCad 10.0.8 -> vendored\nno drift\n"
        );
    }

    #[test]
    fn a_list_kicad_moved_stops_the_report() {
        let dir = checkout();
        let error = |tag| drift(dir.path(), dir.path(), tag, None).unwrap_err();
        // One file of two, then a file KiCad writes another way.
        release(dir.path(), "12.0.0", &[(ERC_ITEM, "")]);
        assert_eq!(
            error("12.0.0"),
            "12.0.0: found no DRC and ERC checks in eeschema/erc/erc_item.cpp"
        );
        let files = [
            (ERC_ITEM, "wxT( \"pin_to_pin\" )"),
            (KEYWORDS, "[clearance]\n"),
        ];
        release(dir.path(), "13.0.0", &files);
        assert_eq!(
            error("13.0.0"),
            "13.0.0: found no design rule keywords in common/drc_rules.keywords"
        );
    }

    #[test]
    fn a_manifest_without_the_commit_is_refused() {
        let dir = checkout();
        release(dir.path(), "next", &[(MANIFEST, "tag = \"10.0.8\"\n")]);
        assert_eq!(
            drift(dir.path(), dir.path(), "next", None).unwrap_err(),
            "proto-manifest.toml has no `commit`"
        );
    }

    #[test]
    fn an_unknown_release_is_refused() {
        let dir = checkout();
        let error = drift(dir.path(), dir.path(), "nosuchtag", None).unwrap_err();
        assert!(error.starts_with("git grep: "), "{error}");
    }
}
