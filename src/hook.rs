//! The live side: Claude Code runs `norepeat hook` around its tool calls, and Codex runs
//! `norepeat hook --codex`. Both pass JSON on standard input. Anything unexpected means
//! no output, and then they carry on as if the hook weren't there.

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
    "[norepeat: this is the command's real output. Parts you already have were replaced by \
    pointers. The exit code and timing are not shown.]";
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
) -> Option<(usize, String)> {
    let label = label(tool, input);
    match tool {
        // The shell's output arrives as plain text, already cut to what the model gets.
        "Bash" => {
            let text = response.as_str().filter(|t| t.len() <= OTHER_MAX)?;
            let short = seen.take(&label, 1, text, false)?.text;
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

fn folder(var: &str) -> Option<PathBuf> {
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

/// The Blender hint for Codex, which doesn't put the plugin's programs on the path.
fn codex_tip() -> String {
    let exe = std::env::current_exe().ok();
    let name = format!("blendpeek{}", std::env::consts::EXE_SUFFIX);
    let path = exe.as_deref().and_then(Path::parent).map(|d| d.join(name));
    let path = path.map_or("blendpeek".to_string(), |p| p.display().to_string());
    format!(
        "From the norepeat plugin, for Blender work: use the blendpeek program instead of writing Python, it takes \
         about a third of the text. It is not on the path; run it from the shell by its full path: {path} (called \
         `blendpeek` below). To build or render a scene: run `blendpeek syntax` once, create scene.txt with \
         apply_patch (not through the shell), then run `blendpeek build scene.txt -o scene.blend --render view.png \
         --force`. Change it with apply_patch. To look inside a file: `blendpeek FILE.blend`. Use Python only for \
         what the scene text can't do, such as rigging, sculpting or simulation."
    )
}

/// Handles one event; returns what to print.
pub fn run(event: &mut Value, dir: &Path, host: Host) -> Option<Value> {
    let blender_tip = || match host {
        Host::Claude => BLENDER_TIP.to_string(),
        Host::Codex => codex_tip(),
    };
    let path = state_file(dir, event)?;
    let name = event["hook_event_name"].as_str()?.to_string();
    if name == "UserPromptSubmit" {
        let prompt = event["prompt"].as_str()?.to_lowercase();
        let blender = prompt.contains("blender") || prompt.contains(".blend");
        let tip = blender && with_state(dir, &path, |seen| seen.once("blender tip"))?;
        return tip.then(
            || json!({ "hookSpecificOutput": { "hookEventName": name, "additionalContext": blender_tip() } }),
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

    if host == Host::Codex {
        // A call made from inside Codex's script tool hands its result to the script, and a
        // hook's text can't take its place. Whether the model gets to see that result is up to
        // the script, so it doesn't count as seen either. Such calls have ids of their own.
        let id = event["tool_use_id"].as_str().unwrap_or("");
        let inside = id.starts_with("exec-") && tool != "apply_patch";
        let (tip, short) = with_state(dir, &path, |seen| {
            let tip = blender(&tool, &input) && seen.once("blender tip");
            let short = (!inside).then(|| shorten_codex(seen, &tool, &input, &response));
            (tip, short.flatten())
        })?;
        let mut out = json!({});
        if let Some((saved, text)) = short {
            // Not continuing with the tool's own result is how Codex takes another text for it.
            // The work itself goes on.
            out["continue"] = false.into();
            out["stopReason"] = format!("norepeat left out {saved} characters the model already has").into();
            out["reason"] = text.into();
            note_saving(dir, saved);
        }
        if tip {
            out["hookSpecificOutput"] =
                json!({ "hookEventName": "PostToolUse", "additionalContext": blender_tip() });
        }
        return (out != json!({})).then_some(out);
    }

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
