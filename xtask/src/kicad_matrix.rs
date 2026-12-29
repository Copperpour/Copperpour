//! `cargo xtask kicad-matrix <kicad-checkout> <live-log> <tag>...` prints a table of the
//! commands in KiCad's IPC API: since which release each editor answers one, what of
//! Copperpour sends it, and when a live test last saw KiCad's answer (#67).
//!
//! `cargo xtask kicad-outcomes <kicad-checkout> <tag>...` is the release's check. It
//! fails on a command Copperpour doesn't send, or a protocol change it hasn't vendored,
//! that has no outcome in `crates/copperpour-ipc/kicad-outcomes.toml` or blocks a release.
//!
//! Only the outcomes are kept by hand. The rest comes from KiCad's release tags, given
//! oldest first, from Copperpour's source, and from `commands.txt`, which
//! `scripts/live-ipc-tests.sh` writes.

use crate::kicad_drift::{
    API, Protocol, changed, files, handlers, manifest, missing, pinned, protocol,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const OUTCOMES: &str = "crates/copperpour-ipc/kicad-outcomes.toml";

/// A command Copperpour sends has none of these: its row names the code that does.
const BLOCKING: &str = "blocks the release";
const KINDS: [&str; 4] = ["not exposed", "waiting", "deferred", BLOCKING];

/// Each name in the outcomes file and its outcome.
type Outcomes = BTreeMap<String, String>;

/// What Copperpour sends, by command: the functions that do.
type Senders = BTreeMap<String, BTreeSet<String>>;

/// One command of KiCad's API.
#[derive(Default)]
struct Command {
    /// The handlers that answer it, each with the first and the last release in which it does.
    handlers: BTreeMap<String, (usize, usize)>,
    /// The message KiCad answers with.
    answer: String,
}

/// What the releases of KiCad hold, each release by its place among the tags.
struct Releases<'a> {
    tags: &'a [String],
    commands: BTreeMap<String, Command>,
    /// Each change to the vendored protocol, by its name: what it is, and its first release.
    changes: BTreeMap<String, (String, usize)>,
    vendored: Protocol,
}

pub fn matrix(args: &[String]) {
    let [kicad, live, tags @ ..] = args else {
        usage("kicad-matrix <kicad-checkout> <live-log> <tag>...");
    };
    let live = std::fs::read_to_string(live).unwrap_or_default();
    match table(&crate::repo_root(), Path::new(kicad), &live, tags) {
        Ok(table) => print!("{table}"),
        Err(error) => fail(&error),
    }
}

pub fn outcomes(args: &[String]) {
    let [kicad, tags @ ..] = args else {
        usage("kicad-outcomes <kicad-checkout> <tag>...");
    };
    match stops(&crate::repo_root(), Path::new(kicad), tags) {
        Ok(stops) if stops.is_empty() => println!("every outcome is there, and none blocks"),
        Ok(stops) => fail(&format!("{OUTCOMES}:\n  {}", stops.join("\n  "))),
        Err(error) => fail(&error),
    }
}

fn usage(usage: &str) -> ! {
    eprintln!("usage: cargo xtask {usage}");
    std::process::exit(2);
}

fn fail(error: &str) -> ! {
    eprintln!("{error}");
    std::process::exit(1);
}

/// What stops a release that supports the KiCad releases `tags`.
fn stops(root: &Path, kicad: &Path, tags: &[String]) -> Result<Vec<String>, String> {
    let (oldest, newest) = supported(root)?;
    // Fewer tags would pass a command that no one looked at.
    if tags.first() != Some(&oldest) || tags.last() != Some(&newest) {
        return Err(format!("the tags must run from {oldest} to {newest}"));
    }
    let releases = releases(root, kicad, tags)?;
    let senders = senders(root, |name| releases.commands.contains_key(name))?;
    let undecided = undecided(&releases, &senders, &decided(root)?);
    Ok(undecided.into_iter().map(|(line, _)| line).collect())
}

