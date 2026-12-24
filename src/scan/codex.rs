//! Codex's session logs. One file holds one conversation: what the model wrote and got back
//! (`response_item`), what the app did meanwhile (`event_msg`), and a token count after every
//! answer (`token_usage_record`, or `token_count` events in older logs).

use super::*;
use crate::hook::{patch_adds, shorten_codex};

/// The names Codex has had for its shell tool.
const SHELLS: [&str; 6] = [
    "shell",
    "shell_command",
    "exec_command",
    "local_shell",
    "container.exec",
    "write_stdin",
];

const APP: &str = "other instructions from the app";

/// The tokens of one answer, and an id if the log gives one.
struct Answer<'a> {
    input: u64,
    cached: u64,
    written: u64,
    output: u64,
    id: &'a str,
    model: String,
}

impl<'a> Answer<'a> {
    fn of(usage: &Value, id: &'a str, model: &str) -> Answer<'a> {
        let n = |k: &str| usage[k].as_u64().unwrap_or(0);
        Answer {
            input: n("input_tokens"),
            cached: n("cached_input_tokens"),
            written: n("cache_write_input_tokens"),
            output: n("output_tokens"),
            id,
            model: model.to_string(),
        }
    }
}

/// A tool call that is waiting for its result.
struct Call {
    /// `Bash`, `mcp__server__tool`, or the tool's own name.
    tool: String,
    input: Value,
    /// A call of the script tool, or a wait for one. Commands run inside it, and the model
    /// gets what the script prints.
    script: bool,
    /// The first thing that ran inside it, and how to name its result.
    inner: Option<(&'static str, String)>,
}

/// The end of a path says enough.
fn end_of(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(3)..].join("/")
}

/// The command of a shell call, whichever way it is spelled.
fn command(v: &Value) -> String {
    match v.get("cmd").or_else(|| v.get("command")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            let words: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            // `bash -lc "..."` and the like: the last word is the command.
            match words.as_slice() {
                [.., flag, script] if words.len() > 2 && flag.starts_with('-') => script.to_string(),
                _ => words.join(" "),
            }
        }
        _ => String::new(),
    }
}

/// A result without the lines Codex puts in front, such as the time it took.
fn strip(text: &str) -> &str {
    if let Some(rest) = text.strip_prefix("Output:\n") {
        return rest;
    }
    match text.find("\nOutput:\n").filter(|i| *i < 400) {
        Some(i) => &text[i + 9..],
        None => text,
    }
}

/// The texts of a result, its size in characters, and whether it has images.
fn result(output: &Value) -> (Vec<String>, usize, bool) {
    let old: Option<Value> = output
        .as_str()
        .filter(|s| s.starts_with('{'))
        .and_then(|s| serde_json::from_str(s).ok());
    let items: Vec<&Value> = match (output, &old) {
        (_, Some(o)) if o["output"].is_string() => vec![&o["output"]],
        (Value::Array(a), _) => a.iter().collect(),
        (Value::Object(_), _) => return result(&output["content"]),
        (Value::String(_), _) => vec![output],
        _ => Vec::new(),
    };
    let (mut texts, mut chars, mut image) = (Vec::new(), 0, false);
    for (i, item) in items.into_iter().enumerate() {
        let Some(text) = item.as_str().or_else(|| item["text"].as_str()) else {
            chars += IMAGE;
            image = true;
            continue;
        };
        chars += text.len();
        let text = if i == 0 { strip(text) } else { text };
        if !text.is_empty() {
            texts.push(text.to_string());
        }
    }
    (texts, chars, image)
}

/// The lines a unified diff adds, as one text per run of added lines.
fn diff_adds(diff: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = false;
    for line in diff.lines() {
        let added = line.strip_prefix('+').filter(|_| !line.starts_with("+++"));
        if let Some(added) = added {
            if !open {
                out.push(String::new());
            }
            let text = out.last_mut().unwrap();
            if open {
                text.push('\n');
            }
            text.push_str(added);
        }
        open = added.is_some();
    }
    out
}

/// The folders of the `SKILL.md` files a text names. A skill is used by reading its file.
fn skill_dirs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices("SKILL.md") {
        let before = text[..i].trim_end_matches(['/', '\\']);
        if before.len() == i {
            continue;
        }
        let name: Vec<char> = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || "-_.".contains(*c))
            .collect();
        if !name.is_empty() {
            out.push(name.into_iter().rev().collect::<String>().to_lowercase());
        }
    }
    out
}

