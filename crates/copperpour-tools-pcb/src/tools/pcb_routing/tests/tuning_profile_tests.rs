//! The tuning profile tools on the KiCad-written placement project, whose
//! `tuning_profiles` section is empty and whose board has `F.Cu` and `B.Cu`.

use super::super::netclasses::{handle_create_netclass, handle_get_netclasses};
use super::*;
use copperpour_tool_api::test_support::{result_json, test_ctx};
use std::path::PathBuf;

const PLACEMENT: &str = "copperpour-sexp/tests/fixtures/placement/placement_fixture";
/// A project KiCad 10.0.8 saved with the profile `USB` and the class `Timed` naming it.
const KICAD_PROFILE: &str = "copperpour-core/tests/fixtures/tuning_profiles_kicad10";

struct Project {
    _dir: tempfile::TempDir,
    board: PathBuf,
}

impl Project {
    fn new() -> Self {
        Self::of(PLACEMENT)
    }

    fn of(fixture: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for extension in ["kicad_pcb", "kicad_pro"] {
            std::fs::copy(
                format!("{}/../{fixture}.{extension}", env!("CARGO_MANIFEST_DIR")),
                dir.path().join(format!("p.{extension}")),
            )
            .unwrap();
        }
        Project {
            board: dir.path().join("p.kicad_pcb"),
            _dir: dir,
        }
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.board.with_extension("kicad_pro")).unwrap()
    }

    fn settings(&self) -> Value {
        serde_json::from_str(&self.file()).unwrap()
    }

    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let mut settings = self.settings();
        change(&mut settings);
        std::fs::write(
            self.board.with_extension("kicad_pro"),
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();
    }

    fn args(&self, mut args: Value) -> Value {
        args["board"] = json!(self.board.to_str().unwrap());
        args
    }

    async fn set(&self, args: Value) -> CallToolResult {
        handle_set_tuning_profile(&self.args(args), &test_ctx())
            .await
            .unwrap()
    }

    async fn delete(&self, name: &str) -> CallToolResult {
        handle_delete_tuning_profile(&self.args(json!({ "name": name })), &test_ctx())
            .await
            .unwrap()
    }

    async fn get(&self) -> Value {
        let result = handle_get_tuning_profiles(&self.args(json!({})), &test_ctx())
            .await
            .unwrap();
        ok(&result)
    }

    async fn netclass(&self, args: Value) -> CallToolResult {
        handle_create_netclass(&self.args(args), &test_ctx())
            .await
            .unwrap()
    }

    fn class(&self, name: &str) -> Value {
        self.settings()["net_settings"]["classes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|class| class["name"] == name)
            .unwrap()
            .clone()
    }

    fn stored_profiles(&self) -> Value {
        self.settings()["tuning_profiles"]["tuning_profiles_impedance_geometric"].clone()
    }
}

fn ok(result: &CallToolResult) -> Value {
    assert!(!result.is_error, "{}", result_json(result));
    result_json(result)
}

fn single(name: &str) -> Value {
    json!({ "name": name, "type": "single",
            "layers": [{ "layer": "F.Cu", "delay_ps_per_mm": 7.0 }] })
}

