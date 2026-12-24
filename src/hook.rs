//! The live side: Claude Code runs `norepeat hook` around its tool calls, and Codex runs
//! `norepeat hook --codex`. Both pass JSON on standard input. Anything unexpected means
//! no output, and then they carry on as if the hook weren't there.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use crate::engine::Seen;
use crate::shrink::{hash, Limits, Shrink};

/// Longer results are cut or moved to a file by Claude Code, so Claude doesn't see all of them.
const SHELL_MAX: usize = 30_000;
const OTHER_MAX: usize = 40_000;
/// Files of conversations that were quiet for this long are deleted.
const KEEP: Duration = Duration::from_secs(3 * 24 * 3600);
/// The person is told once each time the chat has grown by this many tokens. Codex's models
/// have a smaller window, and it compacts by itself at about 245K.
const LONG_STEP: u64 = 200_000;
const LONG_STEP_CODEX: u64 = 100_000;
/// How much of the end of a session log is read to find the chat's size.
const LOG_TAIL: u64 = 4 << 20;

const HELPER_RULE: &str =
    "You are a helper: your last message is read by the agent that started you, so give it the \
    facts, paths and numbers it asked for, and not the story of the work.";

/// Which program is running the hook. They send the same events but take different answers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Host {
    #[default]
    Claude,
    Codex,
}

/// Codex has no field for a changed result. A hook can only have its own message shown to the
/// model in place of the result, so the shortened text goes there, under one of these lines.
const CODEX_SHELL_NOTE: &str =
    "[norepeat: this is the command's real output. Parts were left out or replaced by pointers, \
    as marked. The exit code and timing are not shown.]";
const CODEX_TOOL_NOTE: &str =
    "[norepeat: this is the tool's real result. Parts you already have were replaced by pointers.]";

/// How Claude can recognise the call: `Read of src/a.rs`, `` output of `cargo test` ``.
pub fn label(tool: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or("");
    let short = |t: &str| {
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        if t.chars().count() > 80 {
            t.chars().take(77).collect::<String>() + "..."
        } else {
            t
        }
    };
    // The end of a path says enough.
    let file = || {
        let parts: Vec<&str> = s("file_path").split(['/', '\\']).collect();
        parts[parts.len().saturating_sub(3)..].join("/")
    };
    match tool {
        "Read" => format!("Read of {}", file()),
        "Write" => format!("what you wrote to {}", file()),
        "Edit" => format!("the text you put into {}", file()),
        "Bash" | "PowerShell" => format!("output of `{}`", short(s("command"))),
        "Grep" => format!("Grep for `{}`", short(s("pattern"))),
        "apply_patch" => "your patch".to_string(),
        "WebFetch" => format!("WebFetch of {}", short(s("url"))),
        _ => format!("result of {}", tool.rsplit("__").next().unwrap_or(tool)),
    }
}

/// What a result lost, in characters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    pub before: usize,
    pub after: usize,
    /// The part of the difference that came from making large output smaller; the rest was
    /// text the model already had.
    pub shrunk: usize,
}

impl Cut {
    pub fn saved(&self) -> usize {
        self.before - self.after
    }

    fn and(self, o: Cut) -> Cut {
        Cut {
            before: self.before + o.before,
            after: self.after + o.after,
            shrunk: self.shrunk + o.shrunk,
        }
    }
}

/// The limits for large output: the defaults, or what `NOREPEAT_SHRINK` says
/// (`off`, or changes like `lines=300,head=80`).
pub fn limits() -> Option<Limits> {
    let mut l = Limits::default();
    let Ok(v) = std::env::var("NOREPEAT_SHRINK") else {
        return Some(l);
    };
    if matches!(v.trim(), "0" | "off") {
        return None;
    }
    for (k, n) in v.split(',').filter_map(|p| p.split_once('=')) {
        let Ok(n) = n.trim().parse::<usize>() else {
            continue;
        };
        match k.trim() {
            "lines" => l.lines = n,
            "chars" => l.chars = n,
            "head" => l.head = n,
            "tail" => l.tail = n,
            "trouble" => l.trouble = n,
            "wide" => l.wide = n.max(60),
            "reads" => l.keep_reads = n == 0,
            _ => {}
        }
    }
    Some(l)
}

