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
    let out = c.shell("node check.js", &more).unwrap();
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
    for source in ["clear", "compact", "startup"] {
        let rules = start(source).unwrap();
        let told = &rules["hookSpecificOutput"];
        assert_eq!(rules.as_object().unwrap().len(), 1, "{rules}");
        assert_eq!(told.as_object().unwrap().len(), 2, "{rules}");
        assert_eq!(told["hookEventName"], "SessionStart");
        let text = told["additionalContext"].as_str().unwrap();
        assert!(
            text.contains("one script can do many steps") && text.len() < 1700,
            "{text}"
        );
        assert_eq!(c.shell("cat a", &t), None);
    }
    // These have the rules in them already.
    assert_eq!(start("fork"), None);
    assert_eq!(c.shell("cat a", &t), None);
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
        tip.contains(&program.display().to_string()) && !tip.contains("three levels above"),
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
        .contains("blendpeek edit room.blend 'TEXT'"));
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
    assert!(o.starts_with("1 results made shorter, about 6"), "{o}");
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
    let skills = root.join(manifest["skills"].as_str().unwrap());
    assert!(skills.join("blender/SKILL.md").is_file() && skills.join("waste/SKILL.md").is_file());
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

#[test]
fn calls_inside_the_script_tool_are_left_alone() {
    let c = Chat::new("inside");
    let t = text(60);
    let inside = |id: &str| {
        c.event(
            json!({ "hook_event_name": "PostToolUse", "tool_use_id": id, "tool_name": "Bash",
            "tool_input": { "command": "cat a" }, "tool_response": t }),
        )
    };
    assert!(inside("exec-0c1d2e3f").is_none());
    assert!(
        inside("exec-4a5b6c7d").is_none(),
        "the script gets the result whatever a hook says"
    );
    // The script may not have shown it to the model, so it doesn't count as seen either.
    assert!(c.shell("cat a", &t).is_none());
    assert!(c.shell("cat a", &t).is_some());
}

/// Lines of a Codex session log.
fn item(payload: Value) -> Value {
    json!({ "timestamp": "2026-01-01T00:00:00Z", "type": "response_item", "payload": payload })
}

fn says(role: &str, text: &str) -> Value {
    let kind = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    item(json!({ "type": "message", "role": role, "content": [{ "type": kind, "text": text }] }))
}

fn done(item: Value) -> Value {
    json!({ "type": "event_msg", "payload": { "type": "item_completed", "item": item } })
}

fn answer(id: &str, input: u64, output: u64) -> Value {
    json!({ "type": "token_usage_record", "payload": { "response_id": id,
        "usage": { "input_tokens": input, "cached_input_tokens": input / 2, "output_tokens": output } } })
}