#[tokio::test]
async fn set_writes_every_key_in_kicads_integers() {
    let project = Project::new();
    let body = ok(&project
        .set(json!({
            "name": "USB", "type": "differential", "target_impedance_ohm": 90,
            "time_domain": false, "via_delay_ps_per_mm": 6.5,
            "layers": [{ "layer": "F.Cu", "delay_ps_per_mm": 7.0, "width_mm": 0.1,
                         "gap_mm": 0.15, "bottom_reference": "B.Cu" }],
            "via_overrides": [{ "signal_from": "B.Cu", "signal_to": "F.Cu",
                                "via_from": "B.Cu", "via_to": "F.Cu", "delay_ps": 12.5 }]
        }))
        .await);
    assert_eq!(body["created"], json!(true));
    assert_eq!(body["notes"], json!([]));
    // KiCad counts none on either, as `time_domain` is false.
    assert_eq!(
        body["profile"]["layers_without_delay"],
        json!(["F.Cu", "B.Cu"])
    );
    assert_eq!(
        project.stored_profiles(),
        json!([{
            "profile_name": "USB", "type": 1, "target_impedance": 90.0,
            "enable_time_domain_tuning": false,
            "layer_entries": [{
                "signal_layer": "F.Cu", "top_reference_layer": "UNDEFINED",
                "bottom_reference_layer": "B.Cu",
                "width": 100_000, "diff_pair_gap": 150_000, "delay": 7_000_000
            }],
            "via_prop_delay": 6_500_000,
            // The upper layer of each pair first, as KiCad looks it up.
            "via_overrides": [{
                "signal_layer_from": "F.Cu", "signal_layer_to": "B.Cu",
                "via_layer_from": "F.Cu", "via_layer_to": "B.Cu", "delay": 12_500_000
            }]
        }])
    );
}

#[tokio::test]
async fn kicads_own_profile_is_read_and_setting_it_again_writes_nothing() {
    let project = Project::of(KICAD_PROFILE);
    // On one line, which this server never writes, so a rewrite would show.
    let before = project.settings().to_string();
    std::fs::write(project.board.with_extension("kicad_pro"), &before).unwrap();
    let expected = json!({
        "name": "USB", "type": "differential", "target_impedance_ohm": 90.0,
        "time_domain": true,
        "layers": [{ "layer": "F.Cu", "delay_ps_per_mm": 7.0, "width_mm": 0.1,
                     "gap_mm": 0.15, "bottom_reference": "B.Cu" }],
        "via_delay_ps_per_mm": 6.5,
        "via_overrides": [{ "signal_from": "F.Cu", "signal_to": "B.Cu",
                            "via_from": "F.Cu", "via_to": "B.Cu", "delay_ps": 12.5 }],
        "netclasses": ["Timed"], "layers_without_delay": ["B.Cu"]
    });
    let got = project.get().await;
    assert_eq!(got["profiles"], json!([expected]));
    assert_eq!(got["missing"], json!([]));

    let mut same = expected.clone();
    for shown in ["netclasses", "layers_without_delay"] {
        same.as_object_mut().unwrap().remove(shown);
    }
    let body = ok(&project.set(same).await);
    assert_eq!(body["created"], json!(false));
    assert_eq!(body["profile"], expected);
    assert_eq!(project.file(), before);
}

/// The unknown keys stand for a later KiCad's; KiCad 10 writes none.
#[tokio::test]
async fn a_replace_keeps_other_profiles_and_unknown_keys_and_get_reads_it_back() {
    let project = Project::new();
    ok(&project.set(single("Other")).await);
    ok(&project.set(single("USB")).await);
    project.edit(|settings| {
        let usb = &mut settings["tuning_profiles"]["tuning_profiles_impedance_geometric"][1];
        usb["later_key"] = json!(1);
        usb["layer_entries"][0]["later_entry_key"] = json!(2);
    });
    let other = project.stored_profiles()[0].clone();

    let body = ok(&project
        .set(json!({ "name": "USB", "type": "differential", "layers": [
            { "layer": "F.Cu", "delay_ps_per_mm": 5.5, "width_mm": 0.2,
              "top_reference": "B.Cu" }
        ] }))
        .await);
    assert_eq!(body["created"], json!(false));
    assert!(body["notes"][0].as_str().unwrap().starts_with("F.Cu:"));

    let stored = project.stored_profiles();
    assert_eq!(stored[0], other);
    assert_eq!(stored[1]["later_key"], json!(1));
    assert_eq!(stored[1]["layer_entries"][0]["later_entry_key"], json!(2));

    let got = project.get().await;
    assert_eq!(
        got["profiles"][1],
        json!({
            "name": "USB", "type": "differential", "target_impedance_ohm": 0.0,
            "time_domain": true,
            "layers": [{ "layer": "F.Cu", "delay_ps_per_mm": 5.5, "width_mm": 0.2,
                         "gap_mm": 0.0, "top_reference": "B.Cu" }],
            "via_delay_ps_per_mm": 0.0, "via_overrides": [], "netclasses": [],
            "layers_without_delay": ["B.Cu"]
        })
    );
}

