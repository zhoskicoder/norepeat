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
    // A resumed chat still has its output, but it may be from before the plugin was installed.
    let told = starts("resume").unwrap().to_string();
    assert!(
        told.contains("SessionStart") && told.contains("fewer tokens"),
        "{told}"
    );
    assert_eq!(starts("resume"), None);
    assert!(c.bash("cat a", &t).is_some());
    for e in ["PreCompact", "PostCompact"] {
        c.event(json!({ "hook_event_name": e, "trigger": "auto" }));
        assert_eq!(c.bash("cat a", &t), None, "after {e}");
        assert!(c.bash("cat a", &t).is_some());
    }
    for s in ["clear", "compact", "startup"] {
        assert!(starts(s).unwrap().to_string().contains("fewer tokens"));
        assert_eq!(c.bash("cat a", &t), None, "after {s}");
    }
}

#[test]
fn helper_agents_get_the_rules_too_and_they_can_be_switched_off() {
    let c = Chat::new("rules");
    let event = |kind: &str| json!({ "session_id": "s-1", "agent_id": "a1", "agent_type": kind, "hook_event_name": "SubagentStart" });
    let out: Value = serde_json::from_str(&c.raw_with(event("Explore").to_string().as_bytes(), &[])).unwrap();
    let text = out["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(
        text.starts_with("# Spend fewer tokens") && text.contains("You are a helper"),
        "{text}"
    );
    assert!(
        !text.contains("disable-model-invocation") && text.len() < 1500,
        "{text}"
    );
    assert_eq!(c.raw_with(event("fork").to_string().as_bytes(), &[]), "");
    let off = [("NOREPEAT_RULES", "off")];
    assert_eq!(c.raw_with(event("Explore").to_string().as_bytes(), &off), "");
    let start = json!({ "session_id": "s-1", "hook_event_name": "SessionStart", "source": "startup" });
    assert_eq!(c.raw_with(start.to_string().as_bytes(), &off), "");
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

/// What `blendpeek syntax` prints.
fn blender_page() -> String {
    let page = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("blendpeek/src/syntax.txt");
    fs::read_to_string(page)
        .unwrap()
        .replace('\r', "")
        .trim_end()
        .to_string()
}

#[test]
fn the_blender_skills_have_the_page_of_the_program() {
    for skill in ["skills/blender/SKILL.md", "codex/skills/blender/SKILL.md"] {
        let text = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(skill)).unwrap();
        assert!(
            text.replace('\r', "").contains(&blender_page()),
            "copy blendpeek/src/syntax.txt into {skill}"
        );
    }
}