fn scan(dir: &PathBuf, logs: &[(&str, Vec<Value>)]) -> String {
    fs::create_dir_all(dir).unwrap();
    for (name, lines) in logs {
        let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
        fs::write(dir.join(name), lines.join("\n") + "\n{broken").unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .args(["scan", "--codex", "--top", "3"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn scan_adds_up_codex_logs() {
    let t = text(60);
    let script = |id: &str| {
        item(
            json!({ "type": "custom_tool_call", "call_id": id, "name": "exec", "input": "text(await tools.exec_command({cmd:`type a.txt`}))" }),
        )
    };
    let ran = |id: &str| {
        done(
            json!({ "type": "CommandExecution", "id": id, "command": ["powershell.exe", "-Command", "type a.txt"], "aggregated_output": t, "exit_code": 0 }),
        )
    };
    let printed = |id: &str| {
        item(
            json!({ "type": "custom_tool_call_output", "call_id": id, "output": [
            { "type": "input_text", "text": "Script completed\nWall time 0.1 seconds\nOutput:\n" },
            { "type": "input_text", "text": t }] }),
        )
    };
    // A command Codex runs itself, not from a script.
    let other: String = (1..=60)
        .map(|i| format!("row {i} of another file with enough text in it\n"))
        .collect();
    let shell = |id: &str| {
        item(
            json!({ "type": "function_call", "call_id": id, "name": "shell_command", "arguments": "{\"command\":\"type b.txt\"}" }),
        )
    };
    let shown = |id: &str| {
        item(
            json!({ "type": "function_call_output", "call_id": id, "output": format!("Exit code: 0\nWall time: 0.1 seconds\nOutput:\n{other}") }),
        )
    };
    let skills = "<skills_instructions>\n## Skills\n### Skill roots\n- `r0` = `C:/Users/u/.codex/skills`\n\
        - one: does one thing (file: r0/one/SKILL.md)\n- pack:two: (file: r0/two/SKILL.md)\n</skills_instructions>";
    let tools = format!(
        "<tools>\nDeferred tool namespaces:\n- mcp__apps__mail: {}\n</tools>",
        "m".repeat(900)
    );
    let chat = vec![
        json!({ "type": "session_meta", "payload": { "id": "a", "source": "vscode", "thread_source": "user", "base_instructions": { "text": "b".repeat(2000) } } }),
        json!({ "type": "turn_context", "payload": { "model": "gpt-6.3-astra", "effort": "medium" } }),
        says("developer", skills),
        says("developer", &tools),
        item(json!({ "type": "additional_tools", "tools": [
            { "type": "namespace", "name": "mcp__big", "description": "d".repeat(900), "tools": [{ "name": "go" }] },
            { "type": "namespace", "name": "functions", "tools": [{ "name": "exec", "description": "e".repeat(500) }] }] })),
        says(
            "user",
            "read C:\\Users\\u\\.codex\\skills\\one\\SKILL.md and build it",
        ),
        script("c1"),
        answer("r1", 1000, 50),
        ran("exec-1"),
        printed("c1"),
        script("c2"),
        answer("r2", 2050, 50),
        ran("exec-2"),
        done(json!({ "type": "McpToolCall", "id": "exec-3", "server": "apps", "tool": "mail_send" })),
        printed("c2"),
        shell("c3"),
        answer("r3", 3100, 50),
        shown("c3"),
        shell("c4"),
        answer("r4", 4150, 50),
        shown("c4"),
        item(
            json!({ "type": "function_call", "call_id": "c5", "namespace": "mcp__big", "name": "go", "arguments": "{}" }),
        ),
        answer("r5", 5200, 50),
        item(json!({ "type": "function_call_output", "call_id": "c5", "output": "ok" })),
        says("assistant", "done"),
        answer("r6", 5300, 50),
    ];
    // A helper agent's log starts with its own entry, then its parent's, and may repeat the
    // parent's lines.
    let mut helper = vec![
        json!({ "type": "session_meta", "payload": { "id": "h", "source": { "subagent": {} }, "thread_source": "subagent" } }),
    ];
    helper.extend(chat[..10].to_vec());
    helper.push(answer("h1", 500, 10));
    let dir = Chat::new("scan").dir;
    let o = scan(&dir, &[("a.jsonl", chat), ("b.jsonl", helper)]);

    assert!(
        o.contains("1 chat and 1 helper agent, 7 turns, 21K input tokens, 310 output tokens"),
        "{o}"
    );
    assert!(o.contains("results of shell commands"), "{o}");
    assert!(o.contains("Codex's own words"), "{o}");
    // Half of 21.3K tokens at $8 and half at $0.40 a million, and 310 at $40.
    assert!(o.contains("list prices: $0.10 (on a ChatGPT plan"), "{o}");
    assert!(
        o.contains("84%  new input") && o.contains("12%  what Codex writes"),
        "{o}"
    );
    assert!(o.contains("2% of it was spent by helper agents"), "{o}");
    assert!(!o.contains("would have saved"), "{o}");
    // The second script printed what the first did, and so did the second shell command.
    assert!(o.contains("(1 of 5 results)"), "{o}");
    assert!(
        o.contains("inside Codex's script tool") && o.contains("(1 results)"),
        "{o}"
    );
    assert!(o.contains("your newest chat started with 1.0K tokens"), "{o}");
    assert!(o.contains("2 connectors and plugins with tools"), "{o}");
    assert!(
        o.contains("      1  big") && o.contains("      1  apps__mail"),
        "{o}"
    );
    assert!(o.contains("skills: 1 of 2 were ever used"), "{o}");
    assert!(
        o.contains("2x output of `type a.txt`") && o.contains("2x output of `type b.txt`"),
        "{o}"
    );

    // In short: the same numbers, and no name of a file, a command, a connector or a skill.
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .args(["scan", "--codex", "--short"])
        .arg(&dir)
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    for line in [
        "1 Codex chat and 1 helper agent, 7 turns, 21K tokens read, 310 written\n",
        "$0.10 at the API's list prices:\n   84%  new input\n   12%  what Codex wrote\n",
        "the newest chat started with 1.0K tokens\n",
    ] {
        assert!(o.contains(line), "{line}\n{o}");
    }
    for name in ["a.txt", "mail", "big", "type"] {
        assert!(!o.contains(name), "{name}\n{o}");
    }
}

/// Chats that grow by 2K tokens a turn until they are compacted at `limit`, twice.
fn growing(limit: u64) -> Vec<Vec<Value>> {
    (0..6)
        .map(|chat| {
            let mut log = vec![
                json!({ "type": "session_meta", "payload": { "id": chat.to_string(), "source": "cli" } }),
                json!({ "type": "turn_context", "payload": { "model": "gpt-6.3-astra" } }),
            ];
            for part in 0..3 {
                for n in (28_000..limit).step_by(2000) {
                    let id = format!("{chat}-{part}-{n}");
                    let cached = if n == 28_000 { 10_000 } else { n - 2000 };
                    log.push(
                        json!({ "type": "token_usage_record", "payload": { "response_id": id, "usage": {
                        "input_tokens": n, "cached_input_tokens": cached, "output_tokens": 300 } } }),
                    );
                }
                log.push(json!({ "type": "compacted", "payload": { "message": "" } }));
            }
            log
        })
        .collect()
}

#[test]
fn scan_says_when_compacting_earlier_would_have_cost_less() {
    let report = |name: &str, limit| {
        let logs = growing(limit);
        let names: Vec<String> = (0..logs.len()).map(|i| format!("{i}.jsonl")).collect();
        let logs: Vec<(&str, Vec<Value>)> = names.iter().map(String::as_str).zip(logs).collect();
        scan(&Chat::new(name).dir, &logs)
    };
    let o = report("scan-late", 242_000);
    let part = o
        .split("chats were compacted at 240K tokens on average. At ")
        .nth(1);
    let part = part.unwrap_or_else(|| panic!("{o}"));
    let size: u64 = part.split('K').next().unwrap().parse().unwrap();
    assert!((60..=130).contains(&size), "{o}");
    let less = part
        .split("cost about ")
        .nth(1)
        .unwrap()
        .split('%')
        .next()
        .unwrap();
    assert!((20..60).contains(&less.parse::<u32>().unwrap()), "{o}");
    assert!(
        o.contains(&format!("model_auto_compact_token_limit = {size}000")),
        "{o}"
    );
    // Nothing to say to someone who does that already.
    let o = report("scan-early", 92_000);
    assert!(!o.contains("chats were compacted at"), "{o}");
}

#[test]
fn a_long_chat_is_mentioned_to_the_person() {
    let c = Chat::new("long");
    fs::create_dir_all(&c.dir).unwrap();
    let log = c.dir.join("log.jsonl");
    let ask = |last: Value| {
        fs::write(&log, format!("{}\n{}\n{{broken", answer("r1", 9000, 5), last)).unwrap();
        c.event(json!({ "hook_event_name": "UserPromptSubmit", "prompt": "go on", "transcript_path": log }))
    };
    assert_eq!(ask(answer("r2", 99_000, 5)), None);
    let out = ask(answer("r3", 123_456, 5)).unwrap();
    assert_eq!(out.as_object().unwrap().len(), 1, "{out}"); // the model doesn't hear of it
    let note = out["systemMessage"].as_str().unwrap();
    assert!(
        note.contains("about 123K tokens long") && note.contains("every command"),
        "{note}"
    );
    assert_eq!(ask(answer("r4", 150_000, 5)), None);
    // Older versions only write a count.
    let count = json!({ "type": "event_msg", "payload": { "type": "token_count", "info": {
        "last_token_usage": { "input_tokens": 201_000, "output_tokens": 5 } } } });
    assert!(ask(count).unwrap()["systemMessage"]
        .as_str()
        .unwrap()
        .contains("about 201K"));
}

#[test]
fn scan_reads_older_codex_logs() {
    let t = text(60);
    let old = json!({ "output": t, "metadata": { "exit_code": 0 } }).to_string();
    let count = |all: u64, input: u64| {
        json!({ "type": "event_msg", "payload": { "type": "token_count", "info": {
            "total_token_usage": { "total_tokens": all },
            "last_token_usage": { "input_tokens": input, "output_tokens": 50 } } } })
    };
    let call = |id: &str| {
        item(
            json!({ "type": "function_call", "call_id": id, "name": "shell", "arguments": "{\"command\":[\"bash\",\"-lc\",\"cat a\"]}" }),
        )
    };
    let result = |id: &str| item(json!({ "type": "function_call_output", "call_id": id, "output": old }));
    let chat = vec![
        json!({ "type": "session_meta", "payload": { "id": "a", "source": "cli" } }),
        json!({ "type": "event_msg", "payload": { "type": "token_count", "info": null } }),
        says("user", "go"),
        call("o1"),
        count(1050, 1000),
        count(1050, 1000), // the same count comes again
        result("o1"),
        call("o2"),
        count(3150, 2050),
        result("o2"),
        says("assistant", "done"),
        count(6350, 3150),
    ];
    let o = scan(&Chat::new("scan-old").dir, &[("old.jsonl", chat)]);
    assert!(
        o.contains("1 chat, 3 turns, 6.2K input tokens, 150 output tokens"),
        "{o}"
    );
    assert!(
        o.contains("(1 of 2 results)") && !o.contains("script tool"),
        "{o}"
    );
    assert!(o.contains("2x output of `cat a`"), "{o}");
}

#[test]
fn large_output_of_a_direct_shell_call_is_made_smaller() {
    let c = Chat::new("shrink");
    let log: String = (1..=300)
        .map(|i| format!("   Compiling crate-{i} v0.{i}.0 (registry+https://example.test/index)\n"))
        .collect();
    let out = c.shell("cargo build", &log).unwrap();
    check_shape(&out);
    let shown = out["reason"].as_str().unwrap();
    assert!(
        shown.starts_with("[norepeat: this is the command's real output."),
        "{shown}"
    );
    assert!(
        shown.contains("crate-1 ") && shown.contains("crate-300 "),
        "{shown}"
    );
    assert!(
        shown.contains("[norepeat: 297 more lines like these]") && shown.len() < log.len() / 4,
        "{shown}"
    );
    let file = fs::read_dir(c.dir.join("full"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(shown.contains(&file.display().to_string()), "{shown}");
    // A call from inside the script tool can't be changed, so nothing is written for it.
    let inside = c.event(
        json!({ "hook_event_name": "PostToolUse", "turn_id": "t", "model": "gpt", "tool_use_id": "exec-1",
        "tool_name": "Bash", "tool_input": { "command": "cargo test" }, "tool_response": log.replace("crate", "case") }),
    );
    assert_eq!(inside, None);
    assert_eq!(fs::read_dir(c.dir.join("full")).unwrap().count(), 1);
}

#[test]
fn both_programs_have_the_same_rules() {
    let body = |t: &'static str| t.split("\n---").nth(1).unwrap().replace('\r', "");
    let codex = body(include_str!("../codex/skills/lean/SKILL.md"));
    // How to need few turns depends on the program: Codex's models run commands from scripts.
    for line in body(include_str!("../skills/lean/SKILL.md")).lines() {
        assert!(line.starts_with("- Few turns:") || codex.contains(line), "{line}");
    }
}

/// The Claude plugin directory takes only skills from most people, so `directory` is a plugin with nothing else.
#[test]
fn the_directory_version_has_the_same_skills() {
    let body = |t: &'static str| t.split("\n---").nth(1).unwrap().replace('\r', "");
    assert_eq!(
        body(include_str!("../skills/lean/SKILL.md")),
        body(include_str!("../directory/skills/lean/SKILL.md"))
    );
    let page = |t: &'static str| {
        let t = t.replace('\r', "").replace("```text\n", "").replace("\n```", "");
        t.split_once("## TEXT").unwrap().1.trim().to_string()
    };
    assert_eq!(
        page(include_str!("../skills/blender/SKILL.md")),
        page(include_str!("../directory/skills/blender/SKILL.md"))
    );
}
