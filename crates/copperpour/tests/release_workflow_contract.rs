//! Release safety depends on a small set of GitHub Actions edges that Rust's
//! compiler cannot see. Keep those edges executable so a workflow cleanup
//! cannot silently make real-KiCad acceptance advisory again (#572).

use std::path::{Path, PathBuf};
use std::process::Command;

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("copperpour crate must live below the repository root")
        .to_path_buf()
}

fn workflow(name: &str) -> serde_json::Value {
    let source = std::fs::read_to_string(repository_root().join(".github/workflows").join(name))
        .unwrap_or_else(|error| panic!("failed to read {name}: {error}"));
    serde_yaml_ng::from_str(&source)
        .unwrap_or_else(|error| panic!("failed to parse {name} as YAML: {error}"))
}

#[test]
fn release_publication_requires_real_kicad_acceptance() {
    let release = workflow("release.yml");

    assert_eq!(
        release["jobs"]["real-kicad-acceptance"]["uses"], "./.github/workflows/e2e-kicad.yml",
        "release.yml must call the real-KiCad acceptance workflow"
    );
    assert_eq!(
        release["jobs"]["release"]["needs"],
        serde_json::json!([
            "real-kicad-acceptance",
            "doc-counts",
            "build",
            "pcm-package",
            "pcm-submission-metadata"
        ]),
        "the release publication job must require real-KiCad acceptance, current doc counts and every artifact job"
    );
}

#[test]
fn a_tag_creates_a_draft_release() {
    let release = workflow("release.yml");
    let mut steps = release["jobs"]["release"]["steps"]
        .as_array()
        .expect("release steps must be an array")
        .iter();
    let lookup = steps
        .find(|step| step["id"] == "release_notes")
        .expect("the release job must look up existing releases");
    let create = steps
        .find(|step| step["name"] == "Create draft GitHub Release")
        .expect("the release job must call the action after the lookup");

    assert_eq!(
        create["with"]["draft"], true,
        "a tag must not publish generated notes before a maintainer writes them"
    );
    assert_eq!(lookup["shell"], "bash", "the lookup needs pipefail");
    assert_eq!(lookup["env"]["GH_TOKEN"], "${{ secrets.GITHUB_TOKEN }}");
    assert_ne!(lookup["continue-on-error"], true);
    assert!(
        create["if"].is_null(),
        "the release action requires prior steps to succeed"
    );
    assert_eq!(
        create["with"]["generate_release_notes"],
        "${{ steps.release_notes.outputs.generate }}"
    );
}

#[test]
fn release_reruns_serialize_by_tag() {
    let release = workflow("release.yml");
    let concurrency = &release["jobs"]["release"]["concurrency"];
    assert_eq!(concurrency["group"], "release-${{ github.ref }}");
    assert_eq!(concurrency["cancel-in-progress"], false);
}

#[test]
#[ignore = "requires Bash and jq; run explicitly in Ubuntu CI"]
fn release_note_lookup_handles_pages_and_errors() {
    let release = workflow("release.yml");
    let lookup = release["jobs"]["release"]["steps"]
        .as_array()
        .expect("release steps must be an array")
        .iter()
        .find(|step| step["id"] == "release_notes")
        .and_then(|step| step["run"].as_str())
        .expect("release notes lookup must have a shell script");
    let script = format!(
        r#"gh() {{
    [[ "$#" == 4 && "$1" == api && "$2" == --paginate && "$3" == --slurp &&
       "$4" == 'repos/owner/repo/releases?per_page=100' ]] || return 2
    printf '%s\n' "$MOCK_PAGES"
    return "$MOCK_STATUS"
}}
{lookup}"#
    );
    let cases = [
        (
            "new tag",
            r#"[[{"tag_name":"v1.2.30"}]]"#,
            "0",
            Some("generate=true\n"),
        ),
        (
            "existing draft on a later page",
            r#"[[{"tag_name":"v1.2.2"}],[{"tag_name":"v1.2.3","draft":true}]]"#,
            "0",
            Some("generate=false\n"),
        ),
        ("failed request with partial pages", "[[]]", "1", None),
    ];
    for (case, pages, status, expected) in cases {
        let output = tempfile::NamedTempFile::new().unwrap();
        let result = Command::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script])
            .env_remove("BASH_ENV")
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("GITHUB_REF_NAME", "v1.2.3")
            .env("GITHUB_OUTPUT", output.path())
            .env("MOCK_PAGES", pages)
            .env("MOCK_STATUS", status)
            .output()
            .expect("Bash must be available to run the release lookup");
        assert_eq!(
            result.status.success(),
            expected.is_some(),
            "{case}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(output.path()).unwrap(),
            expected.unwrap_or(""),
            "{case}"
        );
    }
}