fn table(root: &Path, kicad: &Path, live: &str, tags: &[String]) -> Result<String, String> {
    let (oldest, newest) = supported(root)?;
    let releases = releases(root, kicad, tags)?;
    let senders = senders(root, |name| releases.commands.contains_key(name))?;
    let outcomes = decided(root)?;
    let supported = tags.iter().position(|tag| *tag == newest);
    let supported = supported.ok_or_else(|| format!("the tags lack {newest}"))?;

    let (tested, seen) = evidence(live);
    let mut out = format!(
        "Copperpour supports KiCad {oldest} to {newest}. Compared: {}.\n\n",
        tags.join(", ")
    );
    let undecided = undecided(&releases, &senders, &outcomes);
    if !undecided.is_empty() {
        out += &format!("### To decide ({})\n\n", undecided.len());
        for (line, release) in &undecided {
            let stops = if *release <= supported {
                " **This stops a release.**"
            } else {
                ""
            };
            out += &format!("- {line}{stops}\n");
        }
        out += "\n";
    }
    let known = |name: &String| {
        releases.changes.contains_key(name)
            || releases.commands.contains_key(name) && !senders.contains_key(name)
    };
    let stale: Vec<_> = outcomes.keys().filter(|name| !known(name)).collect();
    if !stale.is_empty() {
        out += &format!("### Outcomes that nothing needs ({})\n\n", stale.len());
        for name in stale {
            out += &format!("- `{name}`\n");
        }
        out += "\n";
    }

    let callers = callers(root, &senders)?;
    out += &format!("### {API} ({})\n\n", releases.commands.len());
    out += "A handler, named by KiCad's class for it, doesn't prove that the command works. Files are \
        given without `crates/copperpour-` and `src/`.\n\n";
    out += &format!(
        "Live tests: {}.\n\n",
        if tested.is_empty() { "no log" } else { tested }
    );
    out +=
        "| Command | Handler since | Answer | Vendored | Sent by | Called in | Live | Outcome |\n";
    out += "|---|---|---|---|---|---|---|---|\n";
    for (name, command) in &releases.commands {
        let mut since = BTreeMap::<_, Vec<&str>>::new();
        for (handler, releases) in &command.handlers {
            since.entry(releases).or_default().push(handler);
        }
        let since = since.iter().map(|((first, last), handlers)| {
            let gone = tags.get(last + 1);
            let gone = gone.map_or(String::new(), |tag| format!(", gone in {tag}"));
            format!("{}{gone}: {}", tags[*first], handlers.join(", "))
        });
        let has_message = releases.vendored.keys().any(|(message, number)| {
            number.is_none() && message.rsplit('.').next() == Some(name.as_str())
        });
        let functions = senders.get(name).into_iter().flatten();
        let called = functions
            .clone()
            .filter_map(|function| callers.get(function));
        let called: BTreeSet<&str> = called.flatten().map(String::as_str).collect();
        let functions: Vec<String> = functions.map(|name| format!("`{name}`")).collect();
        out += &format!(
            "| {name} | {} | {} | {} | {} | {} | {} | {} |\n",
            since.collect::<Vec<_>>().join("<br>"),
            command.answer,
            if has_message { "yes" } else { "" },
            functions.join(", "),
            called.into_iter().collect::<Vec<_>>().join(", "),
            seen.get(name.as_str()).map_or("", String::as_str),
            outcomes.get(name).map_or("", String::as_str),
        );
    }

    out += &format!(
        "\n### Changes to the vendored protocol ({})\n\n| Change | Since | Outcome |\n|---|---|---|\n",
        releases.changes.len()
    );
    for (name, (change, release)) in &releases.changes {
        let outcome = outcomes.get(name).map_or("", String::as_str);
        out += &format!("| {change} | {} | {outcome} |\n", tags[*release]);
    }
    Ok(out)
}

/// The manifest's oldest and newest supported release.
fn supported(root: &Path) -> Result<(String, String), String> {
    let manifest = manifest(root)?;
    let supported = manifest.get("supported").and_then(toml::Value::as_table);
    let supported = supported.ok_or("proto-manifest.toml has no [supported]")?;
    Ok((pinned(supported, "oldest")?, pinned(supported, "newest")?))
}

