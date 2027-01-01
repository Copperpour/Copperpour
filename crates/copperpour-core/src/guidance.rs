//! Embedded MCP guidance and read-only installed-guidance drift reporting.

mod bundle;
pub use bundle::{OPERATING_RULES_SKILL, SKILLS, SkillManifest};

use serde_json::Value;

/// Build commit captured by `build.rs` (from `COPPERPOUR_BUILD_COMMIT` or
/// `.git/HEAD`), shared with the installer so dev-build install markers and
/// drift notices can be distinguished from releases and from one another (#698).
pub const BUILD_COMMIT: Option<&str> = option_env!("COPPERPOUR_BUILD_COMMIT");

/// Where `build.rs` found [`BUILD_COMMIT`]: `git_head` for a build from a Git
/// checkout, `build_environment` when the builder passed
/// `COPPERPOUR_BUILD_COMMIT`, as the release jobs do (#698).
pub const BUILD_COMMIT_SOURCE: Option<&str> = option_env!("COPPERPOUR_BUILD_COMMIT_SOURCE");

/// Short build identifier for `--version`, install markers, `status`, drift
/// notices, and Sentry issue reports. A dev build appends `+<8-char-commit>`
/// so builds on the same crate version (e.g. `0.19.0`) are told apart from
/// releases and from one another while staying a valid SemVer build-metadata
/// token (#698, #1346).
pub fn format_build_version(pkg_version: &str, dev_commit: Option<&str>) -> String {
    let short = dev_commit
        .map(str::trim)
        .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|c| &c[..c.len().min(8)]);
    match short {
        Some(short) => format!("{pkg_version}+{}", short.to_ascii_lowercase()),
        None => pkg_version.to_string(),
    }
}

/// A dev build is one whose commit `build.rs` read from `.git/HEAD`. Release
/// builders pass `COPPERPOUR_BUILD_COMMIT` (`release.yml`), and a build
/// without Git metadata (Nix) has no commit, so both keep the bare
/// `<version>`.
pub fn dev_build_commit<'a>(source: Option<&str>, commit: Option<&'a str>) -> Option<&'a str> {
    if source == Some("git_head") {
        commit
    } else {
        None
    }
}

/// Build version label for the running binary: `<version>+<8-char-sha>` for
/// a Git checkout build, or `<version>` for a release or metadata-free build.
pub fn build_version_label() -> String {
    format_build_version(
        env!("CARGO_PKG_VERSION"),
        dev_build_commit(BUILD_COMMIT_SOURCE, BUILD_COMMIT),
    )
}

pub use copperpour_tool_api::hooks::GuidanceProbe;
pub(crate) use copperpour_tool_api::hooks::ResourceRequestError;

/// Small, always-present rules; full workflows are fetched on demand.
#[cfg(feature = "issue-reporting")]
pub const SESSION_RULES: &str = "Copperpour operating rules for KiCad work:\n\
Route every design modification through Copperpour MCP tools. Never hand-edit \
.kicad_sch, .kicad_pcb, .kicad_pro, .kicad_sym, .kicad_mod, fp-lib-table or \
sym-lib-table with text/file tools. Discover tools with list_toolboxes and \
load_toolset; if the required MCP capability is unavailable, stop and report it \
instead of editing source files. Prefer tool exports for analysis. PCB IPC \
operations need the exact board open in KiCad with IPC enabled; saved-file \
schematic operations do not require the GUI.\n\
Before mutations, dependent checks, retries or completion claims, read \
copperpour/references/reliability-contract.md through get_guidance. Bind the \
requested document and distinguish live-editor evidence from saved files using \
board_source, sources, and source_evidence. Await \
state-changing prerequisites, inspect errors and per-item outcomes, and verify \
results by readback. A successful call alone is not proof that a change applied \
or a check ran. After a partial or uncertain mutation, inspect what happened \
before retrying; do not repeat already-applied work or replace missing evidence \
with zero findings.\n\
Use get_guidance with no arguments to list this build's skills and references, \
then read an exact listed path (start with copperpour/SKILL.md). The same content \
is available as copperpour://guidance/ resources. Server guidance needs no init \
or local skill installation; init remains opt-in for native skills and hooks. \
When initialize instructions or a tool result includes a guidance_notice, you \
must surface that notice in your reply to the user and ask them to run the \
reported init command.\n\
When you hit a Copperpour bug (wrong result, unexplained refusal, crash) or a \
missing tool/argument, offer to file it via report_issue, showing the user the \
exact text first and never sending without their approval. When a tool result \
includes a pending_reports notice, show the user \
each report's summary and exact payload and ask them to choose: send \
(report_issue), discard (discard_pending_reports), always send \
(report_issue with always_send: true, which sends any reports still pending \
and future ones automatically), or never ask \
(discard_pending_reports with never_ask: true). Never send pending reports \
without the user's answer.";