/// Whether this very output came less than three times.
fn fewer_than_three(seen: &mut Seen, text: &str) -> bool {
    let key = hash(text);
    seen.once(&format!("shrunk {key}")) || seen.once(&format!("shrunk again {key}"))
}

/// Shortens a tool's response in place: large command output is made smaller, and what the
/// model already has becomes a pointer. Returns the sizes if anything changed.
pub fn shorten(
    seen: &mut Seen,
    tool: &str,
    input: &Value,
    response: &mut Value,
    shrink: Option<&Shrink>,
) -> Option<Cut> {
    let label = label(tool, input);
    let mut swap = |v: &mut Value, max: usize, shrink: Option<&Shrink>| -> Option<Cut> {
        let text = v.as_str().filter(|t| t.len() <= max)?;
        let before = text.len();
        // Large output is made smaller first. What is shown then is what counts as seen.
        let small = shrink.and_then(|s| s.apply(input["command"].as_str().unwrap_or(""), text));
        let new = small.is_none() || fewer_than_three(seen, text);
        let shrunk = small.as_ref().map_or(0, |s| before - s.len());
        let new = match seen.take(&label, 1, small.as_deref().unwrap_or(text), false) {
            Some(short) => short.text,
            // Asked for a third time: what was left out is wanted.
            None if !new => return None,
            None => small?,
        };
        let cut = Cut {
            before,
            after: new.len(),
            shrunk,
        };
        *v = new.into();
        Some(cut)
    };
    match tool {
        // What Claude writes is in the conversation too.
        "Write" | "Edit" => {
            let text = input[if tool == "Write" { "content" } else { "new_string" }].as_str()?;
            seen.add(&label, 1, text);
            None
        }
        "Read" => {
            let file = &mut response["file"];
            if file["truncatedByTokenCap"] == true {
                return None;
            }
            let text = file["content"].as_str()?;
            let first = file["startLine"].as_u64().unwrap_or(1) as usize;
            let short = seen.take(&label, first, text, true)?;
            let cut = Cut {
                before: text.len(),
                after: short.text.len(),
                shrunk: 0,
            };
            file["numLines"] = short.text.lines().count().into();
            file["startLine"] = short.first.into();
            file["content"] = short.text.into();
            Some(cut)
        }
        "Bash" | "PowerShell" => {
            if response["isImage"] == true || response.get("persistedOutputPath").is_some() {
                return None;
            }
            let max = std::env::var("BASH_MAX_OUTPUT_LENGTH")
                .ok()
                .and_then(|v| v.parse().ok());
            swap(
                response.get_mut("stdout")?,
                max.unwrap_or(SHELL_MAX).min(SHELL_MAX),
                shrink,
            )
        }
        "Grep" => swap(response.get_mut("content")?, OTHER_MAX, None),
        "WebFetch" => swap(response.get_mut("result")?, OTHER_MAX, None),
        _ if tool.starts_with("mcp__") => {
            if response.is_string() {
                return swap(response, OTHER_MAX, None);
            }
            let blocks = match response {
                Value::Array(a) => a,
                v => v.get_mut("content")?.as_array_mut()?,
            };
            let total: usize = blocks
                .iter()
                .filter_map(|b| b["text"].as_str())
                .map(str::len)
                .sum();
            if total > OTHER_MAX {
                return None;
            }
            let texts = blocks
                .iter_mut()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b.get_mut("text"));
            texts.filter_map(|t| swap(t, OTHER_MAX, None)).reduce(Cut::and)
        }
        _ => None,
    }
}