#[test]
fn release_workflow_has_a_non_publishing_pre_tag_entry_point() {
    let release = workflow("release.yml");

    assert!(
        release["on"].get("workflow_dispatch").is_some(),
        "maintainers need to exercise the release graph before creating a tag"
    );
    assert_eq!(
        release["jobs"]["release"]["if"],
        "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')",
        "a manual release smoke run must never publish a GitHub release"
    );
}

#[test]
fn release_pcm_validation_uses_the_effective_release_version() {
    let release = workflow("release.yml");
    let validation = release["jobs"]["pcm-package"]["steps"]
        .as_array()
        .expect("PCM package steps must be an array")
        .iter()
        .find(|step| step["name"] == "Validate PCM package against KiCAD schema (release gate)")
        .expect("release workflow must validate PCM packages");
    let script = validation["run"]
        .as_str()
        .expect("PCM validation step must have a shell script");

    assert!(
        script.contains("version=\"${RELEASE_VERSION#v}\""),
        "PCM validation must use the effective version shared by tag and dry-run builds"
    );
    assert!(
        !script.contains("GITHUB_REF_NAME"),
        "a workflow_dispatch run uses the main branch ref, not the synthetic package version"
    );
}

#[test]
fn pcm_submission_metadata_uses_the_effective_release_version() {
    let release = workflow("release.yml");
    let job = &release["jobs"]["pcm-submission-metadata"];

    assert_eq!(
        job["needs"], "pcm-package",
        "submission metadata hashes the built PCM zips"
    );
    let script = job["steps"]
        .as_array()
        .expect("submission metadata steps must be an array")
        .iter()
        .find(|step| step["name"] == "Write submission metadata")
        .and_then(|step| step["run"].as_str())
        .expect("release workflow must write the submission metadata");
    assert!(
        script.contains("version=\"${RELEASE_VERSION#v}\""),
        "submission metadata must name the version the zips were built with"
    );
}

#[test]
fn workflows_do_not_depend_on_node20_setup_protoc() {
    for name in ["ci.yml", "e2e-kicad.yml", "release.yml"] {
        let source =
            std::fs::read_to_string(repository_root().join(".github/workflows").join(name))
                .unwrap_or_else(|error| panic!("failed to read {name}: {error}"));

        assert!(
            !source.contains("arduino/setup-protoc"),
            "{name} must not reintroduce the Node-20 setup-protoc action"
        );
        assert!(
            source.contains("tool: protoc@3.23.4") && source.contains("fallback: none"),
            "{name} must install the reviewed protoc version without an unreviewed fallback"
        );
    }
}

#[test]
fn real_kicad_workflow_remains_reusable_and_opt_in_for_pull_requests() {
    let e2e = workflow("e2e-kicad.yml");

    let triggers = &e2e["on"];
    assert!(
        triggers.get("workflow_call").is_some(),
        "the release workflow needs a reusable real-KiCad workflow"
    );
    assert_eq!(
        triggers["pull_request"]["types"],
        serde_json::json!(["labeled"]),
        "the pull-request entry point must react only to label events"
    );
    for job in ["e2e", "e2e-macos", "live-ipc"] {
        assert_eq!(
            e2e["jobs"][job]["if"],
            "github.event_name != 'pull_request' || github.event.label.name == 'run:e2e-kicad'",
            "pull requests must run real-KiCad job {job} only through the run:e2e-kicad label"
        );
    }
    assert!(
        triggers.get("schedule").is_some() && triggers.get("workflow_dispatch").is_some(),
        "weekly and manual real-KiCad entry points must remain available"
    );
}