/// Small, always-present rules; full workflows are fetched on demand.
#[cfg(not(feature = "issue-reporting"))]
pub const SESSION_RULES: &str = "Copperpour operating rules for KiCad work:\n\
Route every design modification through Copperpour MCP tools. Never hand-edit \
.kicad_sch, .kicad_pcb, .kicad_pro, .kicad_sym, .kicad_mod, fp-lib-table or \
sym-lib-table with text/file tools. Discover tools with list_toolboxes and \
load_toolset; if the required MCP capability is unavailable, stop and report it \
instead of editing source files. Prefer tool exports for analysis. PCB IPC \
operations need the exact board open in KiCad with IPC enabled; saved-file \
schematic operations do not require the GUI.\n\
Before mutations, dependent checks, retries or completion claims, read \
copperpour/references/reliability-contract.md through get_guidance. Bind the \
requested document and distinguish live-editor evidence from saved files using \
board_source, sources, and source_evidence. Await \
state-changing prerequisites, inspect errors and per-item outcomes, and verify \
results by readback. A successful call alone is not proof that a change applied \
or a check ran. After a partial or uncertain mutation, inspect what happened \
before retrying; do not repeat already-applied work or replace missing evidence \
with zero findings.\n\
Use get_guidance with no arguments to list this build's skills and references, \
then read an exact listed path (start with copperpour/SKILL.md). The same content \
is available as copperpour://guidance/ resources. Server guidance needs no init \
or local skill installation; init remains opt-in for native skills and hooks. \
When initialize instructions or a tool result includes a guidance_notice, you \
must surface that notice in your reply to the user and ask them to run the \
reported init command.";

pub fn session_instructions(notice: Option<&str>) -> String {
    match notice {
        Some(notice) if !notice.is_empty() => format!("{SESSION_RULES}\n\n{notice}"),
        _ => SESSION_RULES.to_owned(),
    }
}

/// [`session_instructions`] for MCP `2026-07-28`, where nothing loads toolsets.
/// The bundled guidance names `load_toolset`, so say what stands in for it.
pub fn modern_instructions(notice: Option<&str>) -> String {
    session_instructions(notice).replacen(
        "Discover tools with list_toolboxes and load_toolset;",
        "Call the tools in your tool list by name. The list is fixed: skip load_toolset, \
         unload_toolset and get_active_toolsets where guidance names them. Discover tools \
         with find_tools and run one that is not in your tool list with call_tool;",
        1,
    )
}

const URI_PREFIX: &str = "copperpour://guidance/";

struct Document {
    path: String,
    text: &'static str,
}

fn documents() -> impl Iterator<Item = Document> {
    SKILLS.iter().flat_map(skill_documents)
}

fn skill_documents(skill: &'static SkillManifest) -> impl Iterator<Item = Document> {
    std::iter::once(Document {
        path: format!("{}/SKILL.md", skill.name),
        text: skill.content,
    })
    .chain(skill.references.iter().map(|(name, text)| Document {
        path: format!("{}/references/{name}", skill.name),
        text,
    }))
}