#[tokio::test]
async fn an_override_is_kept_by_its_layers_with_the_upper_of_each_pair_first() {
    let project = Project::new();
    std::fs::copy(
        format!(
            "{}/../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb",
            env!("CARGO_MANIFEST_DIR")
        ),
        &project.board,
    )
    .unwrap();
    let with = |override_: Value| {
        let mut args = single("USB");
        args["via_overrides"] = json!([override_]);
        args
    };
    ok(&project
        .set(with(
            json!({ "signal_from": "In2.Cu", "signal_to": "In1.Cu",
                          "via_from": "B.Cu", "via_to": "In1.Cu", "delay_ps": 1.0 }),
        ))
        .await);
    // A key KiCad does not write.
    project.edit(|settings| {
        let usb = &mut settings["tuning_profiles"]["tuning_profiles_impedance_geometric"][0];
        usb["via_overrides"][0]["later_key"] = json!(1);
    });
    ok(&project
        .set(with(
            json!({ "signal_from": "In1.Cu", "signal_to": "In2.Cu",
                          "via_from": "In1.Cu", "via_to": "B.Cu", "delay_ps": 2.0 }),
        ))
        .await);
    assert_eq!(
        project.stored_profiles()[0]["via_overrides"],
        json!([{
            "signal_layer_from": "In1.Cu", "signal_layer_to": "In2.Cu",
            "via_layer_from": "In1.Cu", "via_layer_to": "B.Cu", "delay": 2_000_000,
            "later_key": 1
        }])
    );
}