impl Start {
    /// Adds a message from before the first answer.
    fn codex_text(&mut self, role: &str, text: &str) {
        let mut part = |k: &'static str, n: usize| *self.parts.entry(k).or_default() += n;
        let head = text.trim_start();
        if text.contains("<skills_instructions>") {
            part("list of skills", text.len());
            // `- name: what it is for (file: r2/name/SKILL.md)`
            let files = text
                .lines()
                .filter_map(|l| l.strip_prefix("- ")?.rsplit_once("(file: "));
            self.skills.extend(files.filter_map(|f| skill_dirs(f.1).pop()));
        } else if head.starts_with("<tools>") {
            // Connectors whose tools are loaded when needed take one line each.
            for line in text.lines() {
                match line.strip_prefix("- mcp__").and_then(|l| l.split(':').next()) {
                    Some(name) => *self.connectors.entry(name.into()).or_default() += line.len() + 1,
                    None => part(APP, line.len() + 1),
                }
            }
        } else if head.starts_with("# AGENTS.md") || head.starts_with("<user_instructions>") {
            part("AGENTS.md files", text.len());
        } else if role == "user" && !head.starts_with('<') {
            part("your first message", text.len());
        } else {
            part(APP, text.len());
        }
    }
}

impl Report {
    fn skills_in(&mut self, text: &str) {
        for dir in skill_dirs(text) {
            *self.skill_uses.entry(dir).or_default() += 1;
        }
    }

    /// Calls of the connector listed as `key`. Tools are logged as `server__tool`. Connectors
    /// are listed as `server`, or as `server__name` with tools called `name_...`.
    pub(super) fn codex_calls(&self, key: &str) -> u64 {
        let owner = |tool: &str| {
            let mine = |k: &&String| tool == k.as_str() || tool.starts_with(&format!("{k}_"));
            self.start.connectors.keys().filter(mine).max_by_key(|k| k.len())
        };
        let calls = self.connector_calls.iter();
        calls
            .filter(|c| owner(c.0).is_some_and(|o| o == key))
            .map(|c| *c.1)
            .sum()
    }

    /// Something the app did. Inside a script call it says what that call was about.
    fn codex_event(
        &mut self,
        item: &Value,
        t: &mut Talk,
        call: Option<&mut Call>,
        counted: &mut HashSet<String>,
    ) {
        let s = |k: &str| item[k].as_str().unwrap_or("");
        let inner = match s("type") {
            "CommandExecution" => {
                let command = command(item);
                self.skills_in(&command);
                ("shell commands", label("Bash", &json!({ "command": command })))
            }
            // What the model wrote is in the conversation too.
            "FileChange" => {
                let mut name = String::new();
                for (path, change) in item["changes"].as_object().into_iter().flatten() {
                    name = end_of(path);
                    let text = |k: &str| change[k].as_str().unwrap_or("");
                    let texts = match text("type") {
                        "add" => vec![text("content").to_string()],
                        "update" => diff_adds(text("unified_diff")),
                        _ => Vec::new(),
                    };
                    for text in texts {
                        t.seen.add(&format!("what you wrote to {name}"), 1, &text);
                    }
                }
                ("patches", format!("result of patching {name}"))
            }
            "McpToolCall" => {
                // Calls the model makes itself are counted where it makes them.
                if s("id").starts_with("exec-") && counted.insert(format!("c{}", s("id"))) {
                    let tool = format!("{}__{}", s("server"), s("tool"));
                    *self.connector_calls.entry(tool).or_default() += 1;
                }
                ("connector tools", format!("result of {}", s("tool")))
            }
            "ImageView" => ("looking at images", format!("image {}", end_of(s("path")))),
            "Extension" if s("kind") == "web.search" => {
                ("web searches", "result of a web search".to_string())
            }
            "Extension" if s("kind").starts_with("image_gen") => {
                ("making images", "a made image".to_string())
            }
            _ => return,
        };
        if let Some(call) = call.filter(|c| c.script && c.inner.is_none()) {
            call.inner = Some(inner);
        }
    }

