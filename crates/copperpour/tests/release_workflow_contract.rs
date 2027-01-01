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
fn every_workflow_is_valid_yaml() {
    // mcp-registry.yml runs only on a release, so PR CI can't show that it's broken.
    let directory = repository_root().join(".github/workflows");
    for entry in std::fs::read_dir(directory).expect("workflows directory must be readable") {
        let name = entry.expect("workflow entry must be readable").file_name();
        let name = name.to_str().expect("workflow names must be UTF-8");
        assert!(
            workflow(name)["jobs"].is_object(),
            "{name} must define jobs"
        );
    }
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
            "kicad-outcomes",
            "build",
            "pcm-package",
            "pcm-submission-metadata",
            "mcp-registry-metadata"
        ]),
        "the release publication job must require real-KiCad acceptance, current doc counts, the KiCad API's outcomes and every artifact job"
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

/// linux-aarch64.yml is Check & Test only, as macos.yml is: the release
/// artifacts are built by release.yml, whose publish job is their only
/// writer (#848).
#[test]
fn linux_aarch64_workflow_is_check_only_without_write_access() {
    let linux = workflow("linux-aarch64.yml");

    assert_eq!(
        linux["permissions"],
        serde_json::json!({"contents": "read"}),
        "the aarch64 check workflow must not hold write access"
    );
    let jobs = linux["jobs"]
        .as_object()
        .expect("linux-aarch64.yml must have jobs");
    assert!(
        !jobs.contains_key("build"),
        "release artifacts belong to release.yml, not a second tag-triggered workflow"
    );
    assert_eq!(
        jobs["check"]["runs-on"], "ubuntu-24.04-arm",
        "PR and main checks run on the arm64 runner"
    );
    assert!(
        linux["on"]["push"]["tags"].is_null(),
        "a v* tag must not start a second, separate release-artifact run"
    );
    assert_eq!(
        linux["on"]["push"]["branches"],
        serde_json::json!(["main"]),
        "Check & Test runs on pushes to main"
    );
    assert_eq!(
        linux["on"]["pull_request"]["branches"],
        serde_json::json!(["main"]),
        "Check & Test runs on pull requests to main"
    );
    for (name, job) in jobs {
        assert!(
            job["permissions"].is_null()
                || job["permissions"] == serde_json::json!({"contents": "read"}),
            "{name} must not override the read-only top level with write access"
        );
    }
}

