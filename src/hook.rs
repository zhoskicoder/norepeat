//! The live side: Claude Code runs `norepeat hook` around its tool calls and
//! passes JSON on standard input. Anything unexpected means no output, and then
//! Claude Code carries on as if the hook weren't there.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use crate::engine::Seen;

/// Longer results are cut or moved to a file by Claude Code, so Claude doesn't see all of them.
const SHELL_MAX: usize = 30_000;
const OTHER_MAX: usize = 40_000;
/// Files of conversations that were quiet for this long are deleted.
const KEEP: Duration = Duration::from_secs(3 * 24 * 3600);

const BLENDER_TIP: &str = "From the norepeat plugin, for Blender work: use the `blendpeek` command (Bash tool) instead of \
    writing Python, it takes about a third of the text. To build or render a scene: run `blendpeek syntax` once, create \
    scene.txt with the Write tool (not through the shell), then run `blendpeek build scene.txt -o scene.blend --render \
    view.png --force`. Change it with the Edit tool. To look inside a file: `blendpeek FILE.blend`. Use Python only for \
    what the scene text can't do, such as rigging, sculpting or simulation.";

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
        "WebFetch" => format!("WebFetch of {}", short(s("url"))),
        _ => format!("result of {}", tool.rsplit("__").next().unwrap_or(tool)),
    }
}

/// Shortens what Claude already has in a tool's response, in place.
/// Returns the sizes before and after if anything changed.
pub fn shorten(seen: &mut Seen, tool: &str, input: &Value, response: &mut Value) -> Option<(usize, usize)> {
    let label = label(tool, input);
    let mut swap = |v: &mut Value, max: usize| -> Option<(usize, usize)> {
        let text = v.as_str().filter(|t| t.len() <= max)?;
        let short = seen.take(&label, 1, text, false)?;
        let sizes = (text.len(), short.text.len());
        *v = short.text.into();
        Some(sizes)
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
            let sizes = (text.len(), short.text.len());
            file["numLines"] = short.text.lines().count().into();
            file["startLine"] = short.first.into();
            file["content"] = short.text.into();
            Some(sizes)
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
            )
        }
        "Grep" => swap(response.get_mut("content")?, OTHER_MAX),
        "WebFetch" => swap(response.get_mut("result")?, OTHER_MAX),
        _ if tool.starts_with("mcp__") => {
            if response.is_string() {
                return swap(response, OTHER_MAX);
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
            texts
                .filter_map(|t| swap(t, OTHER_MAX))
                .reduce(|a, b| (a.0 + b.0, a.1 + b.1))
        }
        _ => None,
    }
}

fn folder(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Claude Code's own folder, `~/.claude`.
pub fn claude_dir() -> Option<PathBuf> {
    folder("CLAUDE_CONFIG_DIR").or_else(|| Some(std::env::home_dir()?.join(".claude")))
}

/// Where the state lives. Claude Code tells hooks where the plugin's data folder is.
pub fn data_dir() -> Option<PathBuf> {
    folder("NOREPEAT_DATA")
        .or_else(|| folder("CLAUDE_PLUGIN_DATA"))
        .or_else(|| Some(claude_dir()?.join("norepeat")))
}

/// Every folder the counters can be in, for when a person runs the program.
pub fn data_dirs() -> Vec<PathBuf> {
    if let Some(d) = folder("NOREPEAT_DATA") {
        return vec![d];
    }
    let Some(claude) = claude_dir() else {
        return Vec::new();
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
    plugins.filter(ours).chain([claude.join("norepeat")]).collect()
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

/// Handles one event; returns what to print.
pub fn run(event: &mut Value, dir: &Path) -> Option<Value> {
    let path = state_file(dir, event)?;
    let name = event["hook_event_name"].as_str()?.to_string();
    if name == "UserPromptSubmit" {
        let prompt = event["prompt"].as_str()?.to_lowercase();
        let blender = prompt.contains("blender") || prompt.contains(".blend");
        let tip = blender && with_state(dir, &path, |seen| seen.once("blender tip"))?;
        return tip.then(
            || json!({ "hookSpecificOutput": { "hookEventName": name, "additionalContext": BLENDER_TIP } }),
        );
    }
    if name != "PostToolUse" {
        // After compacting or clearing, Claude no longer has the old output. A resumed
        // conversation still does.
        if name == "SessionStart" {
            clean_up(dir);
            if event["source"] == "resume" {
                return None;
            }
        }
        let _ = fs::remove_file(path);
        return None;
    }
    let tool = event["tool_name"].as_str()?.to_string();
    let input = event["tool_input"].take();
    let mut response = event["tool_response"].take();

    let (tip, sizes) = with_state(dir, &path, |seen| {
        let tip = blender(&tool, &input) && seen.once("blender tip");
        (tip, shorten(seen, &tool, &input, &mut response))
    })?;

    let mut out = json!({ "hookEventName": "PostToolUse" });
    if let Some((before, after)) = sizes {
        out["updatedToolOutput"] = response;
        note_saving(dir, before - after);
    }
    if tip {
        out["additionalContext"] = BLENDER_TIP.into();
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