/// The lines a Codex patch adds, as one text per run of added lines, with the file they go into.
pub fn patch_adds(patch: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let (mut file, mut open) = (String::new(), false);
    for line in patch.lines() {
        let header = ["*** Add File: ", "*** Update File: "]
            .iter()
            .find_map(|h| line.strip_prefix(h));
        if let Some(name) = header {
            let parts: Vec<&str> = name.trim().split(['/', '\\']).collect();
            file = parts[parts.len().saturating_sub(3)..].join("/");
            open = false;
        } else if let Some(added) = line.strip_prefix('+').filter(|_| !file.is_empty()) {
            if !open {
                out.push((file.clone(), String::new()));
            }
            let text = &mut out.last_mut().unwrap().1;
            if open {
                text.push('\n');
            }
            text.push_str(added);
            open = true;
        } else {
            open = false;
        }
    }
    out
}

/// The same as [`shorten`], for what Codex sends. Returns the characters saved and the text
/// to show instead of the result.
pub fn shorten_codex(
    seen: &mut Seen,
    tool: &str,
    input: &Value,
    response: &Value,
    shrink: Option<&Shrink>,
) -> Option<(usize, String)> {
    let label = label(tool, input);
    match tool {
        // The shell's output arrives as plain text, already cut to what the model gets.
        "Bash" => {
            let text = response.as_str().filter(|t| t.len() <= OTHER_MAX)?;
            let small = shrink.and_then(|s| s.apply(input["command"].as_str().unwrap_or(""), text));
            let new = small.is_none() || fewer_than_three(seen, text);
            let short = match seen.take(&label, 1, small.as_deref().unwrap_or(text), false) {
                Some(short) => short.text,
                None if !new => return None,
                None => small?,
            };
            let new = format!("{CODEX_SHELL_NOTE}\n{short}");
            Some((text.len().checked_sub(new.len())?, new))
        }
        // What the model writes is in the conversation too.
        "apply_patch" => {
            for (file, text) in patch_adds(input["command"].as_str()?) {
                seen.add(&format!("what you wrote to {file}"), 1, &text);
            }
            None
        }
        // Only plain text results: a picture, an error or structured data stays as it is.
        _ if tool.starts_with("mcp__") => {
            let plain = response["isError"] != true
                && response.get("structuredContent").is_none_or(Value::is_null)
                && response.get("structured_content").is_none_or(Value::is_null);
            let blocks = response["content"].as_array().filter(|_| plain)?;
            let texts: Option<Vec<&str>> = blocks
                .iter()
                .map(|b| b["text"].as_str().filter(|_| b["type"] == "text"))
                .collect();
            let text = texts?.join("\n");
            if text.len() > OTHER_MAX {
                return None;
            }
            let short = seen.take(&label, 1, &text, false)?.text;
            let new = format!("{CODEX_TOOL_NOTE}\n{short}");
            Some((text.len().checked_sub(new.len())?, new))
        }
        _ => None,
    }
}

pub(crate) fn folder(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Claude Code's own folder, `~/.claude`.
pub fn claude_dir() -> Option<PathBuf> {
    folder("CLAUDE_CONFIG_DIR").or_else(|| Some(std::env::home_dir()?.join(".claude")))
}

/// Codex's own folder, `~/.codex`.
pub fn codex_dir() -> Option<PathBuf> {
    folder("CODEX_HOME").or_else(|| Some(std::env::home_dir()?.join(".codex")))
}

/// Where the state lives. Claude Code tells hooks where the plugin's data folder is. Codex
/// does too, but in a place that is hard to find again, so there it is one fixed folder.
pub fn data_dir(host: Host) -> Option<PathBuf> {
    let own = || match host {
        Host::Claude => folder("CLAUDE_PLUGIN_DATA").or_else(|| Some(claude_dir()?.join("norepeat"))),
        Host::Codex => Some(codex_dir()?.join("norepeat")),
    };
    folder("NOREPEAT_DATA").or_else(own)
}

/// Every folder the counters can be in, for when a person runs the program.
pub fn data_dirs() -> Vec<PathBuf> {
    if let Some(d) = folder("NOREPEAT_DATA") {
        return vec![d];
    }
    let codex = codex_dir().map(|c| c.join("norepeat"));
    let Some(claude) = claude_dir() else {
        return codex.into_iter().collect();
    };
    let plugins = fs::read_dir(claude.join("plugins").join("data"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path());
    let ours = |p: &PathBuf| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("norepeat"))
    };
    plugins
        .filter(ours)
        .chain([claude.join("norepeat")])
        .chain(codex)
        .collect()
}

