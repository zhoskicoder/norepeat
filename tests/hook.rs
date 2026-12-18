//! Runs the program the way Claude Code does.
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

struct Chat {
    dir: PathBuf,
}

impl Chat {
    fn new(name: &str) -> Chat {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Chat { dir }
    }

    fn raw(&self, input: &[u8]) -> String {
        self.raw_with(input, &[])
    }

    /// The same with some environment variables set.
    fn raw_with(&self, input: &[u8], env: &[(&str, &str)]) -> String {
        let mut c = Command::new(env!("CARGO_BIN_EXE_norepeat"))
            .arg("hook")
            .env("NOREPEAT_DATA", &self.dir)
            .env_remove("NOREPEAT_OFF")
            .env_remove("NOREPEAT_SHRINK")
            .env_remove("NOREPEAT_QUIET")
            .env_remove("BASH_MAX_OUTPUT_LENGTH")
            .envs(env.iter().copied())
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

    fn event(&self, mut e: Value) -> Option<Value> {
        if e["session_id"].is_null() {
            e["session_id"] = "s-1".into();
        }
        let out = self.raw(e.to_string().as_bytes());
        (!out.is_empty()).then(|| serde_json::from_str::<Value>(&out).unwrap()["hookSpecificOutput"].take())
    }

    fn tool(&self, tool: &str, input: Value, response: Value) -> Option<Value> {
        self.event(json!({ "hook_event_name": "PostToolUse", "tool_name": tool, "tool_input": input, "tool_response": response }))
    }

    fn bash(&self, command: &str, stdout: &str) -> Option<String> {
        let r = json!({ "stdout": stdout, "stderr": "", "interrupted": false, "isImage": false });
        let out = self.tool("Bash", json!({ "command": command }), r)?;
        Some(out["updatedToolOutput"]["stdout"].as_str()?.to_string())
    }
}

fn text(n: usize) -> String {
    (1..=n)
        .map(|i| format!("line {i} of a file that is long enough to matter\n"))
        .collect()
}

#[test]
fn a_read_keeps_its_shape() {
    let c = Chat::new("shape");
    let read = |content: &str, first: usize| {
        let n = content.lines().count();
        let file = json!({ "filePath": "C:\\p\\src\\a.txt", "content": content, "numLines": n, "startLine": first, "totalLines": n });
        c.tool(
            "Read",
            json!({ "file_path": "C:\\p\\src\\a.txt" }),
            json!({ "type": "text", "file": file }),
        )
    };
    assert_eq!(read(&text(100), 1), None);
    let out = read(&text(100).replace("line 50 ", "LINE 50 "), 1).unwrap();
    let file = &out["updatedToolOutput"]["file"];
    assert_eq!(
        (&file["startLine"], &file["numLines"], &file["totalLines"]),
        (&json!(49), &json!(3), &json!(100))
    );
    let lines: Vec<&str> = file["content"].as_str().unwrap().lines().collect();
    assert_eq!(
        lines[0],
        "[norepeat: lines 1-49 skipped, identical to lines 1-49 of Read of p/src/a.txt]"
    );
    assert!(lines[1].starts_with("LINE 50 "));
    assert_eq!(out["updatedToolOutput"]["type"], "text");
}

#[test]
fn compacting_and_clearing_forget_but_resuming_does_not() {
    let c = Chat::new("forget");
    let t = text(60);
    let starts = |source: &str| c.event(json!({ "hook_event_name": "SessionStart", "source": source }));
    assert_eq!(c.bash("cat a", &t), None);
    assert!(starts("resume").is_none());
    assert!(c.bash("cat a", &t).is_some());
    for e in ["PreCompact", "PostCompact"] {
        c.event(json!({ "hook_event_name": e, "trigger": "auto" }));
        assert_eq!(c.bash("cat a", &t), None, "after {e}");
        assert!(c.bash("cat a", &t).is_some());
    }
    for s in ["clear", "compact", "startup"] {
        starts(s);
        assert_eq!(c.bash("cat a", &t), None, "after {s}");
    }
}

#[test]
fn helper_agents_and_other_chats_are_separate() {
    let c = Chat::new("agents");
    let t = text(60);
    c.bash("cat a", &t);
    let r = json!({ "stdout": t });
    for who in [
        json!({ "agent_id": "a1" }),
        json!({ "agent_id": "a2" }),
        json!({ "session_id": "s-2" }),
    ] {
        let mut e = json!({ "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": { "command": "cat a" }, "tool_response": r });
        e.as_object_mut()
            .unwrap()
            .extend(who.as_object().unwrap().clone());
        assert_eq!(c.event(e), None);
    }
}

#[test]
fn what_claude_wrote_counts_as_seen() {
    let c = Chat::new("write");
    let t = text(60);
    assert_eq!(
        c.tool(
            "Write",
            json!({ "file_path": "/p/a.txt", "content": t }),
            json!({ "type": "create" })
        ),
        None
    );
    assert!(c.bash("cat a.txt", &t).unwrap().contains("what you wrote to"));
}

#[test]
fn cut_or_failed_output_is_not_trusted() {
    let c = Chat::new("cut");
    let t = text(60);
    let input = json!({ "command": "cat a" });
    assert_eq!(
        c.tool(
            "Bash",
            input.clone(),
            json!({ "stdout": t, "persistedOutputPath": "x" })
        ),
        None
    );
    assert_eq!(c.bash("big", &text(1000)), None);
    assert_eq!(c.bash("cat a", &t), None, "neither of those was seen in full");
    assert_eq!(c.tool("Bash", input, json!("Error: failed")), None);
    let mcp = json!([{ "type": "text", "text": t }, { "type": "image", "source": {} }]);
    let out = c.tool("mcp__x__get", json!({}), mcp).unwrap();
    assert!(out["updatedToolOutput"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("[norepeat:"));
    assert_eq!(out["updatedToolOutput"][1]["type"], "image");
}

#[test]
fn bad_input_and_damaged_state_do_no_harm() {
    let c = Chat::new("bad");
    for s in [
        "",
        "{",
        "[]",
        "null",
        "{\"hook_event_name\":\"PostToolUse\"}",
        "{\"session_id\":\"../../x\"}",
    ] {
        assert_eq!(c.raw(s.as_bytes()), "");
    }
    assert_eq!(c.raw(&[0xff, 0xfe, 0]), "");
    c.bash("cat a", &text(60));
    let state = c.dir.join("s-1.seen");
    for bytes in [&b"junk"[..], b"", b"NRP2\xff\xff\xff\xff\xff\xff\xff\xff"] {
        fs::write(&state, bytes).unwrap();
        assert_eq!(c.bash("cat a", &text(60)), None);
    }
    assert!(c.bash("cat a", &text(60)).is_some());
}

#[test]
fn calls_side_by_side_do_not_lose_anything() {
    let c = Chat::new("parallel");
    std::thread::scope(|s| {
        for i in 0..12 {
            let c = &c;
            s.spawn(move || assert_eq!(c.bash("x", &text(60).replace("file", &format!("file{i}"))), None));
        }
    });
    for i in 0..12 {
        assert!(
            c.bash("y", &text(60).replace("file", &format!("file{i}")))
                .is_some(),
            "{i}"
        );
    }
}

#[test]
fn the_blender_tip_comes_once() {
    let c = Chat::new("blender");
    let run = |cmd: &str| c.tool("Bash", json!({ "command": cmd }), json!({ "stdout": "ok" }));
    assert_eq!(run("blendpeek build a.txt -o a.blend"), None);
    let tip = run("\"C:/x/blender.exe\" -b --python make.py").unwrap();
    assert!(tip["additionalContext"]
        .as_str()
        .unwrap()
        .contains("blendpeek build"));
    assert!(tip.get("updatedToolOutput").is_none());
    assert_eq!(run("blender -b --python make.py"), None);

    let c = Chat::new("blender-prompt");
    let say = |p: &str| c.event(json!({ "hook_event_name": "UserPromptSubmit", "prompt": p }));
    assert_eq!(say("fix the login page"), None);
    assert!(say("Make a tree in Blender").unwrap()["additionalContext"]
        .as_str()
        .unwrap()
        .contains("blendpeek syntax"));
    assert_eq!(say("now make the blender tree taller"), None);
}

#[test]
fn savings_are_found_where_the_hook_put_them() {
    let c = Chat::new("saved");
    let data = c.dir.join("plugins").join("data").join("norepeat-norepeat");
    let inside = Chat { dir: data };
    inside.bash("cat a", &text(60));
    inside.bash("cat a", &text(60));
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .arg("saved")
        .env("CLAUDE_CONFIG_DIR", &c.dir)
        .env_remove("NOREPEAT_DATA")
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    assert!(
        o.starts_with("1 results made shorter, about 6") || o.starts_with("1 results made shorter, about 7"),
        "{o}"
    );
}

#[test]
fn scan_adds_up_a_small_log() {
    let c = Chat::new("scan");
    fs::create_dir_all(&c.dir).unwrap();
    let t = text(60);
    let usage = |n: u64, out: u64| json!({ "input_tokens": n, "output_tokens": out });
    let call =
        |id: &str| json!([{ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": "cat a" } }]);
    let result = |id: &str| {
        json!({ "type": "user", "toolUseResult": { "stdout": t }, "message": { "role": "user",
        "content": [{ "type": "tool_result", "tool_use_id": id, "content": t }] } })
    };
    let says = |id: &str, u: Value, content: Value| {
        json!({ "type": "assistant",
        "message": { "role": "assistant", "id": id, "usage": u, "content": content } })
    };
    let mut log = vec![
        json!({ "type": "attachment", "attachment": { "type": "skill_listing", "content": "x".repeat(3000), "names": ["one", "two"] } }),
        json!({ "type": "attachment", "attachment": { "type": "deferred_tools_delta", "addedLines": ["mcp__big__a".repeat(99), "mcp__big__b"] } }),
        says("m1", usage(1000, 50), call("t1")),
        result("t1"),
        says("m2", usage(2050, 50), call("t2")),
        result("t2"),
        says("m3", usage(3100, 50), json!([{ "type": "text", "text": "done" }])),
    ];
    log.extend(log[3..].to_vec()); // some logs repeat their own lines
    let lines: Vec<String> = log.iter().map(Value::to_string).collect();
    fs::write(c.dir.join("a.jsonl"), lines.join("\n")).unwrap();
    fs::write(c.dir.join("b.jsonl"), lines.join("\n") + "\n{broken").unwrap(); // and resumed chats repeat others
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .arg("scan")
        .arg(&c.dir)
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    assert!(
        o.contains("1 chats, 3 turns, 6.2K input tokens, 150 output tokens"),
        "{o}"
    );
    assert!(o.contains("49%  what each chat starts with"), "{o}"); // 3 turns of 1000
    assert!(o.contains("49%  results of Bash"), "{o}"); // 1000 for two turns, 1000 for one
    assert!(o.contains("(1 of 2 results)"), "{o}");
    assert!(
        o.contains("skills: 0 of 2 were ever used") && o.contains("      0  big"),
        "{o}"
    );
}

fn build_log(n: usize) -> String {
    (1..=n)
        .map(|i| format!("   Compiling crate-{i} v0.{i}.0 (registry+https://example.test/index)\n"))
        .collect()
}

#[test]
fn large_command_output_is_made_smaller_and_kept_in_a_file() {
    let c = Chat::new("shrink");
    let log = build_log(300).replace("Compiling crate-150 ", "error: could not compile crate-150 ");
    let out = c.bash("cd app && cargo build", &log).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].contains("crate-1 "), "{out}");
    assert!(out.contains("error: could not compile crate-150"), "{out}");
    assert!(
        out.contains("lines left out]") && out.contains("crate-300 "),
        "{out}"
    );
    assert!(out.len() < log.len() / 4);
    // The whole output is where the last line says it is.
    let file = fs::read_dir(c.dir.join("full"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(
        lines.last().unwrap().contains(&file.display().to_string()),
        "{out}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 300);
    // The same output again is a repeat of what was shown.
    let again = c.bash("cd app && cargo build", &log).unwrap();
    assert!(again.starts_with("[norepeat: nothing new."), "{again}");
    // A file read through the shell stays whole, and so does anything read back from the store.
    assert_eq!(c.bash("cat notes.txt", &text(400)), None);
    let back = format!("grep -n crate {}", file.display());
    assert_eq!(c.bash(&back, &text(400).replace("line", "row")), None);
}

#[test]
fn shrinking_can_be_switched_off_or_tuned() {
    let c = Chat::new("shrink-off");
    let run = |log: &str, env: &[(&str, &str)]| {
        let e = json!({ "session_id": "s-1", "hook_event_name": "PostToolUse", "tool_name": "PowerShell",
            "tool_input": { "command": "npm test" }, "tool_response": { "stdout": log, "stderr": "" } });
        c.raw_with(e.to_string().as_bytes(), env)
    };
    assert_eq!(run(&build_log(300), &[("NOREPEAT_SHRINK", "off")]), "");
    assert!(!c.dir.join("full").exists());
    assert_eq!(
        run(
            &build_log(300).replace("crate", "pkg"),
            &[("NOREPEAT_SHRINK", "lines=5000,chars=900000")]
        ),
        ""
    );
    let out = run(
        &build_log(300).replace("crate", "unit"),
        &[("NOREPEAT_SHRINK", "head=3,tail=2")],
    );
    let out: Value = serde_json::from_str(&out).unwrap();
    let shown = out["hookSpecificOutput"]["updatedToolOutput"]["stdout"]
        .as_str()
        .unwrap();
    assert_eq!(shown.lines().count(), 7, "{shown}"); // 3, a gap, 2, and where the rest is
    assert_eq!(out["hookSpecificOutput"]["updatedToolOutput"]["stderr"], "");
}

#[test]
fn a_long_chat_is_mentioned_to_the_person_once_per_step() {
    let c = Chat::new("long");
    fs::create_dir_all(&c.dir).unwrap();
    let log = c.dir.join("chat.jsonl");
    let turn = |tokens: u64, agent: &str| {
        json!({ "type": "assistant", "agentId": agent, "message": { "role": "assistant",
            "usage": { "input_tokens": 10, "cache_read_input_tokens": tokens - 10, "output_tokens": 5 } } })
        .to_string()
    };
    let ask = |prompt: &str, env: &[(&str, &str)]| {
        let e = json!({ "session_id": "s-1", "hook_event_name": "UserPromptSubmit", "prompt": prompt,
            "transcript_path": log.to_str().unwrap() });
        c.raw_with(e.to_string().as_bytes(), env)
    };
    assert_eq!(ask("go on", &[]), ""); // no log yet
    fs::write(&log, turn(150_000, "")).unwrap();
    assert_eq!(ask("go on", &[]), "");
    // A helper agent's size and a broken last line don't count.
    let lines = [
        turn(150_000, ""),
        turn(450_000, ""),
        turn(900_000, "helper"),
        "{broken".to_string(),
    ];
    fs::write(&log, lines.join("\n")).unwrap();
    assert_eq!(ask("go on", &[("NOREPEAT_QUIET", "1")]), "");
    let out: Value = serde_json::from_str(&ask("go on", &[])).unwrap();
    let note = out["systemMessage"].as_str().unwrap();
    assert!(
        note.contains("about 450K tokens long") && note.contains("/compact"),
        "{note}"
    );
    assert_eq!(out.as_object().unwrap().len(), 1, "{out}"); // nothing for the model
    assert_eq!(ask("go on", &[]), "");
    // The next step is mentioned again, and can come together with the Blender tip.
    fs::write(&log, turn(610_000, "")).unwrap();
    let out: Value = serde_json::from_str(&ask("open the .blend file", &[])).unwrap();
    assert!(out["systemMessage"].as_str().unwrap().contains("610K"));
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    assert!(out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .contains("blendpeek"));
}

#[test]
fn scan_counts_large_output_and_long_turns() {
    let c = Chat::new("scan-shrink");
    fs::create_dir_all(&c.dir).unwrap();
    let t = build_log(300);
    let says = |id: &str, input: u64, content: Value| {
        json!({ "type": "assistant", "message": { "role": "assistant", "id": id,
            "usage": { "input_tokens": input, "output_tokens": 50 }, "content": content } })
    };
    let log = [
        says(
            "m1",
            190_000,
            json!([{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "cargo build" } }]),
        ),
        json!({ "type": "user", "toolUseResult": { "stdout": t }, "message": { "role": "user",
            "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": t }] } }),
        says("m2", 205_050, json!([{ "type": "text", "text": "built" }])),
        says("m3", 205_100, json!([{ "type": "text", "text": "done" }])),
    ];
    let lines: Vec<String> = log.iter().map(Value::to_string).collect();
    fs::write(c.dir.join("a.jsonl"), lines.join("\n")).unwrap();
    let scan = |shrink: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
            .arg("scan")
            .arg(&c.dir)
            .env("NOREPEAT_SHRINK", shrink)
            .env("NOREPEAT_DATA", &c.dir)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let o = scan("lines=80");
    assert!(
        o.contains("large command output made smaller (1 results, 8"),
        "{o}"
    );
    assert!(
        o.contains("repeated output replaced by a pointer (0 of 1 results)"),
        "{o}"
    );
    // 15,000 tokens of output stayed for two turns; about nine tenths of it would have gone.
    assert!(
        o.contains("would have saved 4.") && o.contains("% of the input"),
        "{o}"
    );
    assert!(
        o.contains("the part of each turn beyond 200K was 2% of all input, and beyond 400K 0%"),
        "{o}"
    );
    assert!(!c.dir.join("full").exists()); // the report writes nothing
    let o = scan("off");
    assert!(o.contains("would have saved 0.0% of the input"), "{o}");
}
