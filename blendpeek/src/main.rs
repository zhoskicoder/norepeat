use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};

use blendpeek::check::{self, Severity};
use blendpeek::file::BlendFile;
use blendpeek::ids::{is_ui_type, type_label, type_plural, Ids};
use blendpeek::model::{Builder, Summary};
use blendpeek::show::{self, ShowOpts, Shower};
use blendpeek::text::{self, TextOpts};
use blendpeek::{build, diff, nodes, scene};

const AFTER_HELP: &str = "\
Examples:
  blendpeek scene.blend                           compact summary (default command)
  blendpeek scene.blend --json                    the same as JSON
  blendpeek nodes scene.blend material:Rock       full node graph of one tree
  blendpeek show scene.blend object:Hero loc rot  raw DNA fields
  blendpeek diff old.blend new.blend              what changed, by name
  blendpeek check scene.blend                     missing files and common mistakes
  blendpeek deps scene.blend --missing            external files that are not found
  blendpeek build room.txt -o room.blend          make a .blend from a short description
  blendpeek syntax                                how to write that description

Datablocks are named `type:name` (object:Cube, material:Rock, nodegroup:Scatter),
by Blender's own prefixed name (OBCube), or by a bare name if it is unique.
Exit codes: 0 ok, 1 problems found (check/deps/diff --exit-code), 2 error.";

#[derive(Parser)]
#[command(
    name = "blendpeek",
    bin_name = "blendpeek",
    version,
    about = "Read Blender .blend files as compact text, and build them from it, for AI agents and humans",
    after_help = AFTER_HELP
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct Output {
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
    /// Pretty-print JSON (implies --json).
    #[arg(long)]
    pretty: bool,
}

impl Output {
    /// `--pretty` alone also asks for JSON.
    fn normalized(self) -> Self {
        Output { json: self.json || self.pretty, pretty: self.pretty }
    }
}

#[derive(Args)]
struct BuildArgs {
    /// The scene text, or - to read it from standard input.
    file: PathBuf,
    /// File to write: .blend, .glb or .gltf. Can be given more than once.
    #[arg(long, short)]
    output: Vec<PathBuf>,
    /// Also render a PNG. Without a camera or lights in the scene, temporary ones are used.
    #[arg(long, value_name = "PNG")]
    render: Option<PathBuf>,
    /// Size of the rendered image, like 640x360 (default: the scene's resolution).
    #[arg(long, value_name = "WxH", requires = "render")]
    render_size: Option<String>,
    /// Frame to render (default: the first).
    #[arg(long, value_name = "N", requires = "render", allow_negative_numbers = true)]
    render_frame: Option<i32>,
    /// Camera to render from (default: the scene's).
    #[arg(long, value_name = "NAME", requires = "render")]
    render_camera: Option<String>,
    /// Replace files that already exist.
    #[arg(long, short)]
    force: bool,
    /// Print the summary of the new .blend.
    #[arg(long)]
    summary: bool,
    /// Save the .blend compressed.
    #[arg(long)]
    compress: bool,
    /// Write a Python script that adds the scene to an open Blender, instead of running Blender.
    #[arg(long, value_name = "PY")]
    script: Option<PathBuf>,
    /// Blender program to use (default: $BLENDER, then PATH, then the usual install folders).
    #[arg(long, value_name = "PATH")]
    blender: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scenes, collections, objects, materials, node groups, images, ... (default)
    Summary {
        /// One or more .blend files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// No limits or collapsing; include full node graphs.
        #[arg(long)]
        full: bool,
        /// Objects listed per collection before the rest are summarized.
        #[arg(long, default_value_t = 100)]
        max_objects: usize,
        /// Don't check whether referenced files exist (useful for git textconv).
        #[arg(long)]
        no_file_check: bool,
        #[command(flatten)]
        out: Output,
    },
    /// Full node graph of a material, world, node group, light or scene compositor.
    Nodes {
        /// The .blend file.
        file: PathBuf,
        /// e.g. material:Rock, nodegroup:Scatter, world:World, scene:Scene
        tree: String,
        /// Also print values that equal the node's defaults.
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        out: Output,
    },
    /// Raw DNA fields of one datablock (escape hatch for anything the summary omits).
    Show {
        /// The .blend file.
        file: PathBuf,
        /// e.g. object:Cube, mesh:Cube, OBCube, or a unique bare name
        id: String,
        /// Only fields whose path starts with one of these (e.g. loc rot modifiers)
        fields: Vec<String>,
        /// Levels of pointers / lists to expand.
        #[arg(long, short, default_value_t = 0)]
        depth: usize,
        /// Include zeros, padding and runtime fields.
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        out: Output,
    },
    /// External files (images, libraries, sounds, fonts, caches, ...) and whether they exist.
    Deps {
        /// One or more .blend files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Only list missing files; exit 1 if there are any.
        #[arg(long)]
        missing: bool,
        #[command(flatten)]
        out: Output,
    },
    /// Semantic differences between two .blend files.
    Diff {
        /// The older .blend file.
        old: PathBuf,
        /// The newer .blend file.
        new: PathBuf,
        /// Exit 1 if the files differ.
        #[arg(long)]
        exit_code: bool,
        #[command(flatten)]
        out: Output,
    },
    /// Missing files, broken references and common mistakes. Exit 1 on errors.
    Check {
        /// One or more .blend files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Also exit 1 on warnings.
        #[arg(long)]
        strict: bool,
        #[command(flatten)]
        out: Output,
    },
    /// List datablocks with user counts and libraries.
    Ids {
        /// The .blend file.
        file: PathBuf,
        /// Only this type, e.g. object, material, image.
        #[arg(long = "type", short = 't')]
        kind: Option<String>,
        /// Include UI datablocks (screens, workspaces, window managers).
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        out: Output,
    },
    /// Build a .blend (or .glb) from a short text description. Needs Blender installed.
    Build(BuildArgs),
    /// The description language used by `build`, on one page.
    Syntax,
    /// SDNA struct definitions stored in the file (for debugging and `show`).
    Dna {
        /// The .blend file.
        file: PathBuf,
        /// Print the fields of this struct.
        r#struct: Option<String>,
    },
    /// Low-level block listing.
    #[command(hide = true)]
    Blocks { file: PathBuf, filter: Option<String> },
}