/// One file per conversation. A helper agent has its own conversation.
fn state_file(dir: &Path, event: &Value) -> Option<PathBuf> {
    let clean = |v: &Value| -> String {
        let s = v.as_str().unwrap_or("");
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(80)
            .collect()
    };
    let (session, agent) = (clean(&event["session_id"]), clean(&event["agent_id"]));
    if session.is_empty() {
        return None;
    }
    Some(dir.join(if agent.is_empty() {
        format!("{session}.seen")
    } else {
        format!("{session}_{agent}.seen")
    }))
}

fn clean_up(dir: &Path) {
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = |m: fs::Metadata| {
            m.modified()
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
        };
        let seen = f.path().extension().is_some_and(|e| e == "seen");
        if seen && f.metadata().ok().and_then(old).is_some_and(|age| age > KEEP) {
            let _ = fs::remove_file(f.path());
        }
    }
    // Whole outputs that were kept for the model to read from.
    for f in fs::read_dir(Shrink::store(dir)).into_iter().flatten().flatten() {
        let age = |m: fs::Metadata| SystemTime::now().duration_since(m.modified().ok()?).ok();
        if f.metadata().ok().and_then(age).is_some_and(|age| age > KEEP) {
            let _ = fs::remove_file(f.path());
        }
    }
}

/// Tokens the chat's last turn sent, from the end of its log.
pub fn chat_size(log: &Path, host: Host) -> Option<u64> {
    let mut f = File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).ok()?;
    let has = |line: &[u8], word: &[u8]| line.windows(word.len()).any(|w| w == word);
    bytes.rsplit(|b| *b == b'\n').find_map(|line| {
        if host == Host::Codex {
            // Older versions only write the second kind.
            if !has(line, b"\"token_usage_record\"") && !has(line, b"\"token_count\"") {
                return None;
            }
            let v: Value = serde_json::from_slice(line).ok()?;
            let p = &v["payload"];
            let n = |u: &Value| u["input_tokens"].as_u64().filter(|n| *n > 0);
            return n(&p["usage"]).or_else(|| n(&p["info"]["last_token_usage"]));
        }
        if !has(line, b"\"usage\"") {
            return None;
        }
        let v: Value = serde_json::from_slice(line).ok()?;
        // A helper agent's turns are its own conversation.
        let main = v["isSidechain"] != true && v["agentId"].as_str().is_none_or(str::is_empty);
        let u = &v["message"]["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let size = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
        (main && v["message"]["role"] == "assistant" && size > 0).then_some(size)
    })
}

/// Loads what the conversation has seen, lets `f` use it, and saves it again.
fn with_state<T>(dir: &Path, path: &Path, f: impl FnOnce(&mut Seen) -> T) -> Option<T> {
    fs::create_dir_all(dir).ok()?;
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok()?;
    file.lock().ok()?; // tools can run side by side
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let mut seen = Seen::from_bytes(&bytes).unwrap_or_default();
    let out = f(&mut seen);
    file.seek(SeekFrom::Start(0)).ok()?;
    file.set_len(0).ok()?;
    file.write_all(&seen.to_bytes()).ok()?;
    Some(out)
}

/// What a skill says, without its header.
fn body(skill: &str) -> String {
    let text = skill.replace('\r', "");
    text.split_once("\n---")
        .map_or(text.as_str(), |t| t.1)
        .trim()
        .to_string()
}