/// The Linux aarch64 release artifacts are built on the glibc baseline, the
/// builders hold no write access, the Linux x86_64 and aarch64 zips merge into
/// one dual-arch Linux zip, submission metadata lists all three per-OS zips,
/// and the release job filters out intermediate single-arch Linux artifacts
/// (#848, #1712).
#[test]
fn release_builds_linux_aarch64_without_write_access_and_publishes_per_os_zips() {
    let release = workflow("release.yml");

    for job in ["build", "pcm-package"] {
        assert_eq!(
            release["jobs"][job]["permissions"],
            serde_json::json!({"contents": "read"}),
            "{job} builds artifacts without write access"
        );
    }
    let matrix = |job: &str, key: &str, value: &str| {
        release["jobs"][job]["strategy"]["matrix"]["include"]
            .as_array()
            .unwrap_or_else(|| panic!("{job} must have a matrix"))
            .iter()
            .find(|entry| entry[key] == value)
            .unwrap_or_else(|| panic!("{job} matrix must include {key}={value}"))
            .clone()
    };
    assert_eq!(
        matrix("build", "target", "aarch64-unknown-linux-gnu")["os"],
        "ubuntu-22.04-arm",
        "the aarch64 build uses the glibc 2.35 runner, as the x86_64 Linux build does"
    );
    assert_eq!(
        matrix("pcm-package", "platform", "linux-aarch64")["os"],
        "ubuntu-22.04-arm",
        "the aarch64 PCM and .mcpb packages are built natively on the glibc baseline runner"
    );

    let glibc = release["jobs"]["build"]["steps"]
        .as_array()
        .expect("build steps must be an array")
        .iter()
        .find(|step| step["name"] == "Check the glibc the aarch64 binary needs")
        .expect("the aarch64 build must check the glibc it needs");
    assert_eq!(
        glibc["if"], "matrix.target == 'aarch64-unknown-linux-gnu'",
        "the glibc check gates only the aarch64 build"
    );
    assert!(
        glibc["run"].as_str().is_some(),
        "glibc check must have a shell script"
    );

    let pcm_steps = release["jobs"]["pcm-package"]["steps"]
        .as_array()
        .expect("PCM package steps must be an array");
    let assemble = pcm_steps
        .iter()
        .find(|step| step["name"] == "Assemble PCM package (Linux)")
        .expect("release workflow must assemble the Linux PCM packages");
    assert!(
        assemble["if"]
            .as_str()
            .expect("assemble step must have a condition")
            .contains("linux-aarch64"),
        "the Linux assemble step must also build the aarch64 PCM package"
    );
    let linux_upload = pcm_steps
        .iter()
        .find(|step| step["name"] == "Upload PCM artifact (Linux arch input for dual-arch merge)")
        .expect("Linux single-arch zips must be uploaded as staging artifacts");
    assert_eq!(
        linux_upload["with"]["name"], "staging-pcm-${{ matrix.platform }}",
        "single-arch Linux zips must use a staging artifact name outside copperpour-*"
    );
    let mcpb = pcm_steps
        .iter()
        .find(|step| step["name"] == "Assemble and validate Claude Desktop (.mcpb) package")
        .expect("release workflow must assemble the .mcpb packages")["run"]
        .as_str()
        .expect(".mcpb step must have a shell script")
        .to_string();
    assert!(
        mcpb.contains("linux-aarch64)") && mcpb.contains("suffix=\"linux-aarch64\""),
        "the .mcpb step must select the aarch64 binary and name its bundle for linux-aarch64"
    );

    let sub_steps = release["jobs"]["pcm-submission-metadata"]["steps"]
        .as_array()
        .expect("submission metadata steps must be an array");
    let merge = sub_steps
        .iter()
        .find(|step| step["name"] == "Write submission metadata")
        .and_then(|step| step["run"].as_str())
        .expect("release workflow must write the submission metadata");
    for expected in [
        "dist-linux/copperpour-pcm-v\"$version\"-linux.zip",
        "dist-linux/copperpour-pcm-v\"$version\"-linux-aarch64.zip",
        "\"merged/copperpour-pcm-v$version-linux.zip\"",
        "\"dist/copperpour-pcm-v$version-macos.zip\"",
        "\"dist/copperpour-pcm-v$version-windows.zip\"",
    ] {
        assert!(
            merge.contains(expected),
            "submission metadata step must reference {expected}"
        );
    }
    assert!(
        !merge.contains("-*.zip"),
        "a glob could mix single-arch and dual-arch zips"
    );
    let dual_arch_upload = sub_steps
        .iter()
        .find(|step| step["name"] == "Upload the dual-arch Linux PCM zip")
        .expect("submission metadata job must upload the dual-arch Linux PCM zip");
    assert_eq!(
        dual_arch_upload["with"]["name"], "copperpour-pcm-linux",
        "dual-arch Linux zip must be uploaded under copperpour-pcm-linux"
    );

    let release_download = release["jobs"]["release"]["steps"]
        .as_array()
        .expect("release steps must be an array")
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .is_some_and(|uses| uses.starts_with("actions/download-artifact@"))
        })
        .expect("release job must download artifacts");
    assert_eq!(
        release_download["with"]["pattern"], "copperpour-*",
        "release job must exclude staging-pcm-linux* so single-arch zips cannot overwrite the dual-arch Linux zip"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn aarch64_glibc_check_enforces_ceiling_and_requires_glibc_symbols() {
    use std::os::unix::fs::PermissionsExt;

    let release = workflow("release.yml");
    let binary_name = release["env"]["BINARY_NAME"]
        .as_str()
        .expect("release.yml must define env.BINARY_NAME");
    let glibc_script = release["jobs"]["build"]["steps"]
        .as_array()
        .expect("build steps must be an array")
        .iter()
        .find(|step| step["name"] == "Check the glibc the aarch64 binary needs")
        .and_then(|step| step["run"].as_str())
        .expect("glibc check must have a shell script");
    assert!(
        glibc_script.contains("${{ matrix.target }}"),
        "glibc check must target the matrix triple"
    );
    let script = glibc_script.replace("${{ matrix.target }}", "aarch64-unknown-linux-gnu");

    let stub_dir = tempfile::TempDir::new().unwrap();
    let stub_path = stub_dir.path().join("objdump");
    let stub_body = format!(
        "#!/bin/sh\nif [ \"$#\" -ne 2 ] || [ \"$1\" != \"-T\" ] || [ \"$2\" != \"target/aarch64-unknown-linux-gnu/release/{binary_name}\" ]; then\n  echo \"unexpected objdump args: $*\" >&2\n  exit 2\nfi\nprintf '%s' \"$MOCK_OBJDUMP_OUTPUT\"\n"
    );
    std::fs::write(&stub_path, stub_body).unwrap();
    std::fs::set_permissions(&stub_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let existing_path = std::env::var_os("PATH").unwrap_or_default();
    let path_env = std::env::join_paths(
        std::iter::once(stub_dir.path().to_path_buf()).chain(std::env::split_paths(&existing_path)),
    )
    .unwrap();

    let cases = [
        (
            "GLIBC_2.35 passes",
            "0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.9   memcpy\n\
             0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.17  pthread_create\n\
             0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.35  arc4random\n",
            true,
            "The binary needs GLIBC_2.35",
        ),
        (
            "GLIBC_2.36 boundary passes",
            "0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.17  pthread_create\n\
             0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.36  arc4random\n",
            true,
            "The binary needs GLIBC_2.36",
        ),
        (
            "GLIBC_2.38 exceeds ceiling",
            "0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.17  pthread_create\n\
             0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.35  dlopen\n\
             0000000000000000      DF *UND*\t0000000000000000  GLIBC_2.38  __isoc23_strtol\n",
            false,
            "::error::the binary needs GLIBC_2.38",
        ),
        (
            "non-GLIBC symbols only fails closed",
            "DYNAMIC SYMBOL TABLE:\n\
             0000000000000000      DF *UND*\t0000000000000000  GCC_3.0     _Unwind_Resume\n",
            false,
            "::error::no GLIBC symbols found",
        ),
        (
            "empty objdump output fails closed",
            "",
            false,
            "::error::no GLIBC symbols found",
        ),
    ];

    for (case, output, expect_ok, expected_stdout) in cases {
        let result = Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .env_remove("BASH_ENV")
            .env("PATH", &path_env)
            .env("BINARY_NAME", binary_name)
            .env("MOCK_OBJDUMP_OUTPUT", output)
            .output()
            .expect("Bash must be available to run the glibc check");
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            result.status.success(),
            expect_ok,
            "{case}: stdout={stdout:?} stderr={stderr:?}"
        );
        assert!(
            stdout.contains(expected_stdout),
            "{case}: expected stdout to contain {expected_stdout:?}, got stdout={stdout:?} stderr={stderr:?}"
        );
    }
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
fn release_validates_mcp_registry_server_json_without_publishing() {
    let release = workflow("release.yml");
    let job = &release["jobs"]["mcp-registry-metadata"];

    assert_eq!(
        job["needs"], "pcm-package",
        "MCP Registry metadata hashes the built .mcpb bundles"
    );
    assert_eq!(
        job["permissions"],
        serde_json::json!({"contents": "read"}),
        "release.yml validation job must stay read-only and never hold id-token: write"
    );
    let steps = job["steps"]
        .as_array()
        .expect("mcp-registry-metadata steps must be an array");
    let render = steps
        .iter()
        .find(|step| step["name"] == "Render and locally validate server.json")
        .and_then(|step| step["run"].as_str())
        .expect("release workflow must render server.json");
    assert!(
        render.contains("version=\"${RELEASE_VERSION#v}\""),
        "server.json rendering must use the effective release version shared with dry runs"
    );
    for expected in [
        "\"dist-mcpb/copperpour-v$version-windows-x86_64.mcpb\"",
        "\"dist-mcpb/copperpour-v$version-macos-universal.mcpb\"",
        "\"dist-mcpb/copperpour-v$version-linux-x86_64.mcpb\"",
        "\"dist-mcpb/copperpour-v$version-linux-aarch64.mcpb\"",
    ] {
        assert!(
            render.contains(expected),
            "server.json render step must explicitly reference {expected}"
        );
    }
    assert!(
        !render.contains("-*.mcpb"),
        "a glob could mix unexpected .mcpb files"
    );
    let validate = steps
        .iter()
        .find(|step| step["name"] == "Validate server.json with mcp-publisher")
        .and_then(|step| step["run"].as_str())
        .expect("release workflow must run mcp-publisher validate");
    assert!(
        validate.contains("mcp-publisher validate mcp-registry/server.json"),
        "release workflow must validate the rendered server.json with mcp-publisher"
    );
    assert!(
        validate.contains("::warning::") && !validate.contains("exit 1"),
        "a registry outage must warn, not block the release"
    );
    assert_ne!(
        job["continue-on-error"], true,
        "the offline server.json checks must block a release"
    );
    for step in steps {
        let optional = step["name"] == "Install mcp-publisher";
        assert_eq!(
            step["continue-on-error"] == true,
            optional,
            "only the live registry check may fail without blocking a release: {step}"
        );
        assert!(
            !optional || step["timeout-minutes"].is_u64(),
            "a stalled download must not use up the job's own timeout"
        );
    }
    for step in steps {
        if let Some(script) = step["run"].as_str() {
            assert!(
                !script.contains("mcp-publisher login")
                    && !script.contains("mcp-publisher publish"),
                "release.yml must never authenticate or publish to the MCP Registry"
            );
        }
    }
    let upload = steps
        .iter()
        .find(|step| step["name"] == "Upload validated server.json artifact")
        .expect("mcp-registry-metadata must upload server.json under a staging artifact name");
    assert_eq!(
        upload["with"]["name"], "staging-mcp-registry-server-json",
        "server.json staging artifact must stay outside copperpour-* release assets"
    );
}

#[test]
fn workflows_do_not_depend_on_node20_setup_protoc() {
    for name in [
        "ci.yml",
        "e2e-kicad.yml",
        "release.yml",
        "linux-aarch64.yml",
    ] {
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

#[test]
fn binstall_metadata_matches_release_archive_layout() {
    let root = repository_root();
    let workspace_toml: toml::Value = toml::from_str(
        &std::fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml"),
    )
    .expect("parse root Cargo.toml");
    let pkg_toml: toml::Value = toml::from_str(
        &std::fs::read_to_string(root.join("crates/copperpour/Cargo.toml"))
            .expect("read crates/copperpour/Cargo.toml"),
    )
    .expect("parse crates/copperpour/Cargo.toml");

    let repo = workspace_toml["workspace"]["package"]["repository"]
        .as_str()
        .expect("[workspace.package].repository must be set");
    assert_eq!(
        repo, "https://github.com/Copperpour/Copperpour",
        "[workspace.package].repository must point to the canonical repository URL without a trailing slash"
    );
    assert_eq!(
        pkg_toml["package"]["repository"]["workspace"].as_bool(),
        Some(true),
        "crates/copperpour must inherit repository from the workspace"
    );

    let pkg_name = pkg_toml["package"]["name"]
        .as_str()
        .expect("package.name must be set");
    let version = workspace_toml["workspace"]["package"]["version"]
        .as_str()
        .expect("workspace.package.version must be set");
    let bin_name = pkg_toml["bin"]
        .as_array()
        .and_then(|bins| bins.first())
        .and_then(|bin| bin["name"].as_str())
        .expect("crates/copperpour must declare [[bin]] name");

    let binstall = pkg_toml["package"]["metadata"]["binstall"]
        .as_table()
        .expect("[package.metadata.binstall] must be configured");
    let base_pkg_url = binstall
        .get("pkg-url")
        .and_then(toml::Value::as_str)
        .expect("binstall.pkg-url must be a string");
    let base_pkg_fmt = binstall
        .get("pkg-fmt")
        .and_then(toml::Value::as_str)
        .expect("binstall.pkg-fmt must be a string");
    let base_bin_dir = binstall
        .get("bin-dir")
        .and_then(toml::Value::as_str)
        .expect("binstall.bin-dir must be a string");
    let overrides = binstall.get("overrides").and_then(toml::Value::as_table);

    let release = workflow("release.yml");
    let workflow_binary = release["env"]["BINARY_NAME"]
        .as_str()
        .expect("release.yml must define env.BINARY_NAME");
    assert_eq!(
        workflow_binary, bin_name,
        "release.yml env.BINARY_NAME must match [[bin]].name"
    );
    let label_expr = release["env"]["RELEASE_ARTIFACT_LABEL"]
        .as_str()
        .expect("release.yml must define env.RELEASE_ARTIFACT_LABEL");
    assert!(
        label_expr.ends_with("|| github.ref_name }}"),
        "tag releases must label archives with github.ref_name (v{{version}}), got {label_expr}"
    );

    let build_steps = release["jobs"]["build"]["steps"]
        .as_array()
        .expect("build steps must be an array");
    let unix_step = build_steps
        .iter()
        .find(|step| step["name"] == "Package (Unix)")
        .expect("release.yml must have Package (Unix)");
    let win_step = build_steps
        .iter()
        .find(|step| step["name"] == "Package (Windows)")
        .expect("release.yml must have Package (Windows)");
    assert_eq!(
        unix_step["if"], "runner.os != 'Windows'",
        "Package (Unix) condition changed"
    );
    assert_eq!(
        win_step["if"], "runner.os == 'Windows'",
        "Package (Windows) condition changed"
    );
    let unix_pack = unix_step["run"]
        .as_str()
        .expect("Package (Unix) must have a shell script");
    let win_pack = win_step["run"]
        .as_str()
        .expect("Package (Windows) must have a shell script");
    assert!(
        unix_pack.contains(
            "tar czf ../../../${{ env.BINARY_NAME }}-${{ env.RELEASE_ARTIFACT_LABEL }}-${{ matrix.target }}.tar.gz ${{ env.BINARY_NAME }}"
        ),
        "Package (Unix) archive layout changed: {unix_pack}"
    );
    assert!(
        win_pack.contains(
            "Compress-Archive -Path \"${{ env.BINARY_NAME }}.exe\" -DestinationPath \"../../../${{ env.BINARY_NAME }}-${{ env.RELEASE_ARTIFACT_LABEL }}-${{ matrix.target }}.zip\""
        ),
        "Package (Windows) archive layout changed: {win_pack}"
    );

    let matrix = release["jobs"]["build"]["strategy"]["matrix"]["include"]
        .as_array()
        .expect("release.yml build matrix must be an array");
    assert!(!matrix.is_empty(), "release.yml build matrix is empty");

    let mut matrix_targets = std::collections::BTreeSet::new();
    for entry in matrix {
        let target = entry["target"]
            .as_str()
            .expect("matrix entry must have target");
        let os = entry["os"].as_str().expect("matrix entry must have os");
        let archive = entry["archive"]
            .as_str()
            .expect("matrix entry must have archive");
        assert_eq!(
            os.starts_with("windows-"),
            archive == "zip",
            "matrix os {os} and archive {archive} disagree for {target}"
        );
        matrix_targets.insert(target);

        let target_override = overrides
            .and_then(|map| map.get(target))
            .and_then(toml::Value::as_table);
        let pkg_url_tmpl = target_override
            .and_then(|tbl| tbl.get("pkg-url"))
            .and_then(toml::Value::as_str)
            .unwrap_or(base_pkg_url);
        let pkg_fmt = target_override
            .and_then(|tbl| tbl.get("pkg-fmt"))
            .and_then(toml::Value::as_str)
            .unwrap_or(base_pkg_fmt);
        let bin_dir_tmpl = target_override
            .and_then(|tbl| tbl.get("bin-dir"))
            .and_then(toml::Value::as_str)
            .unwrap_or(base_bin_dir);

        let (expected_fmt, binary_ext) = match archive {
            "tar.gz" => ("tgz", ""),
            "zip" => ("zip", ".exe"),
            other => panic!("unsupported release archive format {other:?} for {target}"),
        };
        let render = |tmpl: &str| {
            let rendered = tmpl
                .replace("{ repo }", repo)
                .replace("{ version }", version)
                .replace("{ name }", pkg_name)
                .replace("{ target }", target)
                .replace("{ bin }", bin_name)
                .replace("{ binary-ext }", binary_ext);
            assert!(
                !rendered.contains('{') && !rendered.contains('}'),
                "unresolved template placeholder in {rendered:?} for {target}"
            );
            rendered
        };

        let expected_url = format!(
            "{repo}/releases/download/v{version}/{workflow_binary}-v{version}-{target}.{archive}"
        );
        assert_eq!(pkg_fmt, expected_fmt, "pkg-fmt mismatch for {target}");
        assert_eq!(
            render(pkg_url_tmpl),
            expected_url,
            "pkg-url mismatch for {target}"
        );
        assert_eq!(
            render(bin_dir_tmpl),
            format!("{workflow_binary}{binary_ext}"),
            "bin-dir mismatch for {target}"
        );
    }

    if let Some(overrides) = overrides {
        for override_target in overrides.keys() {
            assert!(
                matrix_targets.contains(override_target.as_str()),
                "binstall override {override_target} does not match any release.yml build target"
            );
        }
    }
}

#[test]
fn workspace_package_homepage_is_inherited_by_all_members() {
    let root = repository_root();
    let workspace_toml: toml::Value = toml::from_str(
        &std::fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml"),
    )
    .expect("parse root Cargo.toml");

    let homepage = workspace_toml["workspace"]["package"]["homepage"]
        .as_str()
        .expect("[workspace.package].homepage must be set");
    assert_eq!(
        homepage, "https://copperpour.org",
        "[workspace.package].homepage must point to the canonical website URL without a trailing slash"
    );

    let members = workspace_toml["workspace"]["members"]
        .as_array()
        .expect("[workspace].members must be an array");
    assert!(!members.is_empty(), "[workspace].members must not be empty");
    for member in members {
        let member_dir = member
            .as_str()
            .expect("workspace member path must be a string");
        let manifest_path = root.join(member_dir).join("Cargo.toml");
        let manifest: toml::Value = toml::from_str(
            &std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|e| panic!("read {}: {e}", manifest_path.display())),
        )
        .unwrap_or_else(|e| panic!("parse {}: {e}", manifest_path.display()));
        assert_eq!(
            manifest["package"]["homepage"]["workspace"].as_bool(),
            Some(true),
            "{member_dir}/Cargo.toml must inherit homepage from the workspace"
        );
    }
}

#[test]
fn site_index_declares_canonical_and_open_graph_metadata() {
    let root = repository_root();
    let html = std::fs::read_to_string(root.join("site/index.html")).expect("read site/index.html");
    let (_, after_head_open) = html.split_once("<head>").expect("site must have <head>");
    let (head, _) = after_head_open
        .split_once("</head>")
        .expect("site must close <head>");
    // Drop comments, so a commented-out tag does not count.
    let active_head: String = head
        .split("<!--")
        .enumerate()
        .map(|(index, part)| match index {
            0 => part,
            _ => part.split_once("-->").map_or("", |(_, rest)| rest),
        })
        .collect();
    let expected = [
        r#"<link rel="canonical" href="https://copperpour.org/">"#,
        r#"<meta property="og:type" content="website">"#,
        r#"<meta property="og:url" content="https://copperpour.org/">"#,
        r#"<meta property="og:title" content="Copperpour: AI-assisted PCB design for KiCad 10 and 11">"#,
        r#"<meta property="og:description" content="Copperpour is an open-source KiCad 10 and 11 plugin and MCP server that lets Claude and other AI assistants design schematics and PCBs.">"#,
        r#"<meta property="og:image" content="https://copperpour.org/social-card.png">"#,
        r#"<meta property="og:image:width" content="1200">"#,
        r#"<meta property="og:image:height" content="630">"#,
        r#"<meta property="og:image:alt" content="Copperpour: AI-assisted PCB design for KiCad 10 and 11">"#,
    ];
    for tag in expected {
        assert!(
            active_head.contains(tag),
            "site/index.html <head> must include metadata tag: {tag}"
        );
    }
    // Link previews drop images under 200x200, so check the real size, not just the tags.
    let card = std::fs::read(root.join("site/social-card.png"))
        .expect("site/social-card.png referenced by og:image must exist");
    assert!(
        card.starts_with(b"\x89PNG\r\n\x1a\n"),
        "site/social-card.png must be a PNG"
    );
    // IHDR is always the first chunk: width and height are big-endian at bytes 16 and 20.
    let dimension = |at: usize| u32::from_be_bytes(card[at..at + 4].try_into().unwrap());
    assert_eq!(
        (dimension(16), dimension(20)),
        (1200, 630),
        "site/social-card.png must match og:image:width and og:image:height"
    );
}