fn resource_list(include_paths: bool) -> Value {
    serde_json::json!({"resources": documents().map(|doc| {
        let mut resource = serde_json::json!({
            "uri": format!("{URI_PREFIX}{}", doc.path),
            "name": doc.path,
            "mimeType": "text/markdown"
        });
        if include_paths {
            resource["path"] = serde_json::json!(doc.path);
        }
        resource
    }).collect::<Vec<_>>()})
}

fn resource_content(doc: Document) -> Value {
    serde_json::json!({"contents": [{
        "uri": format!("{URI_PREFIX}{}", doc.path),
        "mimeType": "text/markdown",
        "text": doc.text
    }]})
}

fn invalid_params(message: &str) -> ResourceRequestError {
    ResourceRequestError {
        code: -32602,
        message: message.into(),
        data: None,
    }
}

pub(crate) fn validate_list_params(params: Option<&Value>) -> Result<(), ResourceRequestError> {
    if let Some(params) = params {
        let object = params
            .as_object()
            .ok_or_else(|| invalid_params("Expected an object for resource-list parameters"))?;
        if object.contains_key("cursor") {
            return Err(invalid_params(
                "This static resource catalog has no continuation cursor",
            ));
        }
    }
    Ok(())
}

pub(crate) fn list_resources(params: Option<&Value>) -> Result<Value, ResourceRequestError> {
    validate_list_params(params)?;
    Ok(resource_list(false))
}