const SUBCOMMANDS: &[&str] =
    &["summary", "nodes", "show", "deps", "diff", "check", "ids", "build", "syntax", "dna", "blocks", "help"];

fn main() -> ExitCode {
    // `blendpeek file.blend` means `blendpeek summary file.blend`.
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(first) = args.get(1).and_then(|a| a.to_str()) {
        let is_flag = matches!(first, "-h" | "--help" | "-V" | "--version");
        if !is_flag && !SUBCOMMANDS.contains(&first) {
            args.insert(1, "summary".into());
        }
    }
    let cli = Cli::parse_from(args);
    match run(cli.cmd) {
        Ok(code) => code,
        Err(e) => {
            if is_broken_pipe(e.as_ref()) {
                return ExitCode::SUCCESS;
            }
            eprintln!("blendpeek: {e}");
            ExitCode::from(2)
        }
    }
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn is_broken_pipe(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
}

fn emit(s: &str) -> Res<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(s.as_bytes())?;
    if !s.ends_with('\n') {
        out.write_all(b"\n")?;
    }
    out.flush()?;
    Ok(())
}

fn emit_json<T: serde::Serialize>(v: &T, out: &Output) -> Res<()> {
    let s = if out.pretty { serde_json::to_string_pretty(v)? } else { serde_json::to_string(v)? };
    emit(&s)
}

fn open(path: &Path) -> Res<BlendFile> {
    Ok(BlendFile::open(path)?)
}

fn summarize(f: &BlendFile, check_files: bool) -> Summary {
    Builder::new(f, check_files).build()
}