fn releases<'a>(root: &Path, kicad: &Path, tags: &'a [String]) -> Result<Releases<'a>, String> {
    let manifest = manifest(root)?;
    let (tag, commit) = (pinned(&manifest, "tag")?, pinned(&manifest, "commit")?);
    let vendored_at = tags.iter().position(|name| *name == tag);
    let vendored_at = vendored_at.ok_or_else(|| format!("the tags lack the vendored {tag}"))?;
    let vendored = protocol(&files(
        &root.join("crates/copperpour-ipc"),
        None,
        &["proto"],
    )?)?;
    let copied = protocol(&files(kicad, Some(&commit), &["api/proto"])?)?;

    let mut commands = BTreeMap::<String, Command>::new();
    let mut changes = BTreeMap::new();
    for (release, tag) in tags.iter().enumerate() {
        let (names, answers) = handlers(kicad, tag)?;
        for (place, name) in names {
            let handler = place.rsplit('/').next().unwrap_or(&place).to_string();
            let command = commands.entry(name).or_default();
            let (_, last) = command
                .handlers
                .entry(handler)
                .or_insert((release, release));
            *last = release;
        }
        for (name, answer) in answers {
            if let Some(command) = commands.get_mut(&name) {
                command.answer = answer;
            }
        }
        // Changes up to the vendored release came with it.
        if release > vendored_at {
            let released = protocol(&files(kicad, Some(tag), &["api/proto"])?)?;
            let mut lines = changed(&vendored, &copied, &released);
            lines.extend(missing(&vendored, &released));
            for line in lines {
                // board.types.Pad 3: repeated string notes
                let name = line.split(':').next().unwrap_or(&line).to_string();
                changes.entry(name).or_insert((line, release));
            }
        }
    }
    Ok(Releases {
        tags,
        commands,
        changes,
        vendored,
    })
}

/// Each command and change that has no outcome or a blocking one, and its first release.
fn undecided(releases: &Releases, senders: &Senders, outcomes: &Outcomes) -> Vec<(String, usize)> {
    let commands = releases.commands.iter();
    let commands = commands
        .filter(|(name, _)| !senders.contains_key(*name))
        .filter_map(|(name, command)| {
            let first = command.handlers.values().map(|(first, _)| *first).min()?;
            Some((name, first))
        });
    let changes = releases.changes.iter();
    let changes = changes.map(|(name, (_, release))| (name, *release));
    commands
        .chain(changes)
        .filter_map(|(name, release)| {
            let outcome = match outcomes.get(name).map(String::as_str) {
                None => "no outcome",
                Some(BLOCKING) => BLOCKING,
                Some(_) => return None,
            };
            let tag = &releases.tags[release];
            Some((format!("`{name}` (KiCad {tag}): {outcome}"), release))
        })
        .collect()
}

/// The outcomes file: every `[[outcome]]` says what it `is`, `why`, and for which `names`.
fn decided(root: &Path) -> Result<Outcomes, String> {
    let refused = |what: String| format!("{OUTCOMES}: {what}");
    let text = std::fs::read_to_string(root.join(OUTCOMES));
    let text = text.map_err(|error| refused(error.to_string()))?;
    let file: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| refused(error.to_string()))?;
    let groups = file.get("outcome").and_then(toml::Value::as_array);
    let mut outcomes = Outcomes::new();
    for group in groups.into_iter().flatten() {
        let text = |key| group.get(key).and_then(toml::Value::as_str);
        let is = text("is").unwrap_or_default();
        if !KINDS.contains(&is) {
            return Err(refused(format!("{is:?} is none of {KINDS:?}")));
        }
        let names = group.get("names").and_then(toml::Value::as_array);
        let names: Vec<&str> = names
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .collect();
        if names.is_empty() || text("why").is_none_or(str::is_empty) {
            return Err(refused(format!("{is:?} {names:?} needs names and a why")));
        }
        for name in names {
            if outcomes.insert(name.to_string(), is.to_string()).is_some() {
                return Err(refused(format!("{name:?} has two outcomes")));
            }
        }
    }
    Ok(outcomes)
}