pub(crate) fn read_resource(params: Option<&Value>) -> Result<Value, ResourceRequestError> {
    let uri = params
        .and_then(Value::as_object)
        .and_then(|params| params.get("uri"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("resources/read requires a string uri"))?;
    // Exact catalog identity only: no URL decoding, path normalization or file IO.
    documents()
        .find(|doc| uri == format!("{URI_PREFIX}{}", doc.path))
        .map(resource_content)
        .ok_or_else(|| ResourceRequestError {
            code: -32002,
            message: "Guidance resource not found; use resources/list".into(),
            data: Some(serde_json::json!({"uri": uri})),
        })
}

/// One entry of the MCP skills extension (SEP-2640). Clients check every file
/// they read against its digest and size, so both cover the bytes that
/// `resources/read` serves.
fn skill_entry(skill: &'static SkillManifest) -> Value {
    let frontmatter: Value = skill
        .content
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
        .and_then(|(yaml, _)| serde_yaml_ng::from_str(yaml).ok())
        .expect("a bundled SKILL.md starts with YAML frontmatter");
    let resources: Vec<Value> = skill_documents(skill)
        .map(|doc| {
            let digest = copperpour_tool_api::hex::sha256_hex(doc.text.as_bytes());
            serde_json::json!({
                "uri": format!("{URI_PREFIX}{}", doc.path),
                "digest": format!("sha256:{digest}"),
                "size": doc.text.len()
            })
        })
        .collect();
    serde_json::json!({
        "uri": format!("{URI_PREFIX}{}/SKILL.md", skill.name),
        "frontmatter": frontmatter,
        "resources": resources
    })
}

pub(crate) fn list_skills(params: Option<&Value>) -> Result<Value, ResourceRequestError> {
    validate_list_params(params)?;
    Ok(serde_json::json!({"skills": SKILLS.iter().map(skill_entry).collect::<Vec<_>>()}))
}

pub(crate) fn get_skill(params: Option<&Value>) -> Result<Value, ResourceRequestError> {
    let uri = params
        .and_then(|params| params.get("uri"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("skills/get requires a string uri"))?;
    SKILLS
        .iter()
        .find(|skill| uri == format!("{URI_PREFIX}{}/SKILL.md", skill.name))
        .map(|skill| serde_json::json!({"skill": skill_entry(skill)}))
        .ok_or_else(|| invalid_params("Unknown skill; use skills/list"))
}

pub(crate) fn get_guidance(args: &Value) -> crate::mcp::protocol::CallToolResult {
    use crate::mcp::protocol::CallToolResult;
    let Some(object) = args.as_object() else {
        return crate::tools::invalid_arg("arguments", "expected an object");
    };
    if object.keys().any(|key| key != "path") {
        return crate::tools::invalid_arg("arguments", "only path is supported");
    }
    let result = match object.get("path") {
        None => {
            let mut list = resource_list(true);
            list["count"] = serde_json::json!(documents().count());
            list
        }
        Some(value) => {
            let Some(path) = value.as_str() else {
                return crate::tools::invalid_arg("path", "expected an exact bundle-path string");
            };
            let Some(doc) = documents().find(|doc| doc.path == path) else {
                return crate::tools::invalid_arg(
                    "path",
                    "unknown guidance path; call get_guidance with no arguments to list valid paths",
                );
            };
            resource_content(doc)
        }
    };
    CallToolResult::text(result.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::mcp::protocol::JsonRpcResponse;
    use serde_json::json;

    async fn handler() -> McpHandler {
        McpHandler::new(crate::tools::ServerConfig::default())
            .await
            .unwrap()
    }

    async fn request(handler: &McpHandler, method: &str, params: Value) -> JsonRpcResponse {
        handler
            .handle_message(json!({"jsonrpc":"2.0","id":17,"method":method,"params":params}))
            .await
            .unwrap()
    }

    async fn tool(handler: &McpHandler, args: Value) -> Value {
        let reply = request(
            handler,
            "tools/call",
            json!({"name":"get_guidance","arguments":args}),
        )
        .await;
        assert!(reply.error.is_none(), "{reply:?}");
        let result = reply.result.unwrap();
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn guidance_is_available_before_loading_any_toolset_and_without_a_probe() {
        let handler = handler().await;
        for _ in 0..2 {
            let init = request(
                &handler,
                "initialize",
                json!({"clientInfo":{"name":"test-client"}}),
            )
            .await
            .result
            .unwrap();
            let rules = init["instructions"].as_str().unwrap();
            assert!(rules.contains("Never hand-edit"));
            assert!(rules.contains("partial or uncertain mutation"));
            assert!(rules.contains("get_guidance"));
            assert_eq!(init["capabilities"]["resources"], json!({}));
        }
        // Even after the starter kit is unloaded, guidance stays discoverable/callable.
        for name in ["project", "config"] {
            request(
                &handler,
                "tools/call",
                json!({"name":"unload_toolset","arguments":{"name":name}}),
            )
            .await;
        }
        let active = request(
            &handler,
            "tools/call",
            json!({"name":"get_active_toolsets","arguments":{}}),
        )
        .await
        .result
        .unwrap();
        let active: Value =
            serde_json::from_str(active["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(active["active_toolsets"], json!([]));
        let tools = request(&handler, "tools/list", json!({}))
            .await
            .result
            .unwrap();
        assert!(
            tools["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "get_guidance")
        );
        let listed = tool(&handler, json!({})).await;
        assert_eq!(listed["count"], 17);
        assert_eq!(listed["resources"].as_array().unwrap().len(), 17);
        let contents = tool(&handler, json!({"path":"copperpour/SKILL.md"})).await;
        assert_eq!(
            contents["contents"][0]["text"],
            include_str!("../../copperpour/assets/skills/copperpour/SKILL.md")
        );
    }

    #[tokio::test]
    async fn schematic_guidance_serves_live_viewer_workflow_over_mcp() {
        let handler = handler().await;
        let via_tool = tool(&handler, json!({"path":"kicad-schematic/SKILL.md"})).await;
        let text = via_tool["contents"][0]["text"].as_str().unwrap();
        let via_resource = request(
            &handler,
            "resources/read",
            json!({"uri":"copperpour://guidance/kicad-schematic/SKILL.md"}),
        )
        .await
        .result
        .unwrap();
        assert_eq!(via_resource["contents"][0]["text"].as_str(), Some(text));
        for marker in [
            "open_schematic_viewer(schematic, board?, open_browser?)",
            "open_browser: false",
            "[Open schematic viewer](<url>)",
            "before substantive edits",
            "initial root schematic",
            "viewer failure does not block schematic work",
            "public issues, logs, or repository files",
        ] {
            assert!(
                text.contains(marker),
                "served kicad-schematic guidance is missing `{marker}`"
            );
        }
    }

    #[tokio::test]
    async fn board_source_guidance_is_served_over_mcp() {
        let handler = handler().await;
        for (path, markers) in [
            (
                "copperpour/SKILL.md",
                &[
                    "Board Source & Provenance",
                    "board_source",
                    "source_evidence.schematic",
                    "unsafe_file_fallback",
                ][..],
            ),
            (
                "kicad-pcb/SKILL.md",
                &[
                    "board_source",
                    "source_evidence",
                    "source: \"ipc\"",
                    "unsafe_file_fallback",
                ][..],
            ),
            (
                "kicad-review/SKILL.md",
                &[
                    "source_evidence",
                    "source_evidence.schematic",
                    "sync_live_board",
                ][..],
            ),
            (
                "kicad-manufacture/SKILL.md",
                &["source_evidence", "source_evidence.schematic"][..],
            ),
        ] {
            let via_tool = tool(&handler, json!({"path": path})).await;
            let text = via_tool["contents"][0]["text"].as_str().unwrap();
            let via_resource = request(
                &handler,
                "resources/read",
                json!({"uri": format!("{URI_PREFIX}{path}")}),
            )
            .await
            .result
            .unwrap();
            assert_eq!(via_resource["contents"][0]["text"].as_str(), Some(text));
            for marker in markers {
                assert!(
                    text.contains(marker),
                    "served {path} guidance is missing `{marker}`"
                );
            }
        }
    }

    #[tokio::test]
    async fn open_board_guidance_is_served_over_mcp() {
        let handler = handler().await;
        for (path, markers) in [
            (
                "kicad-pcb/SKILL.md",
                &[
                    "open_board(board, display?, timeout_seconds?)",
                    "load_toolset('editor_navigation')",
                    "instead of asking the user to open KiCAD manually",
                ][..],
            ),
            (
                "copperpour/SKILL.md",
                &[
                    "call `open_board` (in `editor_navigation`)",
                    "call `open_board` with the `.kicad_pcb` path",
                ][..],
            ),
            (
                "copperpour/references/troubleshooting.md",
                &[
                    "call `open_board` (from",
                    "call `open_board` with the exact `.kicad_pcb` path",
                ][..],
            ),
        ] {
            let via_tool = tool(&handler, json!({"path": path})).await;
            let text = via_tool["contents"][0]["text"].as_str().unwrap();
            let via_resource = request(
                &handler,
                "resources/read",
                json!({"uri": format!("{URI_PREFIX}{path}")}),
            )
            .await
            .result
            .unwrap();
            assert_eq!(via_resource["contents"][0]["text"].as_str(), Some(text));
            for marker in markers {
                assert!(
                    text.contains(marker),
                    "served {path} guidance is missing `{marker}`"
                );
            }
        }
    }

    #[tokio::test]
    async fn guidance_resources_and_tool_serve_every_bundled_file_with_identical_bytes() {
        let handler = handler().await;
        let listed = request(&handler, "resources/list", json!({}))
            .await
            .result
            .unwrap();
        let resources = listed["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 17);
        let tool_list = tool(&handler, json!({})).await;
        // Independent on-disk inventory catches an omitted or stale embedded asset.
        let assets =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour/assets/skills");
        let mut expected = std::collections::BTreeMap::new();
        for name in [
            "copperpour",
            "kicad-schematic",
            "kicad-pcb",
            "kicad-manufacture",
            "kicad-review",
            "kicad-library",
        ] {
            expected.insert(
                format!("{name}/SKILL.md"),
                std::fs::read_to_string(assets.join(name).join("SKILL.md")).unwrap(),
            );
            let references = assets.join(name).join("references");
            if references.is_dir() {
                for entry in std::fs::read_dir(references).unwrap() {
                    let file = entry.unwrap();
                    expected.insert(
                        format!("{name}/references/{}", file.file_name().to_str().unwrap()),
                        std::fs::read_to_string(file.path()).unwrap(),
                    );
                }
            }
        }
        expected.insert(
            "copperpour/references/reliability-contract.md".into(),
            include_str!("../../../docs/RELIABILITY_CONTRACT.md").into(),
        );
        assert_eq!(expected.len(), resources.len());
        let mut observed = std::collections::BTreeSet::new();
        for resource in resources {
            let uri = resource["uri"].as_str().unwrap();
            let path = resource["name"].as_str().unwrap();
            assert!(observed.insert(path));
            assert_eq!(resource["mimeType"], "text/markdown");
            assert_eq!(uri, format!("copperpour://guidance/{path}"));
            let read = request(&handler, "resources/read", json!({"uri":uri})).await;
            assert!(read.error.is_none(), "{read:?}");
            let content = read.result.unwrap();
            assert_eq!(content["contents"].as_array().unwrap().len(), 1);
            assert_eq!(content["contents"][0]["uri"], uri);
            assert_eq!(content["contents"][0]["mimeType"], "text/markdown");
            assert_eq!(content["contents"][0]["text"], expected[path]);
            assert_eq!(tool(&handler, json!({"path":path})).await, content);
            assert!(
                tool_list["resources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["path"] == path && r["uri"] == uri)
            );
        }
        assert!(listed.get("nextCursor").is_none());
        assert_eq!(
            request(&handler, "resources/templates/list", json!({}))
                .await
                .result
                .unwrap(),
            json!({"resourceTemplates":[]})
        );
    }

    #[tokio::test]
    async fn guidance_resource_errors_preserve_request_id_and_never_read_arbitrary_paths() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.md");
        std::fs::write(&secret, "PRIVATE LOCAL CONTENT").unwrap();
        for uri in [
            format!("file://{}", secret.display()),
            "copperpour://guidance/copperpour/../kicad-pcb/SKILL.md".into(),
            "copperpour://guidance/copperpour/%2e%2e/SKILL.md".into(),
            "copperpour://guidance/copperpour\\SKILL.md".into(),
            "copperpour://guidance/copperpour/SKILL.md?x=1".into(),
            "copperpour://guidance/copperpour/SKILL.md#fragment".into(),
            "copperpour://guidance/unknown/SKILL.md".into(),
        ] {
            let read = request(&handler, "resources/read", json!({"uri":uri})).await;
            assert_eq!(read.id, 17);
            assert!(read.result.is_none());
            let error = read.error.unwrap();
            assert_eq!(error.code, -32002);
            assert_eq!(error.data.unwrap()["uri"], uri);
        }
        assert_eq!(
            std::fs::read_to_string(secret).unwrap(),
            "PRIVATE LOCAL CONTENT"
        );
        for args in [json!({}), json!({"uri":null}), json!({"uri":42}), json!([])] {
            let read = request(&handler, "resources/read", args).await;
            assert_eq!(read.error.unwrap().code, -32602);
        }
        for method in ["resources/list", "resources/templates/list"] {
            for args in [
                json!([]),
                json!("bad"),
                json!({"cursor":"bogus"}),
                json!({"cursor":null}),
            ] {
                assert_eq!(
                    request(&handler, method, args).await.error.unwrap().code,
                    -32602
                );
            }
        }
    }

    #[test]
    fn guidance_resource_read_checks_required_uri_type() {
        for params in [
            None,
            Some(json!({})),
            Some(json!({"uri":null})),
            Some(json!({"uri":1})),
            Some(json!([])),
        ] {
            assert_eq!(read_resource(params.as_ref()).unwrap_err().code, -32602);
        }
    }

    #[test]
    fn guidance_list_checks_object_shape_and_rejects_continuation_cursors() {
        assert!(validate_list_params(None).is_ok());
        assert!(validate_list_params(Some(&json!({}))).is_ok());
        for params in [json!([]), json!({"cursor":"bad"}), json!({"cursor":null})] {
            assert_eq!(
                validate_list_params(Some(&params)).unwrap_err().code,
                -32602
            );
        }
    }

    #[test]
    fn guidance_direct_tool_checks_argument_shape_and_path_type() {
        for args in [
            json!(null),
            json!([]),
            json!({"unknown":true}),
            json!({"path":null}),
            json!({"path":1}),
        ] {
            assert_eq!(
                crate::mcp::error::extract_error_kind(&get_guidance(&args)).as_deref(),
                Some("invalid_argument")
            );
        }
    }

    #[test]
    fn guidance_direct_tool_refuses_unlisted_paths() {
        for path in [
            "unknown",
            "../secret.md",
            "copperpour://guidance/copperpour/SKILL.md",
            "copperpour/%53KILL.md",
        ] {
            assert_eq!(
                crate::mcp::error::extract_error_kind(&get_guidance(&json!({"path":path})))
                    .as_deref(),
                Some("invalid_argument")
            );
        }
    }

    #[tokio::test]
    async fn guidance_tool_refuses_bad_paths_and_malformed_present_arguments() {
        let handler = handler().await;
        for args in [
            json!({"path":null}),
            json!({"path":1}),
            json!({"path":"../secret.md"}),
            json!({"path":"copperpour/%53KILL.md"}),
            json!({"path":"copperpour/SKILL.md","extra":true}),
            json!([]),
        ] {
            let reply = request(
                &handler,
                "tools/call",
                json!({"name":"get_guidance","arguments":args}),
            )
            .await;
            let result: crate::mcp::protocol::CallToolResult =
                serde_json::from_value(reply.result.unwrap()).unwrap();
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("invalid_argument")
            );
            assert_eq!(
                crate::mcp::error::extract_error_kind(&get_guidance(&args)).as_deref(),
                Some("invalid_argument")
            );
        }
    }

    #[test]
    fn format_build_version_appends_short_hex_commit_and_falls_back_cleanly() {
        assert_eq!(
            format_build_version("0.19.0", Some("F5B12F821234567890abcdef")),
            "0.19.0+f5b12f82"
        );
        assert_eq!(
            format_build_version("0.19.0", Some("abc1234")),
            "0.19.0+abc1234"
        );
        assert_eq!(format_build_version("0.19.0", None), "0.19.0");
        assert_eq!(format_build_version("0.19.0", Some("   ")), "0.19.0");
        assert_eq!(format_build_version("0.19.0", Some("not-a-sha!")), "0.19.0");
    }

    #[test]
    fn only_git_head_commit_marks_dev_build() {
        let commit = Some("f5b12f821234");
        assert_eq!(dev_build_commit(Some("git_head"), commit), commit);
        assert_eq!(dev_build_commit(Some("build_environment"), commit), None);
        assert_eq!(dev_build_commit(None, None), None);
    }

    #[test]
    fn build_version_label_matches_build_metadata() {
        let expected = match (
            option_env!("COPPERPOUR_BUILD_COMMIT_SOURCE"),
            option_env!("COPPERPOUR_BUILD_COMMIT"),
        ) {
            (Some("git_head"), Some(commit)) => format!(
                "{}+{}",
                env!("CARGO_PKG_VERSION"),
                commit[..commit.len().min(8)].to_ascii_lowercase()
            ),
            _ => env!("CARGO_PKG_VERSION").to_string(),
        };
        assert_eq!(build_version_label(), expected);
    }
}