#[test]
fn the_blender_tip_comes_once() {
    let c = Chat::new("blender");
    let run = |cmd: &str| c.tool("Bash", json!({ "command": cmd }), json!({ "stdout": "ok" }));
    assert_eq!(run("blendpeek build a.txt -o a.blend"), None);
    let tip = run("\"C:/x/blender.exe\" -b --python make.py").unwrap();
    let text = tip["additionalContext"].as_str().unwrap();
    assert!(
        text.contains("blendpeek build 'TEXT'") && text.contains(&blender_page()),
        "{text}"
    );
    assert!(!text.contains("description:"), "{text}");
    assert!(tip.get("updatedToolOutput").is_none());
    assert_eq!(run("blender -b --python make.py"), None);

    let c = Chat::new("blender-prompt");
    let say = |p: &str| c.event(json!({ "hook_event_name": "UserPromptSubmit", "prompt": p }));
    assert_eq!(say("fix the login page"), None);
    assert!(say("Make a tree in Blender").unwrap()["additionalContext"]
        .as_str()
        .unwrap()
        .contains(&blender_page()));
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
        o.contains("1 chat, 3 turns, 6.2K input tokens, 150 output tokens"),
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

/// Claude Code keeps the logs of helper agents beside the chat's, and older versions kept them in it.
#[test]
fn scan_counts_helper_agents_apart_from_chats() {
    let c = Chat::new("scan-helpers");
    let turn = |id: &str, agent: &str| {
        let mut v = json!({ "type": "assistant", "message": { "role": "assistant", "id": id,
            "usage": { "input_tokens": 1000, "output_tokens": 10 }, "content": [] } });
        if !agent.is_empty() {
            v["agentId"] = json!(agent);
        }
        v.to_string() + "\n"
    };
    let helpers = c.dir.join("a/subagents");
    fs::create_dir_all(&helpers).unwrap();
    fs::write(
        c.dir.join("a.jsonl"),
        turn("m1", "") + &turn("m2", "x") + &turn("m3", "x"),
    )
    .unwrap();
    fs::write(helpers.join("agent-y.jsonl"), turn("m4", "y")).unwrap();
    fs::write(helpers.join("agent-z.jsonl"), turn("m5", "z") + &turn("m6", "z")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .args(["scan", "--short"])
        .arg(&c.dir)
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    assert!(
        o.starts_with("1 Claude Code chat and 3 helper agents, 6 turns, 6.0K tokens read, 60 written\n"),
        "{o}"
    );
}

/// An answer. Fresh input, written to the cache for an hour, read from it, and output, in thousands.
fn paid(id: &str, model: &str, time: &str, n: [u64; 4]) -> Value {
    json!({ "type": "assistant", "timestamp": format!("2026-12-01T{time}:00.000Z"), "message": { "role": "assistant",
        "id": id, "model": model, "content": [{ "type": "text", "text": id }], "usage": {
        "input_tokens": n[0] * 1000, "cache_creation_input_tokens": n[1] * 1000, "cache_read_input_tokens": n[2] * 1000,
        "output_tokens": n[3] * 1000, "cache_creation": { "ephemeral_1h_input_tokens": n[1] * 1000 } } } })
}

#[test]
fn scan_prices_a_start_that_was_cached_as_cached() {
    let c = Chat::new("scan-start");
    fs::create_dir_all(c.dir.join("p")).unwrap();
    let tool = |name: &str, n: usize| json!({ "name": name, "text": "x".repeat(n) });
    // 37,000 characters of a tool that is never used, about 10,000 tokens.
    let tools = json!([tool("ToolSearch", 10), tool("Giant", 36_992)]);
    for i in 0..12 {
        let opus = |n: usize, k| {
            let mut m = paid(&format!("m{i}-{n}"), "claude-opus-5-5", "10:00", k);
            m["message"]["content"] = json!([{ "type": "tool_use", "id": "t", "name": "Read", "input": {} }]);
            m
        };
        let log = [
            json!({ "type": "attachment", "attachment": { "type": "prompt_snapshot", "tools": tools } }),
            opus(1, [0, 1, 30, 0]), // 0.0080 + 0.0060
            opus(2, [0, 0, 31, 0]), // 0.0062
            opus(3, [0, 0, 31, 0]), // 0.0062
        ];
        let lines: Vec<String> = log.iter().map(Value::to_string).collect();
        fs::write(c.dir.join(format!("p/{i}.jsonl")), lines.join("\n") + "\n").unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .arg("scan")
        .arg(&c.dir)
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    // The tool was read from the cache in each of 3 turns: 0.0020 each time, in 12 chats.
    assert!(o.contains("list prices: $0.32 "), "{o}");
    assert!(o.contains("would have saved about 22.7% of that ($0.07)"), "{o}");
}

#[test]
fn scan_adds_up_the_money() {
    let c = Chat::new("scan-money");
    fs::create_dir_all(&c.dir).unwrap();
    let (opus, sonnet) = ("claude-opus-5-5", "claude-sonnet-5-5");
    let log = [
        paid("m1", opus, "10:00", [0, 100, 0, 10]),     // 0.80 + 0.20
        paid("m2", opus, "10:30", [0, 10, 100, 10]),    // 0.08 + 0.02 + 0.20
        paid("m3", opus, "12:00", [0, 120, 0, 0]),      // 0.96, of which 110K again: 0.858
        paid("m4", sonnet, "12:01", [0, 120, 0, 0]),    // 0.48, all of it again: 0.468
        paid("m5", "<other>", "12:02", [1, 0, 0, 100]), // no price, also for what it writes
    ];
    let lines: Vec<String> = log.iter().map(Value::to_string).collect();
    fs::write(c.dir.join("a.jsonl"), lines.join("\n")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .arg("scan")
        .arg(&c.dir)
        .output()
        .unwrap();
    let o = String::from_utf8(out.stdout).unwrap();
    for line in [
        "list prices: $2.74 ",
        "  85%  putting text into the cache",
        "  15%  what Claude writes",
        "  48.4% ($1.33) went to sending a whole chat again",
        "    17.1%  1x changing the model",
        "    31.3%  1x a break of more than an hour",
        "(1 turns of models without a known price",
        "would have saved about 0.0% of that ($0.00)",
    ] {
        assert!(o.contains(line), "{line}\n{o}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_norepeat"))
        .args(["scan", "--short"])
        .arg(&c.dir)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "1 Claude Code chat, 5 turns, 451K tokens read, 120K written\n\
         $2.74 at the API's list prices:\n\
         \x20  85%  putting text into the cache\n\
         \x20  15%  what Claude wrote\n\
         \x20   1%  reading the chat again on every turn\n\
         48.4% went to sending whole chats again because their cache was gone\n\
         0% of what was read came from turns with more than 200K tokens in the chat\n\
         counted with norepeat: github.com/zhoskicoder/norepeat\n"
    );
}

#[test]
fn scan_knows_its_options() {
    let scan = |option: &str| {
        Command::new(env!("CARGO_BIN_EXE_norepeat"))
            .args(["scan", option])
            .output()
            .unwrap()
    };
    let help = scan("--help");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("norepeat scan --short"));
    let wrong = scan("--shrot");
    assert_eq!(wrong.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("unknown option '--shrot'"));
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
        out.contains("[norepeat: 146 more lines like these]") && out.contains("crate-300 "),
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
    assert_eq!(again, out);
    // And a third time means that Claude wants to see it.
    assert_eq!(c.bash("cd app && cargo build", &log), None);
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
    let mixed = (0..300).map(|i| format!("{} {i} came by\n", ["fox", "owl"][i % 2]));
    let out = run(
        &mixed.collect::<String>(),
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
        o.contains("large command output made smaller (1 results, 9"),
        "{o}"
    );
    assert!(
        o.contains("repeated output replaced by a pointer (0 of 1 results)"),
        "{o}"
    );
    // 15,000 tokens of output stayed for two turns; about nine tenths of it would have gone.
    assert!(
        o.contains("would have left out 4.") && o.contains("% of all input"),
        "{o}"
    );
    assert!(
        o.contains("the part of each turn beyond 200K was 2% of all input, and beyond 400K 0%"),
        "{o}"
    );
    assert!(!c.dir.join("full").exists()); // the report writes nothing
    let o = scan("off");
    assert!(o.contains("would have left out 0.0% of all input"), "{o}");
}

/// On macOS and Linux the plugin starts a script, which picks the program for the computer.
#[cfg(unix)]
#[test]
fn the_starter_picks_the_program_or_stays_quiet() {
    use std::os::unix::fs::PermissionsExt;
    let bin = Chat::new("starter bin").dir;
    let system = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", _) => "macos-x64",
        (_, "aarch64") => "linux-arm64",
        _ => "linux-x64",
    };
    fs::create_dir_all(bin.join(system)).unwrap();
    let starter = bin.join("norepeat");
    fs::write(&starter, include_str!("../bin/norepeat")).unwrap();
    fs::set_permissions(&starter, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |arg: &str| Command::new(&starter).arg(arg).output().unwrap();

    // No program came with it: the hook does nothing, and a person hears how to build it.
    let out = run("hook");
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    let out = run("scan");
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("cargo build --release"));

    fs::copy(env!("CARGO_BIN_EXE_norepeat"), bin.join(system).join("norepeat")).unwrap();
    let out = String::from_utf8(run("--version").stdout).unwrap();
    assert_eq!(out.trim(), concat!("norepeat ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn both_starters_are_the_same() {
    let text = include_str!("../bin/norepeat");
    assert_eq!(text, include_str!("../bin/blendpeek"));
    assert!(text.starts_with("#!/bin/sh\n") && !text.contains('\r'));
}
