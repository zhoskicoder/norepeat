//! Runs the program the way Codex does: `norepeat hook --codex`, with Codex's events.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

struct Chat {
    dir: PathBuf,
}

/// Feeds `input` to a command and returns what it prints.
fn pipe(mut c: Command, input: &[u8]) -> String {
    let mut c = c
        .env_remove("NOREPEAT_OFF")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

impl Chat {
    fn new(name: &str) -> Chat {
        let dir =
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("codex-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Chat { dir }
    }

    fn event(&self, mut e: Value) -> Option<Value> {
        if e["session_id"].is_null() {
            e["session_id"] = "019b-codex".into();
        }
        let mut c = Command::new(env!("CARGO_BIN_EXE_norepeat"));
        c.args(["hook", "--codex"]).env("NOREPEAT_DATA", &self.dir);
        let out = pipe(c, e.to_string().as_bytes());
        (!out.is_empty()).then(|| serde_json::from_str(&out).unwrap())
    }

    fn tool(&self, tool: &str, input: Value, response: Value) -> Option<Value> {
        self.event(
            json!({ "hook_event_name": "PostToolUse", "turn_id": "t", "model": "gpt", "tool_use_id": "c",
            "tool_name": tool, "tool_input": input, "tool_response": response }),
        )
    }

    /// The shell's output arrives as plain text.
    fn shell(&self, command: &str, output: &str) -> Option<Value> {
        self.tool("Bash", json!({ "command": command }), output.into())
    }
}

fn text(n: usize) -> String {
    (1..=n)
        .map(|i| format!("line {i} of a file that is long enough to matter\n"))
        .collect()
}

/// Codex rejects an answer with a field it doesn't know, and one with `reason` but nothing to
/// stop. These are the fields of its schema for this event.
fn check_shape(out: &Value) {
    let known = ["continue", "stopReason", "reason", "hookSpecificOutput"];
    assert!(
        out.as_object()
            .unwrap()
            .keys()
            .all(|k| known.contains(&k.as_str())),
        "{out}"
    );
    if let Some(h) = out.get("hookSpecificOutput") {
        assert_eq!(h["hookEventName"], "PostToolUse");
        assert!(h
            .as_object()
            .unwrap()
            .keys()
            .all(|k| k == "hookEventName" || k == "additionalContext"));
    }
    assert_eq!(out.get("reason").is_some(), out["continue"] == false, "{out}");
    assert_eq!(
        out.get("reason").is_some(),
        out.get("stopReason").is_some(),
        "{out}"
    );
}

#[test]
fn a_repeated_command_becomes_a_pointer() {
    let c = Chat::new("shell");
    let t = text(60);
    assert_eq!(c.shell("cat a.txt", &t), None);
    let out = c.shell("cat a.txt", &t).unwrap();
    check_shape(&out);
    let shown = out["reason"].as_str().unwrap();
    assert!(
        shown.starts_with("[norepeat: this is the command's real output."),
        "{shown}"
    );
    assert!(shown.contains("identical to output of `cat a.txt`"), "{shown}");
    assert!(shown.len() < 400 && !shown.contains("line 30 of"), "{shown}");
    assert!(out["stopReason"]
        .as_str()
        .unwrap()
        .starts_with("norepeat left out 2"));
    // Asked for a third time, the model may have lost the first copy.
    assert_eq!(c.shell("cat a.txt", &t), None);

    // New lines around the old ones stay.
    let more = format!("== start\n{t}== 3 tests failed\n");
    let out = c.shell("cargo test", &more).unwrap();
    let shown = out["reason"].as_str().unwrap();
    assert!(
        shown.contains("== start\n[norepeat: 60 lines skipped") && shown.ends_with("== 3 tests failed"),
        "{shown}"
    );
}

#[test]
fn short_new_or_odd_output_is_left_alone() {
    let c = Chat::new("alone");
    assert_eq!(c.shell("echo hi", "hi\n"), None);
    assert_eq!(c.shell("echo hi", "hi\n"), None);
    assert_eq!(c.shell("cat a", &text(60)), None);
    assert_eq!(c.shell("cat b", &text(61).replace("line", "row")), None);
    // Not text, or a tool this doesn't know.
    assert_eq!(
        c.tool(
            "Bash",
            json!({ "command": "cat a" }),
            json!({ "stdout": text(60) })
        ),
        None
    );
    assert_eq!(
        c.tool("update_plan", json!({ "plan": [] }), text(60).into()),
        None
    );
    assert_eq!(
        c.tool("update_plan", json!({ "plan": [] }), text(60).into()),
        None
    );
    for bad in ["", "{", "[]", "null", r#"{"hook_event_name":"PostToolUse"}"#] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_norepeat"));
        cmd.args(["hook", "--codex"]).env("NOREPEAT_DATA", &c.dir);
        assert_eq!(pipe(cmd, bad.as_bytes()), "");
    }
}

#[test]
fn connector_results_are_cut_only_when_plain_text() {
    let c = Chat::new("mcp");
    let t = text(60);
    let plain = json!({ "content": [{ "type": "text", "text": t }] });
    assert_eq!(c.tool("mcp__docs__read", json!({ "id": 1 }), plain.clone()), None);
    for keep in [
        json!({ "content": [{ "type": "text", "text": t }], "isError": true }),
        json!({ "content": [{ "type": "text", "text": t }], "structuredContent": { "a": 1 } }),
        json!({ "content": [{ "type": "text", "text": t }, { "type": "image", "data": "AAAA", "mimeType": "image/png" }] }),
    ] {
        assert_eq!(c.tool("mcp__docs__read", json!({ "id": 1 }), keep), None);
    }
    let with_nulls =
        json!({ "content": [{ "type": "text", "text": t }], "isError": false, "structuredContent": null });
    let out = c.tool("mcp__docs__read", json!({ "id": 1 }), with_nulls).unwrap();
    check_shape(&out);
    let shown = out["reason"].as_str().unwrap();
    assert!(
        shown.starts_with("[norepeat: this is the tool's real result."),
        "{shown}"
    );
    assert!(shown.contains("identical to result of read"), "{shown}");
}

#[test]
fn what_a_patch_added_counts_as_seen() {
    let c = Chat::new("patch");
    let t = text(60);
    let added: String = t.lines().map(|l| format!("+{l}\n")).collect();
    let patch = format!(
        "*** Begin Patch\n*** Add File: src/deep/down/a.txt\n{added}*** Update File: b.txt\n@@\n-old\n+new\n context\n*** End Patch\n"
    );
    assert_eq!(
        c.tool(
            "apply_patch",
            json!({ "command": patch }),
            "Success. Updated the following files:\nA a.txt\n".into()
        ),
        None
    );
    let out = c.shell("cat src/deep/down/a.txt", &t).unwrap();
    assert!(
        out["reason"]
            .as_str()
            .unwrap()
            .contains("identical to what you wrote to deep/down/a.txt"),
        "{out}"
    );
}

#[test]
fn compacting_and_clearing_forget_but_resuming_does_not() {
    let c = Chat::new("compact");
    let t = text(60);
    let start = |source: &str| c.event(json!({ "hook_event_name": "SessionStart", "source": source }));
    for forget in ["PreCompact", "PostCompact"] {
        c.shell("cat a", &t);
        assert_eq!(
            c.event(json!({ "hook_event_name": forget, "trigger": "auto", "turn_id": "t" })),
            None
        );
        assert_eq!(c.shell("cat a", &t), None);
    }
    for source in ["clear", "compact", "startup", "fork"] {
        assert_eq!(start(source), None);
        assert_eq!(c.shell("cat a", &t), None);
    }
    assert_eq!(start("resume"), None);
    assert!(c.shell("cat a", &t).is_some());
}

#[test]
fn helper_agents_and_other_chats_are_separate() {
    let c = Chat::new("agents");
    let t = text(60);
    c.shell("cat a", &t);
    for who in [
        json!({ "agent_id": "a1" }),
        json!({ "agent_id": "a2" }),
        json!({ "session_id": "other" }),
    ] {
        let mut e = json!({ "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": { "command": "cat a" }, "tool_response": t });
        e.as_object_mut()
            .unwrap()
            .extend(who.as_object().unwrap().clone());
        assert_eq!(c.event(e), None);
    }
    assert!(c.shell("cat a", &t).is_some());
}

#[test]
fn the_blender_tip_names_the_program_and_comes_once() {
    let c = Chat::new("blender");
    let say =
        |p: &str| c.event(json!({ "hook_event_name": "UserPromptSubmit", "turn_id": "t", "prompt": p }));
    assert_eq!(say("fix the login page"), None);
    let out = say("Make a tree in Blender").unwrap();
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    let tip = out["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    let program = PathBuf::from(env!("CARGO_BIN_EXE_norepeat"))
        .with_file_name(format!("blendpeek{}", std::env::consts::EXE_SUFFIX));
    assert!(
        tip.contains(&program.display().to_string()) && tip.contains("apply_patch"),
        "{tip}"
    );
    assert_eq!(say("now make the blender tree taller"), None);

    let c = Chat::new("blender-python");
    let out = c.shell("blender -b --python make.py", "ok").unwrap();
    check_shape(&out);
    assert!(out.get("reason").is_none(), "{out}");
    assert!(out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .contains("blendpeek syntax"));
    assert_eq!(c.shell("blender -b --python make.py", "ok"), None);
}

#[test]
fn savings_are_found_where_the_hook_put_them() {
    let home = Chat::new("saved");
    let t = text(60);
    for _ in 0..2 {
        let mut c = Command::new(env!("CARGO_BIN_EXE_norepeat"));
        c.args(["hook", "--codex"])
            .env("CODEX_HOME", &home.dir)
            .env_remove("NOREPEAT_DATA")
            .env("CLAUDE_PLUGIN_DATA", home.dir.join("not-here"));
        let e = json!({ "session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": { "command": "cat a" }, "tool_response": t });
        pipe(c, e.to_string().as_bytes());
    }
    assert!(home.dir.join("norepeat").join("saved.txt").is_file());
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .arg("saved")
        .env("CODEX_HOME", &home.dir)
        .env("CLAUDE_CONFIG_DIR", home.dir.join("no-claude"))
        .env_remove("NOREPEAT_DATA")
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    assert!(o.starts_with("1 repeated results cut, about 6"), "{o}");
}

/// The plugin's files for Codex, and the command in them run through the shells Codex uses.
#[test]
fn the_plugin_files_run_the_program() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let read =
        |p: &str| -> Value { serde_json::from_str(&fs::read_to_string(root.join(p)).unwrap()).unwrap() };
    let manifest = read(".codex-plugin/plugin.json");
    let cargo = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(cargo.contains(&format!("version = {}", manifest["version"])));
    assert_eq!(manifest["version"], read(".claude-plugin/plugin.json")["version"]);
    assert_eq!(manifest["hooks"], "./codex/hooks.json");
    assert!(root
        .join(manifest["skills"].as_str().unwrap())
        .join("blender/SKILL.md")
        .is_file());
    let market = read(".agents/plugins/marketplace.json");
    assert_eq!(market["plugins"][0]["name"], manifest["name"]);
    assert_eq!(market["plugins"][0]["source"]["path"], "./");

    let hooks = read("codex/hooks.json");
    let events = hooks["hooks"].as_object().unwrap();
    assert_eq!(events.len(), 5);
    // A folder like the one Codex installs into, with a space in its name.
    let plugin = Chat::new("plug in").dir;
    fs::create_dir_all(plugin.join("bin")).unwrap();
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_norepeat"));
    fs::copy(&exe, plugin.join("bin").join(exe.file_name().unwrap())).unwrap();
    let data = Chat::new("plugin-data").dir;
    let e = json!({ "session_id": "s", "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": { "command": "cat a" }, "tool_response": text(60) });

    for (event, groups) in events {
        let h = &groups[0]["hooks"][0];
        assert_eq!(h["type"], "command", "{event}");
        assert!(h
            .as_object()
            .unwrap()
            .keys()
            .all(|k| ["type", "command", "commandWindows", "timeout"].contains(&k.as_str())));
        let line = h[if cfg!(windows) {
            "commandWindows"
        } else {
            "command"
        }]
        .as_str()
        .unwrap();
        if event != "PostToolUse" {
            continue;
        }
        // Codex passes the line to the user's shell.
        #[cfg(windows)]
        let shells = {
            use std::os::windows::process::CommandExt;
            let mut cmd = Command::new("cmd.exe");
            cmd.arg("/C").raw_arg(format!("\"{line}\""));
            let mut ps = Command::new("powershell.exe");
            ps.args(["-NoProfile", "-Command"]).arg(format!(
                "{line}\nif ($?) {{ exit 0 }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nexit 1"
            ));
            [cmd, ps]
        };
        #[cfg(not(windows))]
        let shells = {
            let mut sh = Command::new("/bin/sh");
            sh.args(["-lc", line]);
            [sh]
        };
        for mut shell in shells {
            shell.env("PLUGIN_ROOT", &plugin).env("NOREPEAT_DATA", &data);
            let name = format!("{:?}", shell.get_program());
            let _ = fs::remove_dir_all(&data);
            assert_eq!(pipe(shell, e.to_string().as_bytes()), "", "{name}");
            assert!(data.join("s.seen").is_file(), "{name} did not run the program");
        }
    }
}