    pub(super) fn codex_file(&mut self, path: &Path, counted: &mut HashSet<String>) {
        let Ok(f) = File::open(path) else { return };
        let mut t = Talk::default();
        let mut calls: HashMap<String, Call> = HashMap::new();
        // The script call that is running now.
        let mut running: Option<String> = None;
        let mut start = Start {
            time: fs::metadata(path).and_then(|m| m.modified()).ok(),
            ..Start::default()
        };
        let (mut any, mut helper, mut meta, mut records, mut total) = (false, false, false, false, 0);
        // The model of the turn, and whether the last answer was in no earlier log.
        let (mut model, mut last_new) = (String::new(), false);
        let mut raw = Vec::new();
        let mut reader = BufReader::with_capacity(1 << 20, f);
        while reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
            let line: Option<Value> = serde_json::from_slice(&raw).ok();
            raw.clear();
            let Some(line) = line else { continue };
            let p = &line["payload"];
            let s = |k: &str| p[k].as_str().unwrap_or("");
            let first = t.turns == 0 && !t.compacted;
            let pending = |group: &str, chars: usize, image: bool| Pending {
                group: group.to_string(),
                label: None,
                chars,
                cut: 0,
                shrunk: 0,
                inside: false,
                image,
            };
            let mut answer: Option<Answer> = None;
            match (line["type"].as_str().unwrap_or(""), s("type")) {
                // A helper agent's log starts with its own entry, then its parent's.
                ("session_meta", _) if !meta => {
                    meta = true;
                    helper = p["source"].is_object() || !matches!(s("thread_source"), "" | "user");
                    let own = p["base_instructions"]["text"].as_str().map_or(0, str::len);
                    start.parts.insert("Codex's own instructions", own);
                }
                ("turn_context", _) if !s("model").is_empty() => model = s("model").to_string(),
                ("compacted", _) => {
                    if last_new && t.input > 0.0 {
                        self.money.full.push(t.input);
                    }
                    self.end(&mut t);
                    calls.clear();
                    running = None;
                }
                ("token_usage_record", _) => {
                    records = true;
                    let own = p["model"].as_str().unwrap_or(&model);
                    answer = Some(Answer::of(&p["usage"], s("response_id"), own));
                }
                // Older logs: the same event comes again when nothing was answered in between.
                ("event_msg", "token_count") if !records => {
                    let all = p["info"]["total_token_usage"]["total_tokens"]
                        .as_u64()
                        .unwrap_or(0);
                    if all != total {
                        total = all;
                        answer = Some(Answer::of(&p["info"]["last_token_usage"], "", &model));
                    }
                }
                ("event_msg", "item_completed") => {
                    let call = running.as_ref().and_then(|id| calls.get_mut(id));
                    self.codex_event(&p["item"], &mut t, call, counted);
                }
                ("response_item", "message") if s("role") != "assistant" => {
                    for c in p["content"].as_array().into_iter().flatten() {
                        let Some(text) = c["text"].as_str() else {
                            t.pending.push(pending(self.messages(), IMAGE, true));
                            continue;
                        };
                        if first && !helper {
                            start.codex_text(s("role"), text);
                        }
                        // The list of skills names every one of them.
                        if !text.contains("<skills_instructions>") {
                            self.skills_in(text);
                        }
                        t.pending.push(pending(self.messages(), text.len(), false));
                    }
                }
                ("response_item", "additional_tools") if first && !helper => {
                    for tool in p["tools"].as_array().into_iter().flatten() {
                        let n = chars(tool);
                        match tool["name"].as_str().and_then(|n| n.strip_prefix("mcp__")) {
                            Some(s) => *start.connectors.entry(s.into()).or_default() += n,
                            None => *start.parts.entry("tools described in the chat").or_default() += n,
                        }
                    }
                }
                ("response_item", "agent_message") => {
                    t.pending
                        .push(pending("messages between agents", chars(&p["content"]), false));
                }
                ("response_item", kind @ ("custom_tool_call" | "function_call" | "local_shell_call")) => {
                    let (id, name, space) = (s("call_id"), s("name"), s("namespace"));
                    let args: Value = match kind {
                        "function_call" => serde_json::from_str(s("arguments")).unwrap_or(Value::Null),
                        "local_shell_call" => p["action"].clone(),
                        _ => Value::Null,
                    };
                    self.skills_in(s("input"));
                    self.skills_in(s("arguments"));
                    let plain = matches!(space, "" | "functions");
                    let script = (kind == "custom_tool_call" && name == "exec")
                        || (name == "wait" && args.get("cell_id").is_some());
                    let mut input = Value::Null;
                    let tool = if kind == "local_shell_call" || (plain && SHELLS.contains(&name)) {
                        input = json!({ "command": command(&args) });
                        "Bash".to_string()
                    } else if let Some(server) = space.strip_prefix("mcp__") {
                        if counted.insert(format!("c{id}")) {
                            *self
                                .connector_calls
                                .entry(format!("{server}__{name}"))
                                .or_default() += 1;
                        }
                        format!("{space}__{name}")
                    } else if let Some(tool) = name.strip_prefix("mcp__") {
                        if counted.insert(format!("c{id}")) {
                            *self.connector_calls.entry(tool.into()).or_default() += 1;
                        }
                        name.to_string()
                    } else if plain {
                        name.to_string()
                    } else {
                        format!("{space}.{name}")
                    };
                    if tool == "apply_patch" {
                        let patch = p["input"].as_str().or_else(|| args["input"].as_str());
                        for (file, text) in patch_adds(patch.unwrap_or("")) {
                            t.seen.add(&format!("what you wrote to {file}"), 1, &text);
                        }
                    }
                    if script {
                        running = Some(id.to_string());
                    }
                    let inner = None;
                    calls.insert(
                        id.to_string(),
                        Call {
                            tool,
                            input,
                            script,
                            inner,
                        },
                    );
                }
                ("response_item", "custom_tool_call_output" | "function_call_output") => {
                    let id = s("call_id");
                    let Some(call) = calls.remove(id) else { continue };
                    if running.as_deref() == Some(id) {
                        running = None;
                    }
                    let (what, name) = match (&call.inner, call.tool.as_str()) {
                        (Some((what, name)), _) => (*what, name.clone()),
                        (None, _) if call.script => ("scripts", "result of a script".to_string()),
                        (None, "Bash") => ("shell commands", label("Bash", &call.input)),
                        (None, "apply_patch") => ("patches", "result of a patch".to_string()),
                        (None, tool) if tool.starts_with("mcp__") => {
                            ("connector tools", label(tool, &call.input))
                        }
                        (None, tool) if tool.starts_with("collaboration.") => {
                            ("helper agents", label(tool, &call.input))
                        }
                        (None, tool) => (tool, label(tool, &call.input)),
                    };
                    let (texts, chars, image) = result(&p["output"]);
                    let mut cut = 0;
                    for text in texts {
                        // The same check the plugin makes when Codex runs a tool.
                        let short = if call.script || call.tool == "Bash" {
                            let input =
                                json!({ "command": name.trim_start_matches("output of ").trim_matches('`') });
                            shorten_codex(&mut t.seen, "Bash", &input, &Value::String(text), None)
                        } else if call.tool.starts_with("mcp__") && !image {
                            let response = json!({ "content": [{ "type": "text", "text": text }] });
                            shorten_codex(&mut t.seen, &call.tool, &call.input, &response, None)
                        } else {
                            None
                        };
                        cut += short.map_or(0, |s| s.0);
                    }
                    if counted.insert(format!("r{id}")) {
                        self.results += 1;
                        self.inside += u64::from(cut > 0 && call.script);
                        self.cuts += u64::from(cut > 0 && !call.script);
                    }
                    t.pending.push(Pending {
                        group: format!("results of {what}{}", if image { " (images)" } else { "" }),
                        label: Some(name),
                        chars: chars + 40,
                        cut: cut.min(chars),
                        shrunk: 0,
                        inside: call.script,
                        image,
                    });
                }
                _ => {}
            }
            if let Some(a) = answer.filter(|a| a.input > 0) {
                let new = a.id.is_empty() || counted.insert(format!("m{}", a.id));
                any |= new;
                last_new = new;
                if first && !helper {
                    start.tokens = a.input as f64;
                }
                if new {
                    let used = Used {
                        fresh: a.input.saturating_sub(a.cached + a.written) as f64,
                        written: a.written as f64,
                        writing: 1.25 * a.written as f64,
                        read: a.cached as f64,
                    };
                    self.pay_for(&mut t, used, &a.model, &line["timestamp"], !helper);
                    if let Some(p) = t.price {
                        let cost = a.output as f64 * p.output;
                        self.money.cost.output += cost;
                        self.money.helpers += if helper { cost } else { 0.0 };
                    }
                    self.output += a.output;
                }
                self.turn(&mut t, a.input as f64, new);
                t.output = a.output;
            }
        }
        self.end(&mut t);
        self.money.paths.push(std::mem::take(&mut t.path));
        self.logs += 1;
        self.chats += usize::from(any && !helper);
        self.helpers += usize::from(any && helper);
        if start.tokens > 0.0 && start.time >= self.start.time {
            self.start = start;
        }
    }
}
