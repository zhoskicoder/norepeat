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
        let mut c = Command::new(env!("CARGO_BIN_EXE_norepeat"))
            .arg("hook")
            .env("NOREPEAT_DATA", &self.dir)
            .env_remove("NOREPEAT_OFF")
            .env_remove("BASH_MAX_OUTPUT_LENGTH")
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
        o.starts_with("1 repeated results cut, about 6") || o.starts_with("1 repeated results cut, about 7"),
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