/// No tool leaves a class naming a profile that is not there, as `Lost` does.
#[tokio::test]
async fn get_lists_the_classes_naming_each_profile_and_the_names_missing() {
    let project = Project::new();
    ok(&project.set(single("USB")).await);
    ok(&project
        .netclass(json!({ "name": "Fast", "tuning_profile": "USB" }))
        .await);
    project.edit(|settings| {
        settings["net_settings"]["classes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "Lost", "tuning_profile": "usb" }));
    });

    let got = project.get().await;

    assert_eq!(got["profiles"][0]["netclasses"], json!(["Fast"]));
    assert_eq!(
        got["missing"],
        json!([{ "netclass": "Lost", "tuning_profile": "usb" }])
    );
}

/// The refusal's kind, after checking it left the project file alone.
fn refused(project: &Project, before: &str, result: &CallToolResult) -> String {
    assert!(result.is_error, "{}", result_json(result));
    assert_eq!(project.file(), before, "{}", result_json(result));
    result_json(result)["error"]["kind"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn set_refuses_arguments_kicad_cannot_hold_and_writes_nothing() {
    let project = Project::new();
    let before = project.file();
    let entry = |extra: Value| {
        let mut entry = json!({ "layer": "F.Cu", "delay_ps_per_mm": 7.0 });
        entry
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        entry
    };
    let via = json!({ "signal_from": "F.Cu", "signal_to": "B.Cu",
                      "via_from": "F.Cu", "via_to": "B.Cu", "delay_ps": 1.0 });
    let turned = json!({ "signal_from": "B.Cu", "signal_to": "F.Cu",
                         "via_from": "B.Cu", "via_to": "F.Cu", "delay_ps": 2.0 });
    let mut inner = via.clone();
    inner["via_to"] = json!("In1.Cu");

    for (change, field) in [
        (json!({ "name": "" }), "name"),
        (json!({ "type": "other" }), "type"),
        (
            json!({ "layers": [entry(json!({ "layer": "In1.Cu" }))] }),
            "layers[0].layer",
        ),
        (
            json!({ "layers": [entry(json!({ "top_reference": "F.SilkS" }))] }),
            "layers[0].top_reference",
        ),
        (
            json!({ "layers": [entry(json!({})), entry(json!({}))] }),
            "layers[1].layer",
        ),
        (
            json!({ "layers": [entry(json!({ "gap_mm": 0.1 }))] }),
            "layers[0].gap_mm",
        ),
        (
            json!({ "layers": [entry(json!({ "delay_ps_per_mm": -1.0 }))] }),
            "layers[0].delay_ps_per_mm",
        ),
        (
            json!({ "layers": [entry(json!({ "delay_ps_per_mm": 2147.483648 }))] }),
            "layers[0].delay_ps_per_mm",
        ),
        (
            json!({ "layers": [entry(json!({ "width_mm": 2147.483648 }))] }),
            "layers[0].width_mm",
        ),
        (
            json!({ "target_impedance_ohm": -50 }),
            "target_impedance_ohm",
        ),
        (
            json!({ "via_overrides": [inner] }),
            "via_overrides[0].via_to",
        ),
        (
            json!({ "via_overrides": [via.clone(), turned] }),
            "via_overrides[1]",
        ),
    ] {
        let mut args = single("USB");
        args.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let result = project.set(args).await;
        assert_eq!(
            refused(&project, &before, &result),
            "invalid_argument",
            "{field}"
        );
        assert_eq!(result_json(&result)["error"]["field"], field);
    }
}

#[tokio::test]
async fn the_largest_delay_kicad_holds_is_written() {
    let project = Project::new();
    let mut args = single("USB");
    args["layers"][0]["delay_ps_per_mm"] = json!(2147.483647);
    args["layers"][0]["width_mm"] = json!(0.2);
    let body = ok(&project.set(args).await);
    // Only a differential profile needs a gap beside the width.
    assert_eq!(body["notes"], json!([]));
    assert_eq!(
        project.stored_profiles()[0]["layer_entries"][0]["delay"],
        json!(i32::MAX)
    );
}

/// KiCad 11 writes the newer section, and KiCad's dialog refuses the doubled name.
#[tokio::test]
async fn a_newer_section_or_a_doubled_name_is_not_written() {
    for change in [
        (|settings: &mut Value| settings["tuning_profiles"]["meta"]["version"] = json!(1))
            as fn(&mut Value),
        |settings| {
            let list = settings["tuning_profiles"]["tuning_profiles_impedance_geometric"]
                .as_array_mut()
                .unwrap();
            list.push(list[0].clone());
        },
    ] {
        let project = Project::new();
        ok(&project.set(single("USB")).await);
        project.edit(change);
        let before = project.file();

        let result = project.set(single("USB")).await;
        assert_eq!(refused(&project, &before, &result), "plan_blocked");
        let result = project.delete("USB").await;
        assert_eq!(refused(&project, &before, &result), "plan_blocked");
    }
}

#[tokio::test]
async fn delete_removes_one_profile_and_refuses_a_missing_or_named_one() {
    let project = Project::new();
    ok(&project.set(single("USB")).await);
    ok(&project.set(single("Other")).await);
    ok(&project
        .netclass(json!({ "name": "Default", "tuning_profile": "USB" }))
        .await);
    let before = project.file();

    let result = project.delete("usb").await;
    assert_eq!(refused(&project, &before, &result), "stale_target");
    let message = result_json(&result)["message"].to_string();
    assert!(message.contains("available: USB, Other"), "{message}");

    let result = project.delete("USB").await;
    assert_eq!(refused(&project, &before, &result), "plan_blocked");
    assert_eq!(
        result_json(&result)["error"]["reasons"],
        json!(["netclass 'Default' names the profile"])
    );

    let body = ok(&project.delete("Other").await);
    assert_eq!(body["deleted"], "Other");
    assert_eq!(project.stored_profiles().as_array().unwrap().len(), 1);
    assert_eq!(project.stored_profiles()[0]["profile_name"], "USB");
}

#[tokio::test]
async fn the_tools_refuse_a_board_without_a_project_file() {
    let project = Project::new();
    std::fs::remove_file(project.board.with_extension("kicad_pro")).unwrap();
    let get = handle_get_tuning_profiles(&project.args(json!({})), &test_ctx())
        .await
        .unwrap();
    for result in [
        get,
        project.set(single("USB")).await,
        project.delete("USB").await,
    ] {
        assert_eq!(result_json(&result)["error"]["kind"], "file_not_found");
    }
    assert!(!project.board.with_extension("kicad_pro").exists());
}

/// The broken files are ones KiCad never writes.
#[tokio::test]
async fn a_broken_project_or_board_is_refused_with_its_kind() {
    let project = Project::new();
    for text in [
        "{",
        "[]",
        r#"{"tuning_profiles": 1}"#,
        r#"{"tuning_profiles": {"tuning_profiles_impedance_geometric": 1}}"#,
    ] {
        std::fs::write(project.board.with_extension("kicad_pro"), text).unwrap();
        let result = project.set(single("USB")).await;
        assert_eq!(refused(&project, text, &result), "malformed_file", "{text}");
    }

    let project = Project::new();
    let before = project.file();
    std::fs::write(&project.board, "(kicad_pcb").unwrap();
    let result = project.set(single("USB")).await;
    assert_eq!(refused(&project, &before, &result), "malformed_file");
    std::fs::remove_file(&project.board).unwrap();
    let result = project.set(single("USB")).await;
    assert_eq!(refused(&project, &before, &result), "file_not_found");
}

#[tokio::test]
async fn create_netclass_names_keeps_and_clears_a_profile() {
    let project = Project::new();
    ok(&project.set(single("USB")).await);

    let body = ok(&project
        .netclass(json!({ "name": "Fast", "tuning_profile": "USB" }))
        .await);
    assert_eq!(body["tuning_profile"], "USB");
    assert_eq!(project.class("Fast")["tuning_profile"], "USB");

    let body = ok(&project
        .netclass(json!({ "name": "Fast", "trace_width": 0.3 }))
        .await);
    assert_eq!(body["tuning_profile"], "USB");
    assert_eq!(project.class("Fast")["tuning_profile"], "USB");

    let body = ok(&project
        .netclass(json!({ "name": "Fast", "tuning_profile": "" }))
        .await);
    assert_eq!(body["tuning_profile"], Value::Null);
    assert_eq!(project.class("Fast")["tuning_profile"], "");

    ok(&project
        .netclass(json!({ "name": "Plain", "tuning_profile": "" }))
        .await);
    assert_eq!(project.class("Plain").get("tuning_profile"), None);
}

#[tokio::test]
async fn get_netclasses_gives_a_class_without_a_profile_the_defaults() {
    let project = Project::new();
    ok(&project.set(single("USB")).await);
    ok(&project
        .netclass(json!({ "name": "Default", "tuning_profile": "USB" }))
        .await);

    let body = ok(&project.netclass(json!({ "name": "Fast" })).await);
    assert_eq!(body["tuning_profile"], Value::Null);

    let classes = ok(
        &handle_get_netclasses(&project.args(json!({})), &test_ctx())
            .await
            .unwrap(),
    );
    let fast = classes["netclasses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|class| class["name"] == "Fast")
        .unwrap()
        .clone();
    assert_eq!(fast["tuning_profile"], "USB");
    assert!(
        fast["inherits"]
            .as_array()
            .unwrap()
            .contains(&json!("tuning_profile")),
        "{fast}"
    );
}

/// Version 4 net settings are an earlier KiCad's, which no tool writes.
#[tokio::test]
async fn create_netclass_refuses_a_profile_that_would_not_take() {
    let project = Project::new();
    let before = project.file();
    let result = project
        .netclass(json!({ "name": "Fast", "tuning_profile": "USB" }))
        .await;
    assert_eq!(refused(&project, &before, &result), "stale_target");

    ok(&project.set(single("USB")).await);
    project.edit(|settings| settings["net_settings"]["meta"]["version"] = json!(4));
    let before = project.file();
    let result = project
        .netclass(json!({ "name": "Fast", "tuning_profile": "USB" }))
        .await;
    assert_eq!(refused(&project, &before, &result), "plan_blocked");
}