/// How to use blendpeek, once Blender comes up: the text of the `blender` skill, so that Claude
/// needs no turn to load it and there is one place to read and change it.
fn blender_tip(host: Host) -> String {
    let about = "From the norepeat plugin, for Blender work. This is its `blender` skill, so don't load that one too.";
    if host == Host::Claude {
        return format!("{about}\n\n{}", body(include_str!("../skills/blender/SKILL.md")));
    }
    // Codex doesn't put the plugin's programs on the path. The skill says where to look for it,
    // and here the place is known.
    let text = body(include_str!("../codex/skills/blender/SKILL.md"));
    let text = text.split_once("\n\n").map_or(text.as_str(), |t| t.1);
    let exe = std::env::current_exe().ok();
    let name = format!("blendpeek{}", std::env::consts::EXE_SUFFIX);
    let path = exe.as_deref().and_then(Path::parent).map(|d| d.join(name));
    let path = path.map_or("blendpeek".to_string(), |p| p.display().to_string());
    format!("{about}\n\nThe `blendpeek` program is not on the path. Run it from the shell by its full path: {path}\n\n{text}")
}

/// The short rules on spending fewer tokens: the text of the `lean` skill, so that there is one
/// place to read and change them. Codex has its own, because its models run commands from
/// scripts. A helper agent's last message is for another agent.
fn rules(host: Host, helper: bool) -> Option<String> {
    let off = |v: std::ffi::OsString| v == "off" || v == "0";
    if std::env::var_os("NOREPEAT_RULES").is_some_and(off) {
        return None;
    }
    let text = body(match host {
        Host::Claude => include_str!("../skills/lean/SKILL.md"),
        Host::Codex => include_str!("../codex/skills/lean/SKILL.md"),
    });
    Some(match helper {
        true => format!("{text}\n{HELPER_RULE}"),
        false => text,
    })
}