/// The functions that send a command, which only `copperpour-ipc` can do. They name it by
/// its type URL, such as `"kiapi.board.commands.FlipItems"`.
fn senders(root: &Path, is_command: impl Fn(&str) -> bool) -> Result<Senders, String> {
    let mut senders = Senders::new();
    for text in files(root, None, &["crates/copperpour-ipc/src/*.rs"])?.values() {
        let mut function = "";
        for line in code(text) {
            function = defined(line).unwrap_or(function);
            let urls = line.split("\"kiapi.").skip(1);
            let names = urls.filter_map(|url| url.split('"').next()?.rsplit('.').next());
            // KiCad's answers and board items have type URLs too.
            for name in names.filter(|name| is_command(name)) {
                let functions = senders.entry(name.to_string()).or_default();
                functions.insert(function.to_string());
            }
        }
    }
    Ok(senders)
}

/// The source files that call each function of `senders`.
fn callers(root: &Path, senders: &Senders) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let functions: BTreeSet<&String> = senders.values().flatten().collect();
    let mut callers = BTreeMap::<String, BTreeSet<String>>::new();
    for (path, text) in files(root, None, &["crates/*/src/*.rs"])? {
        let is_test = |part: &str| part.trim_end_matches(".rs").ends_with("tests");
        if path.split('/').any(is_test) {
            continue;
        }
        // crates/copperpour-tools-pcb/src/tools/drc.rs is tools-pcb/tools/drc.rs.
        let short = path.trim_start_matches("crates/copperpour-");
        let short = short.replacen("/src/", "/", 1);
        let code: String = code(&text).flat_map(|line| [line, "\n"]).collect();
        for function in &functions {
            if [".", "::"]
                .iter()
                .any(|by| code.contains(&format!("{by}{function}(")))
            {
                let files = callers.entry(function.to_string()).or_default();
                files.insert(short.clone());
            }
        }
    }
    Ok(callers)
}

/// The lines of a source file outside its test items. As `rustfmt` lays them out, one ends
/// with the line `}`, or with an unindented line that ends in `;`.
fn code(text: &str) -> impl Iterator<Item = &str> {
    let mut test = false;
    text.lines().filter(move |line| {
        test |= line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test");
        let skip = test;
        test &= !(*line == "}" || !line.starts_with(' ') && line.ends_with(';'));
        !skip
    })
}

/// The function a line begins, such as `flip` for `pub(super) async fn flip(`.
fn defined(line: &str) -> Option<&str> {
    let (before, name) = line.split_once("fn ")?;
    let qualifies = |word: &str| word.starts_with("pub") || matches!(word, "async" | "const");
    let end = name.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')?;
    before
        .split_whitespace()
        .all(qualifies)
        .then_some(&name[..end])
}