fn run(cmd: Cmd) -> Res<ExitCode> {
    match cmd {
        Cmd::Summary { files, full, max_objects, no_file_check, out } => {
            let out = out.normalized();
            let mut texts = Vec::new();
            let mut sums = Vec::new();
            for p in &files {
                let f = open(p)?;
                let s = summarize(&f, !no_file_check);
                if out.json {
                    sums.push(s);
                } else {
                    texts.push(text::render(&s, &TextOpts { full, max_objects }));
                }
            }
            if out.json {
                if sums.len() == 1 {
                    emit_json(&sums[0], &out)?;
                } else {
                    emit_json(&sums, &out)?;
                }
            } else {
                emit(texts.join("\n").trim_end())?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Nodes { file, tree, all, out } => nodes_cmd(&file, &tree, all, &out.normalized()),
        Cmd::Show { file, id, fields, depth, all, out } => {
            let out = out.normalized();
            let f = open(&file)?;
            let ids = Ids::collect(&f);
            let e = ids.find(&id)?;
            let opts = ShowOpts { all, depth, filters: fields, max_items: 50 };
            let mut sh = Shower::new(&ids, &opts);
            sh.walk(e.r, "", depth);
            if out.json {
                emit_json(&sh.to_json(), &out)?;
            } else {
                let mut t = format!("{}:{} ({})\n", type_label(&e.code), e.name, e.r.type_name());
                t.push_str(&sh.to_text());
                emit(&t)?;
            }
            // Fields are named as stored in the file, which is not always the
            // Python name: say what was not found and what might be meant.
            for flt in sh.unmatched() {
                let top = flt.split(['.', '[']).next().unwrap_or(flt);
                let is_field = e.r.def().fields.iter().any(|f| f.name == top);
                if is_field && top != flt && depth == 0 {
                    eprintln!("blendpeek: '{flt}' is inside '{top}'; add --depth 1 (or more) to expand it");
                    continue;
                }
                let similar = show::suggest(e.r, flt);
                if similar.is_empty() {
                    eprintln!("blendpeek: no field '{flt}' in {}", e.r.type_name());
                } else {
                    eprintln!("blendpeek: no field '{flt}' in {}; similar: {}", e.r.type_name(), similar.join(", "));
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Deps { files, missing, out } => {
            let out = out.normalized();
            let mut all = Vec::new();
            let mut lines = Vec::new();
            for p in &files {
                let f = open(p)?;
                let s = summarize(&f, true);
                let list: Vec<_> = s.external_files.into_iter().filter(|e| !missing || e.status == "missing").collect();
                if files.len() > 1 && !out.json {
                    lines.push(format!("{}:", p.display()));
                }
                if list.is_empty() && !out.json {
                    lines.push(if missing { "no missing files".into() } else { "no external files".into() });
                }
                for e in &list {
                    let mut l = format!("{} {}: {}", e.kind, blendpeek::fmt::q(&e.owner), e.path);
                    match e.status {
                        "missing" => l.push_str("  MISSING"),
                        "packed" => l.push_str("  (packed)"),
                        _ => {}
                    }
                    lines.push(l);
                }
                all.extend(list);
            }
            if out.json {
                emit_json(&all, &out)?;
            } else {
                emit(&lines.join("\n"))?;
            }
            let any_missing = all.iter().any(|e| e.status == "missing");
            Ok(if missing && any_missing { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        Cmd::Diff { old, new, exit_code, out } => {
            let out = out.normalized();
            let (fa, fb) = (open(&old)?, open(&new)?);
            let (a, b) = (summarize(&fa, false), summarize(&fb, false));
            let changes = diff::diff(&a, &b);
            if out.json {
                emit_json(&changes, &out)?;
            } else {
                emit(&diff::render(&changes, &a, &b))?;
            }
            Ok(if exit_code && !changes.is_empty() { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        Cmd::Check { files, strict, out } => {
            let out = out.normalized();
            let mut fail = false;
            let mut texts = Vec::new();
            let mut reports = Vec::new();
            for p in &files {
                let f = open(p)?;
                let s = summarize(&f, true);
                let issues = check::check(&s);
                fail |=
                    issues.iter().any(|i| i.severity == Severity::Error || (strict && i.severity == Severity::Warning));
                if out.json {
                    reports.push(serde_json::json!({ "file": p.display().to_string(), "issues": issues }));
                } else {
                    texts.push(check::render(&issues, &s.file.name));
                }
            }
            if out.json {
                emit_json(&reports, &out)?;
            } else {
                emit(texts.join("\n").trim_end())?;
            }
            Ok(if fail { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        Cmd::Ids { file, kind, all, out } => {
            let out = out.normalized();
            let f = open(&file)?;
            let ids = Ids::collect(&f);
            let code = match &kind {
                Some(k) => {
                    Some(blendpeek::ids::code_for_label(k).ok_or_else(|| format!("unknown datablock type '{k}'"))?)
                }
                None => None,
            };
            let wanted: Vec<_> = ids
                .all
                .iter()
                .filter(|e| code.is_none_or(|c| e.code == c))
                .filter(|e| all || code.is_some() || !is_ui_type(&e.code))
                .collect();
            if out.json {
                let v: Vec<_> = wanted
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "type": type_label(&e.code),
                            "name": e.name,
                            "users": e.users,
                            "fake_user": e.fake_user,
                            "library": e.lib,
                        })
                    })
                    .collect();
                emit_json(&v, &out)?;
                return Ok(ExitCode::SUCCESS);
            }
            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
            for e in wanted {
                let mut s = blendpeek::fmt::q(&e.name);
                let mut notes = Vec::new();
                if let Some(l) = &e.lib {
                    notes.push(format!("from {}", blendpeek::fmt::q(l)));
                }
                if e.fake_user {
                    notes.push("fake user".into());
                }
                // Scenes, libraries and UI data are not "used" by other datablocks.
                let structural = matches!(e.code.as_str(), "SC" | "LI" | "WS" | "WM" | "SR");
                if e.users == 0 && !e.fake_user && e.lib.is_none() && !structural && !e.builtin {
                    notes.push("unused".into());
                } else if e.users > 1 && !structural && !matches!(e.code.as_str(), "OB" | "GR") {
                    // Shared data, e.g. one mesh used by several objects.
                    notes.push(format!("{} users", e.users));
                }
                if !notes.is_empty() {
                    s.push_str(&format!(" ({})", notes.join(", ")));
                }
                let plural = type_plural(&e.code);
                match groups.iter_mut().find(|(k, _)| *k == plural) {
                    Some((_, v)) => v.push(s),
                    None => groups.push((plural, vec![s])),
                }
            }
            let order: Vec<String> = blendpeek::ids::type_order().map(type_plural).collect();
            groups.sort_by_key(|(k, _)| order.iter().position(|o| o == k).unwrap_or(usize::MAX));
            let lines: Vec<String> =
                groups.iter().map(|(k, v)| format!("{k} ({}): {}", v.len(), v.join(", "))).collect();
            emit(&lines.join("\n"))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Build(args) => build_cmd(&args),
        Cmd::Syntax => {
            emit(build::SYNTAX)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Dna { file, r#struct } => {
            let f = open(&file)?;
            let mut o = String::new();
            match r#struct {
                None => {
                    for s in &f.dna.structs {
                        o.push_str(&format!("{} ({} bytes, {} fields)\n", s.name, s.size, s.fields.len()));
                    }
                }
                Some(name) => {
                    let s = f
                        .dna
                        .struct_named(&name)
                        .map(|i| &f.dna.structs[i])
                        .ok_or_else(|| format!("no struct named '{name}' in this file's SDNA"))?;
                    o.push_str(&format!("{} ({} bytes)\n", s.name, s.size));
                    for fl in &s.fields {
                        o.push_str(&format!("  {:5} {:24} {}\n", fl.offset, fl.ty, fl.decl));
                    }
                }
            }
            emit(&o)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Blocks { file, filter } => {
            let f = open(&file)?;
            let mut o = format!(
                "Blender {} ptr{} {} format{} compression={:?} blocks={} structs={} warnings={:?}\n",
                f.header.version_string(),
                f.header.ptr_size,
                if f.header.big_endian { "big-endian" } else { "little-endian" },
                f.header.format_version,
                f.compression,
                f.blocks.len(),
                f.dna.structs.len(),
                f.warnings
            );
            for (i, b) in f.blocks.iter().enumerate() {
                let sname = f.dna.structs.get(b.sdna as usize).map(|s| s.name.as_str()).unwrap_or("?");
                if let Some(flt) = &filter {
                    if !b.code_str().contains(flt.as_str()) && !sname.contains(flt.as_str()) {
                        continue;
                    }
                }
                let idname = if b.is_id() {
                    f.block_ref(i).and_then(|r| r.id_fullname()).unwrap_or_default()
                } else {
                    String::new()
                };
                o.push_str(&format!(
                    "{i:6} {:4} {:28} len={:<8} nr={:<6} old={:#x} {}\n",
                    b.code_str(),
                    sname,
                    b.len,
                    b.nr,
                    b.old,
                    idname
                ));
            }
            emit(&o)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn nodes_cmd(file: &Path, query: &str, all: bool, out: &Output) -> Res<ExitCode> {
    let f = open(file)?;
    let ids = Ids::collect(&f);
    let e = ids.find(query)?;
    if e.placeholder {
        return Err(format!(
            "{}:{} is linked from {}; open that file instead",
            type_label(&e.code),
            e.name,
            e.lib.as_deref().unwrap_or("a library")
        )
        .into());
    }
    let tree = match e.code.as_str() {
        "NT" => Some(e.r),
        "SC" => e.r.deref("compositing_node_group").or_else(|| e.r.deref("nodetree")),
        _ => e.r.deref("nodetree"),
    };
    let mut trees: Vec<(String, blendpeek::nodes::TreeInfo)> = Vec::new();
    match tree {
        Some(t) => trees.push((format!("{}:{}", type_label(&e.code), e.name), nodes::tree_info_with(t, all))),
        None if e.code == "OB" => {
            // An object: show the node groups of its Geometry Nodes modifiers.
            for m in e.r.list("modifiers") {
                if let Some(t) = m.deref("node_group") {
                    let name = t.id_name().unwrap_or_default();
                    trees.push((
                        format!("nodegroup:{name} (modifier {})", m.string("modifier.name").unwrap_or_default()),
                        nodes::tree_info_with(t, all),
                    ));
                }
            }
            if trees.is_empty() {
                return Err(format!(
                    "object '{}' has no Geometry Nodes modifiers; name a material or node group instead",
                    e.name
                )
                .into());
            }
        }
        None => return Err(format!("{}:{} has no node tree", type_label(&e.code), e.name).into()),
    }
    if out.json {
        if trees.len() == 1 {
            emit_json(&trees[0].1, out)?;
        } else {
            let v: Vec<_> = trees.iter().map(|(n, t)| serde_json::json!({ "tree": n, "graph": t })).collect();
            emit_json(&v, out)?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut o = String::new();
    for (name, t) in &trees {
        // Counted like the summary: frames are layout, not nodes.
        let frames = t.nodes.iter().filter(|n| nodes::is_layout(n)).count();
        let frames = match frames {
            0 => String::new(),
            1 => ", 1 frame".to_string(),
            k => format!(", {k} frames"),
        };
        let count = t.nodes.iter().filter(|n| !nodes::is_layout(n)).count();
        o.push_str(&format!("{name} ({} tree, {count} nodes{frames}, {} links)\n", t.kind, t.links.len()));
        o.push_str(&nodes::tree_text(t, "  "));
    }
    emit(&o)?;
    Ok(ExitCode::SUCCESS)
}

fn build_cmd(a: &BuildArgs) -> Res<ExitCode> {
    if a.output.is_empty() && a.render.is_none() && a.script.is_none() {
        return Err("nothing to write; add -o scene.blend".into());
    }
    let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if let Some(p) = a.output.iter().find(|p| !["blend", "glb", "gltf"].contains(&ext(p).as_str())) {
        return Err(format!("can't write {}; use .blend, .glb or .gltf", p.display()).into());
    }
    if let Some(p) = a.render.iter().find(|p| ext(p) != "png") {
        return Err(format!("can't render to {}; use .png", p.display()).into());
    }
    let render_size = match &a.render_size {
        None => None,
        Some(s) => {
            let size = s.split_once('x').and_then(|(w, h)| Some([w.parse::<u32>().ok()?, h.parse::<u32>().ok()?]));
            Some(
                size.filter(|s| s.iter().all(|v| (4..=16384).contains(v)))
                    .ok_or("--render-size needs WxH, like 640x360")?,
            )
        }
    };
    let stdin = a.file.as_os_str() == "-";
    let source = if stdin { "stdin".to_string() } else { a.file.display().to_string() };
    let raw = if stdin {
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut b)?;
        b
    } else {
        std::fs::read(&a.file).map_err(|e| format!("{source}: {e}"))?
    };
    let src = scene::decode(&raw).ok_or_else(|| format!("{source} is not UTF-8 text"))?;
    let report = |problems: &[scene::Problem]| {
        // One mistake can cause many; the first ones are the ones to fix.
        const MAX: usize = 20;
        for p in problems.iter().take(MAX) {
            eprintln!("line {}: {}", p.line, p.msg);
        }
        if problems.len() > MAX {
            eprintln!("+{} more", problems.len() - MAX);
        }
        eprintln!("blendpeek: {} in {source}; nothing was written", plural(problems.len(), "problem"));
        Ok(ExitCode::from(2))
    };
    let plan = match scene::parse(&src) {
        Ok(p) => p,
        Err(problems) => return report(&problems),
    };
    if let Some(name) = &a.render_camera {
        let cams: Vec<&str> = plan["objects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| o["kind"] == "camera")
            .flat_map(|o| o["copies"].as_array().into_iter().flatten())
            .filter_map(|c| c["name"].as_str())
            .collect();
        if !cams.contains(&name.as_str()) {
            let have = if cams.is_empty() { "it has none".into() } else { format!("it has {}", cams.join(", ")) };
            return Err(format!("no camera '{name}' in {source}; {have}").into());
        }
    }
    let outputs = a.output.iter().map(|p| build::absolute(p)).collect::<Result<Vec<_>, _>>()?;
    let render = a.render.as_deref().map(build::absolute).transpose()?;
    for p in outputs.iter().chain(&render).chain(&a.script) {
        if p.exists() && !a.force {
            return Err(format!("{} already exists; add --force to replace it", p.display()).into());
        }
        if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty() && !d.is_dir()) {
            return Err(format!("no folder {}", d.display()).into());
        }
    }
    // Paths in the text are relative to the text, or to where the command runs.
    let base = match a.file.parent().filter(|_| !stdin) {
        Some(d) if !d.as_os_str().is_empty() => build::absolute(d)?,
        _ => std::env::current_dir()?,
    };
    if let Some(p) = &a.script {
        std::fs::write(p, build::script(&plan, &base)?)?;
        emit(&format!("wrote {}; run it in Blender with exec(open(path).read())", p.display()))?;
    }
    if outputs.is_empty() && render.is_none() {
        return Ok(ExitCode::SUCCESS);
    }
    let blender = build::find_blender(a.blender.as_deref())?;
    let job = build::Job {
        plan: &plan,
        base: &base,
        outputs: &outputs,
        render: render.as_deref(),
        render_size,
        render_frame: a.render_frame,
        render_camera: a.render_camera.as_deref(),
        compress: a.compress,
    };
    if let Err(problems) = build::run(&blender, &job)? {
        return report(&problems);
    }
    for (shown, p) in a.output.iter().zip(&outputs) {
        if !p.is_file() {
            return Err(format!("Blender did not write {}", shown.display()).into());
        }
        if ext(p) != "blend" {
            emit(&format!("built {}", shown.display()))?;
            continue;
        }
        // Read the result back: what was saved, not what was asked for.
        let s = summarize(&open(p)?, true);
        emit(&format!("built {}: {}", shown.display(), text::counts_line(&s.file)))?;
        // A scene without a camera is fine when it is an asset, not a picture.
        let wanted = |i: &&check::Issue| i.severity != Severity::Info && !i.message.starts_with("no active camera");
        for i in check::check(&s).iter().filter(wanted) {
            emit(&check::line(i))?;
        }
        if a.summary {
            emit(&text::render(&s, &TextOpts::default()))?;
        }
    }
    if let Some(p) = &a.render {
        emit(&format!("rendered {}", p.display()))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}