/// Handles one event; returns what to print.
pub fn run(event: &mut Value, dir: &Path, host: Host) -> Option<Value> {
    let path = state_file(dir, event)?;
    let name = event["hook_event_name"].as_str()?.to_string();
    if name == "UserPromptSubmit" {
        let prompt = event["prompt"].as_str().unwrap_or("").to_lowercase();
        let blender = prompt.contains("blender") || prompt.contains(".blend");
        // Every message sends the whole chat again, so a long chat makes each one dear. The
        // person hears it once per step; the model is not told and it costs no tokens.
        let quiet = std::env::var_os("NOREPEAT_QUIET").is_some_and(|v| !v.is_empty() && v != "0");
        let size = event["transcript_path"]
            .as_str()
            .filter(|_| !quiet)
            .and_then(|p| chat_size(Path::new(p), host))
            .unwrap_or(0);
        let step = size
            / match host {
                Host::Claude => LONG_STEP,
                Host::Codex => LONG_STEP_CODEX,
            };
        if !blender && step == 0 {
            return None;
        }
        let (tip, long) = with_state(dir, &path, |seen| {
            let tip = blender && seen.once("blender tip");
            (tip, step > 0 && seen.once(&format!("long chat {step}")))
        })?;
        let mut out = json!({});
        if tip {
            out["hookSpecificOutput"] =
                json!({ "hookEventName": name, "additionalContext": blender_tip(host) });
        }
        if long {
            out["systemMessage"] = format!(
                "norepeat: this chat is now about {}K tokens long, and every {} sends all of it again. \
                 /compact, or a new chat, makes each one cheaper. (NOREPEAT_QUIET=1 turns this note off.)",
                size / 1000,
                match host {
                    Host::Claude => "message",
                    Host::Codex => "message and every command",
                }
            )
            .into();
        }
        return (tip || long).then_some(out);
    }
    let tell =
        |text: String| json!({ "hookSpecificOutput": { "hookEventName": name, "additionalContext": text } });
    if name == "SubagentStart" {
        // A fork has the whole chat, and with it the rules.
        return rules(host, true)
            .filter(|_| event["agent_type"] != "fork")
            .map(tell);
    }
    if name != "PostToolUse" {
        // After compacting or clearing, Claude no longer has the old output. A resumed
        // conversation still does.
        let start = name == "SessionStart";
        if start {
            clean_up(dir);
        }
        if !start || event["source"] != "resume" {
            let _ = fs::remove_file(&path);
        }
        let text = rules(host, false).filter(|_| start)?;
        let first = with_state(dir, &path, |seen| seen.once("rules"))?;
        // A copy of a chat has the rules in it, like the chat.
        return (first && event["source"] != "fork").then(|| tell(text));
    }
    let tool = event["tool_name"].as_str()?.to_string();
    let input = event["tool_input"].take();
    let mut response = event["tool_response"].take();
    let shrink = limits().map(|limits| Shrink {
        dir: Shrink::store(dir),
        write: true,
        limits,
    });

    if host == Host::Codex {
        // A call made from inside Codex's script tool hands its result to the script, and a
        // hook's text can't take its place. Whether the model gets to see that result is up to
        // the script, so it doesn't count as seen either. Such calls have ids of their own.
        let id = event["tool_use_id"].as_str().unwrap_or("");
        let inside = id.starts_with("exec-") && tool != "apply_patch";
        let (tip, short) = with_state(dir, &path, |seen| {
            let tip = blender(&tool, &input) && seen.once("blender tip");
            let short = (!inside).then(|| shorten_codex(seen, &tool, &input, &response, shrink.as_ref()));
            (tip, short.flatten())
        })?;
        let mut out = json!({});
        if let Some((saved, text)) = short {
            // Not continuing with the tool's own result is how Codex takes another text for it.
            // The work itself goes on.
            out["continue"] = false.into();
            out["stopReason"] = format!("norepeat left out {saved} characters of tool output").into();
            out["reason"] = text.into();
            note_saving(dir, saved);
        }
        if tip {
            out["hookSpecificOutput"] =
                json!({ "hookEventName": "PostToolUse", "additionalContext": blender_tip(host) });
        }
        return (out != json!({})).then_some(out);
    }

    let (tip, sizes) = with_state(dir, &path, |seen| {
        let tip = blender(&tool, &input) && seen.once("blender tip");
        (tip, shorten(seen, &tool, &input, &mut response, shrink.as_ref()))
    })?;

    let mut out = json!({ "hookEventName": "PostToolUse" });
    if let Some(cut) = sizes {
        out["updatedToolOutput"] = response;
        note_saving(dir, cut.saved());
    }
    if tip {
        out["additionalContext"] = blender_tip(host).into();
    }
    (sizes.is_some() || tip).then(|| json!({ "hookSpecificOutput": out }))
}

/// Whether Claude is driving Blender with Python.
fn blender(tool: &str, input: &Value) -> bool {
    if tool.starts_with("mcp__") {
        return tool.to_lowercase().contains("__blender__");
    }
    let c = input["command"].as_str().unwrap_or("").to_lowercase();
    matches!(tool, "Bash" | "PowerShell")
        && c.contains("blender")
        && c.contains("--python")
        && !c.contains("blendpeek")
}

/// Two counters in a small file: replacements and characters saved.
fn note_saving(dir: &Path, saved: usize) {
    let add = || -> std::io::Result<()> {
        let p = dir.join("saved.txt");
        let mut f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(p)?;
        f.lock()?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        let mut n = s.split_whitespace().map(|w| w.parse::<u64>().unwrap_or(0));
        let (times, chars) = (n.next().unwrap_or(0) + 1, n.next().unwrap_or(0) + saved as u64);
        f.seek(SeekFrom::Start(0))?;
        f.set_len(0)?;
        writeln!(f, "{times} {chars}")
    };
    let _ = add();
}

/// Replacements made and characters saved since installing.
pub fn saved(dir: &Path) -> (u64, u64) {
    let s = fs::read_to_string(dir.join("saved.txt")).unwrap_or_default();
    let mut n = s.split_whitespace().map(|w| w.parse().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0))
}