/// What the live tests ran on, and for each command the tool that sent it, or a test if no
/// tool did, with KiCad's status when it never was a success.
fn evidence(live: &str) -> (&str, BTreeMap<&str, String>) {
    let mut lines = live.lines();
    let tested = lines.next().unwrap_or_default();
    let mut best = BTreeMap::<&str, ((bool, bool), &str, &str)>::new();
    for line in lines {
        // GetItems AS_OK place_component, or GetItems AS_OK test:moving_a_footprint
        let words: Vec<&str> = line.split_whitespace().collect();
        if let [name, status, by] = words[..] {
            // A success goes before a failure, then a tool before a test.
            let rank = (status != "AS_OK", by.starts_with("test:"));
            if best.get(name).is_none_or(|(known, ..)| rank < *known) {
                best.insert(name, (rank, status, by));
            }
        }
    }
    let seen = best.into_iter().map(|(name, ((failed, _), status, by))| {
        let by = match by.strip_prefix("test:") {
            Some(test) => format!("test {test}"),
            None => format!("`{by}`"),
        };
        let status = if failed {
            format!(": {status}")
        } else {
            String::new()
        };
        (name, by + &status)
    });
    (tested, seen.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kicad_drift::tests::{MANIFEST, checkout, next_release, release};

    const DECIDED: &str = "
        [[outcome]]
        is = \"deferred\"
        why = \"The library files are read.\"
        names = [\"GetLibraryItems\", \"board.types.Line\"]

        [[outcome]]
        is = \"blocks the release\"
        why = \"It is wrong without.\"
        names = [\"GetNets\"]

        [[outcome]]
        is = \"waiting\"
        why = \"It is sent by now.\"
        names = [\"GetItems\"]";

    /// A Copperpour that supports KiCad 10.0.8 to `newest`, beside a KiCad with both.
    fn copperpour(newest: &str) -> tempfile::TempDir {
        let dir = checkout();
        release(dir.path(), "10.0.8", &[("README", "The vendored release.")]);
        next_release(dir.path());
        let manifest = format!(
            "tag = \"10.0.8\"\ncommit = \"vendored\"
             [supported]\noldest = \"10.0.8\"\nnewest = \"{newest}\""
        );
        let client = "#[cfg(test)]
use super::testing;

#[cfg(test)]
mod tests {
    fn title() {
        send(\"kiapi.common.commands.GetTitle\");
    }
}

impl Client {
    pub(super) fn items(&self) {
        self.send(\"kiapi.common.commands.GetItems\");
        any_is(reply, \"kiapi.common.commands.GetItemsResponse\");
    }

    pub async fn flip(
        &self,
    ) {
        self.send(\"kiapi.board.commands.FlipItems\");
    }
}
";
        let commands = "syntax = \"proto3\"; package kiapi.common.commands; message GetTitle {}";
        let files = [
            (MANIFEST, manifest.as_str()),
            (
                "crates/copperpour-ipc/proto/common/commands.proto",
                commands,
            ),
            (OUTCOMES, DECIDED),
            ("crates/copperpour-ipc/src/client.rs", client),
            (
                "crates/copperpour-tools-pcb/src/tools/drc.rs",
                "client.items(); Client::flip(client); client.items_by_net()",
            ),
            (
                "crates/copperpour-tools-pcb/src/tools/drc_tests.rs",
                "client.items()",
            ),
        ];
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn tags(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| tag.to_string()).collect()
    }

    #[test]
    fn the_table_joins_kicad_copperpour_the_live_tests_and_the_outcomes() {
        let dir = copperpour("10.0.8");
        let live = "PCB Editor, KiCad 10.0.8, Linux x86_64
FlipItems AS_BUSY flip_component
FlipItems AS_BUSY test:turning
GetItems AS_BUSY place_component
GetItems AS_OK test:moving
GetItems AS_OK edit_component
";
        let tags = tags(&["10.0.8", "11.0.0"]);
        assert_eq!(
            table(dir.path(), dir.path(), live, &tags).unwrap(),
            "Copperpour supports KiCad 10.0.8 to 10.0.8. Compared: 10.0.8, 11.0.0.

### To decide (9)

- `GetNets` (KiCad 11.0.0): blocks the release
- `GetTitle` (KiCad 10.0.8): no outcome **This stops a release.**
- `board.types.Pad 1` (KiCad 11.0.0): no outcome
- `board.types.Pad 2` (KiCad 11.0.0): no outcome
- `board.types.Pad 3` (KiCad 11.0.0): no outcome
- `board.types.Pad.Hole 1` (KiCad 11.0.0): no outcome
- `board.types.Pad.Hole 2` (KiCad 11.0.0): no outcome
- `board.types.PadType 0` (KiCad 11.0.0): no outcome
- `board.types.PadType 1` (KiCad 11.0.0): no outcome

### Outcomes that nothing needs (1)

- `GetItems`

### API commands (5)

A handler, named by KiCad's class for it, doesn't prove that the command works. Files are \
             given without `crates/copperpour-` and `src/`.

Live tests: PCB Editor, KiCad 10.0.8, Linux x86_64.

| Command | Handler since | Answer | Vendored | Sent by | Called in | Live | Outcome |
|---|---|---|---|---|---|---|---|
| FlipItems | 11.0.0: footprint, pcb | Empty |  | `flip` | tools-pcb/tools/drc.rs | `flip_component`: AS_BUSY |  |
| GetItems | 10.0.8, gone in 11.0.0: sch<br>10.0.8: pcb<br>11.0.0: footprint | GetItemsResponse |  | `items` | tools-pcb/tools/drc.rs | `edit_component` | waiting |
| GetLibraryItems | 11.0.0: libraries, sch_libraries | Items |  |  |  |  | deferred |
| GetNets | 11.0.0: sch | NetsResponse |  |  |  |  | blocks the release |
| GetTitle | 10.0.8: pcb<br>11.0.0: footprint | Title | yes |  |  |  |  |

### Changes to the vendored protocol (8)

| Change | Since | Outcome |
|---|---|---|
| board.types.Line: message gone | 11.0.0 | deferred |
| board.types.Pad 1: int32 size -> board.types.Distance size | 11.0.0 |  |
| board.types.Pad 2: int32 drill gone | 11.0.0 |  |
| board.types.Pad 3: repeated string notes | 11.0.0 |  |
| board.types.Pad.Hole 1: int32 x -> optional int32 x | 11.0.0 |  |
| board.types.Pad.Hole 2: int32 y | 11.0.0 |  |
| board.types.PadType 0: PT_PTH -> PT_PTH, PT_THROUGH | 11.0.0 |  |
| board.types.PadType 1: PT_SMD | 11.0.0 |  |
"
        );
    }

    #[test]
    fn a_release_stops_on_what_is_undecided_or_blocks_it() {
        let dir = copperpour("11.0.0");
        let stops = |tags_: &[&str]| stops(dir.path(), dir.path(), &tags(tags_));
        let undecided = stops(&["10.0.8", "11.0.0"]).unwrap();
        assert_eq!(undecided.len(), 9, "{undecided:#?}");
        assert_eq!(undecided[0], "`GetNets` (KiCad 11.0.0): blocks the release");
        assert_eq!(undecided[1], "`GetTitle` (KiCad 10.0.8): no outcome");
        assert_eq!(
            undecided[2],
            "`board.types.Pad 1` (KiCad 11.0.0): no outcome"
        );
        for short in [["10.0.8"], ["11.0.0"]] {
            assert_eq!(
                stops(&short).unwrap_err(),
                "the tags must run from 10.0.8 to 11.0.0"
            );
        }

        for (short, lacking) in [("10.0.8", "11.0.0"), ("11.0.0", "the vendored 10.0.8")] {
            let refusal = table(dir.path(), dir.path(), "", &tags(&[short])).unwrap_err();
            assert_eq!(refusal, format!("the tags lack {lacking}"));
        }

        let names = undecided.iter().map(|line| line.split('`').nth(1).unwrap());
        let names: Vec<&str> = names.collect();
        let decided = format!(
            "[[outcome]]\nis = \"waiting\"\nwhy = \"KiCad 11\"\nnames = {names:?}\n
             [[outcome]]\nis = \"not exposed\"\nwhy = \"No\"
             names = [\"GetLibraryItems\", \"board.types.Line\"]"
        );
        std::fs::write(dir.path().join(OUTCOMES), decided).unwrap();
        assert!(stops(&["10.0.8", "11.0.0"]).unwrap().is_empty());
    }

    #[test]
    fn an_outcome_that_says_too_little_or_twice_is_refused() {
        let dir = copperpour("11.0.0");
        let group = |is: &str, why: &str, names: &str| {
            format!("[[outcome]]\nis = {is:?}\nwhy = {why:?}\nnames = [{names}]\n")
        };
        let waiting = group("waiting", "KiCad 11", "\"GetNets\"");
        for (text, refusal) in [
            (
                group("adopted", "It is sent", "\"GetNets\""),
                "\"adopted\" is none of",
            ),
            (group("waiting", "", "\"GetNets\""), "needs names and a why"),
            (group("waiting", "KiCad 11", ""), "needs names and a why"),
            (waiting.repeat(2), "\"GetNets\" has two outcomes"),
        ] {
            std::fs::write(dir.path().join(OUTCOMES), text).unwrap();
            let error = decided(dir.path()).unwrap_err();
            assert!(error.contains(refusal), "{error}");
        }
    }

    /// Copperpour's own file. What it is still to decide only KiCad's releases tell.
    #[test]
    fn no_command_that_copperpour_sends_has_an_outcome() {
        let root = crate::repo_root();
        let outcomes = decided(&root).unwrap();
        let sent = senders(&root, |name| outcomes.contains_key(name)).unwrap();
        assert!(sent.is_empty(), "delete these from {OUTCOMES}: {sent:#?}");
    }
}
