use std::ffi::OsString;
use std::io::{IsTerminal, Read, Write};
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
  blendpeek edit room.blend changes.txt           change a .blend with the same kind of text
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

/// What `build` and `edit` can write.
#[derive(Args)]
struct MakeArgs {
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
    /// Render only this object and what belongs to it, as the camera sees it.
    #[arg(long, value_name = "NAME", requires = "render")]
    near: Option<String>,
    /// Replace files that already exist.
    #[arg(long, short)]
    force: bool,
    /// Try the text that just failed again, with these lines corrected: '27: Lamp: cube 1'. - reads them from
    /// standard input.
    #[arg(long, value_name = "LINES", num_args = 0..=1, default_missing_value = "")]
    fix: Option<String>,
    /// Blender program to use (default: $BLENDER, then PATH, then the usual install folders).
    #[arg(long, value_name = "PATH")]
    blender: Option<PathBuf>,
}

#[derive(Args)]
struct BuildArgs {
    /// The scene: the text itself, a file with it, or - for standard input.
    #[arg(allow_hyphen_values = true, required_unless_present = "fix")]
    file: Option<PathBuf>,
    #[command(flatten)]
    make: MakeArgs,
    /// Print the summary of the new .blend.
    #[arg(long)]
    summary: bool,
    /// Save the .blend compressed.
    #[arg(long)]
    compress: bool,
    /// Write a Python script that adds the scene to an open Blender, instead of running Blender.
    #[arg(long, value_name = "PY")]
    script: Option<PathBuf>,
}

#[derive(Args)]
struct EditArgs {
    /// The .blend file to change. Blender keeps the old version next to it as .blend1.
    file: PathBuf,
    /// The changes: the text itself, a file with it, or - for standard input (the default).
    #[arg(allow_hyphen_values = true)]
    text: Option<OsString>,
    /// With -o, the file itself stays as it is.
    #[command(flatten)]
    make: MakeArgs,
}

#[derive(Args)]
struct RunArgs {
    /// The .blend file to change. Blender keeps the old version next to it as .blend1.
    file: PathBuf,
    /// The Python code itself, a file with it, or - for standard input (the default). bpy, bmesh, math, random, np,
    /// Vector, Matrix, Euler, D (bpy.data) and C (bpy.context) are there already, and the file is saved at the end.
    #[arg(allow_hyphen_values = true)]
    code: Option<OsString>,
    /// With -o, the file itself stays as it is.
    #[command(flatten)]
    make: MakeArgs,
}

#[derive(Args)]
struct RenderArgs {
    /// The .blend file. It stays as it is.
    file: PathBuf,
    /// The picture to write.
    png: PathBuf,
    /// Its size, like 640x360 (default: the scene's resolution).
    size: Option<String>,
    /// Camera to look through (default: the scene's).
    #[arg(long, value_name = "NAME")]
    camera: Option<String>,
    /// A close-up: only this object and what belongs to it, as the camera sees it.
    #[arg(long, value_name = "NAME")]
    near: Option<String>,
    /// Frame to render (default: the first).
    #[arg(long, value_name = "N", allow_negative_numbers = true)]
    frame: Option<i32>,
    /// Replace a picture that blendpeek didn't make.
    #[arg(long, short)]
    force: bool,
    /// Blender program to use (default: $BLENDER, then PATH, then the usual install folders).
    #[arg(long, value_name = "PATH")]
    blender: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scenes, collections, objects, materials, node groups, images, ... (default)
    Summary {
        /// One or more .blend files; after them, names to see only those objects: 'Chair_*', 'Kitchen/*', Table.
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
    /// Change a .blend with the same kind of text: lines about what is in it, and new ones. Needs Blender installed.
    Edit(EditArgs),
    /// Run Python on a .blend, for what the text has no words for. Saves it and says what is different. Needs Blender installed.
    Run(RunArgs),
    /// Take a picture of a .blend: blendpeek render room.blend view.png 640x360 --camera Side. Needs Blender installed.
    Render(RenderArgs),
    /// How to write the text for `build` and `edit`, on one short page.
    Syntax {
        /// Print another page instead. more: random copies, keys, constraints, node trees. photo: pictures that look real.
        #[arg(value_parser = ["more", "photo"])]
        page: Option<String>,
    },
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

const SUBCOMMANDS: &[&str] = &[
    "summary", "nodes", "show", "deps", "diff", "check", "ids", "build", "edit", "run", "render", "syntax", "dna",
    "blocks", "help",
];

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
            let is_file = |p: &PathBuf| p.exists() || ext(p).starts_with("blend");
            let names = files.iter().skip(1).filter(|p| !is_file(p)).map(|p| p.to_string_lossy().into_owned());
            let names: Vec<String> = names.collect();
            let mut nothing = false;
            for p in files.iter().enumerate().filter(|(i, p)| *i == 0 || is_file(p)).map(|(_, p)| p) {
                let f = open(p)?;
                let mut s = summarize(&f, !no_file_check);
                if !names.is_empty() {
                    let opts = TextOpts { full, max_objects };
                    let some = only(&mut s, &names, &opts);
                    texts.push(some.unwrap_or_else(|| {
                        // The names that are there are what helps then.
                        nothing = true;
                        eprintln!("This is the whole file:");
                        text::render(&s, &opts)
                    }));
                }
                if out.json {
                    sums.push(s);
                } else if names.is_empty() {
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
            Ok(if nothing { ExitCode::from(1) } else { ExitCode::SUCCESS })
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
        Cmd::Build(a) => build_cmd(&a),
        Cmd::Edit(args) => edit_cmd(&args, false),
        Cmd::Run(a) => edit_cmd(&EditArgs { file: a.file, text: a.code, make: a.make }, true),
        Cmd::Render(a) => edit_cmd(
            &EditArgs {
                file: a.file,
                text: Some(OsString::new()),
                make: MakeArgs {
                    output: Vec::new(),
                    render: Some(a.png),
                    render_size: a.size,
                    render_frame: a.frame,
                    render_camera: a.camera,
                    near: a.near,
                    force: a.force,
                    fix: None,
                    blender: a.blender,
                },
            },
            false,
        ),
        Cmd::Syntax { page } => {
            match page.as_deref() {
                Some("photo") => emit(build::PHOTO)?,
                Some(_) => emit(build::MORE)?,
                None => emit(&format!(
                    "{}\nA picture that should look like a photo: blendpeek syntax photo\nConstraints, node trees and more: blendpeek syntax more",
                    build::SYNTAX
                ))?,
            }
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
    if query.contains(['*', '?']) && !ids.all.iter().any(|e| e.name == query) {
        // Several, like `Wood*`.
        let (kind, like) = query.split_once(':').unwrap_or(("", query));
        let trees = ["material", "nodegroup", "world"].into_iter().filter(|k| kind.is_empty() || *k == kind);
        let found = trees.flat_map(|k| ids.all.iter().filter(move |e| type_label(&e.code) == k).map(move |e| (k, e)));
        let found: Vec<_> = found.filter(|(_, e)| !e.placeholder && scene::fits(like, &e.name)).collect();
        if found.is_empty() {
            return Err(format!("no material or node group like '{query}'").into());
        }
        for (kind, e) in found {
            let _ = nodes_cmd(file, &format!("{kind}:{}", e.name), all, out)?;
        }
        return Ok(ExitCode::SUCCESS);
    }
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

/// Keeps the objects and materials with these names, or like these patterns, and returns their lines.
/// None if there is nothing like that. What isn't there is said beside the output.
fn only(s: &mut Summary, names: &[String], opts: &TextOpts) -> Option<String> {
    let (mut objects, mut materials) = (Vec::new(), Vec::new());
    for n in names {
        match scene::find_objects(s, n) {
            Ok(found) => objects.extend(found),
            // Not an object: perhaps a material.
            Err(e) => {
                let before = materials.len();
                materials.extend(s.materials.iter().map(|m| m.name.clone()).filter(|m| scene::fits(n, m)));
                if materials.len() == before {
                    eprintln!("blendpeek: {e}");
                }
            }
        }
    }
    if objects.is_empty() && materials.is_empty() {
        return None;
    }
    let place: std::collections::HashMap<String, usize> =
        objects.into_iter().rev().enumerate().map(|(i, n)| (n, i)).collect();
    s.objects.retain(|o| o.linked_from.is_none() && place.contains_key(&o.name));
    // In the order they were asked for.
    s.objects.sort_by_key(|o| std::cmp::Reverse(place[&o.name]));
    s.materials.retain(|m| materials.contains(&m.name));
    Some(text::lines(&s.objects.iter().collect::<Vec<_>>(), &s.materials.iter().collect::<Vec<_>>(), opts))
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// The text of a file or of standard input, with the name to call it by.
/// A short text can also be the argument itself: `blendpeek edit a.blend 'Table: at 0 0 1'`.
fn read_text(p: &Path) -> Res<(String, String)> {
    if let Some(t) = p.to_str().filter(|t| is_text(t) && !p.exists()) {
        return Ok((t.to_string(), "the text".to_string()));
    }
    let stdin = p.as_os_str() == "-";
    let source = if stdin { "stdin".to_string() } else { p.display().to_string() };
    let raw = if stdin {
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut b)?;
        b
    } else {
        std::fs::read(p).map_err(|e| format!("{source}: {e}"))?
    };
    let text = scene::decode(&raw).ok_or_else(|| format!("{source} is not UTF-8 text"))?;
    Ok((text, source))
}

/// Whether an argument is scene text or code rather than the name of a file with it.
fn is_text(t: &str) -> bool {
    t.contains([' ', '\n', '(', '=']) && !t.ends_with(".txt") && !t.ends_with(".py")
}

/// The folder that paths in the text are relative to: that of the text, or where the command runs.
fn base_of(text: &Path) -> Res<PathBuf> {
    let file = text.is_file();
    Ok(match text.parent().filter(|_| file) {
        Some(d) if !d.as_os_str().is_empty() => build::absolute(d)?,
        _ => std::env::current_dir()?,
    })
}

/// What to build or change.
struct Text {
    src: String,
    source: String,
    /// Not for a text in a file, which can be corrected there.
    waiting: Option<Waiting>,
}

impl Text {
    fn get(arg: Option<&Path>, fix: Option<&str>, waiting: Waiting) -> Res<Text> {
        let own = |src: String, waiting: Waiting| Text { src, source: "the text".into(), waiting: Some(waiting) };
        if let Some(lines) = fix {
            if arg.is_some() {
                return Err("--fix goes on with the text that failed, so leave out the new one".into());
            }
            let lines = if lines == "-" { read_text(Path::new("-"))?.0 } else { lines.to_string() };
            return Ok(own(waiting.corrected(&lines)?, waiting));
        }
        let Some(arg) = arg else { return Ok(own(String::new(), waiting)) };
        let (src, source) = read_text(arg)?;
        // Whatever waited is out of date.
        waiting.forget();
        let given = arg.as_os_str() == "-" || !arg.exists();
        Ok(Text { src, source, waiting: given.then_some(waiting) })
    }

    /// Reports how it went. A text that failed is kept.
    fn finish(&self, result: Res<Result<(), Vec<scene::Problem>>>) -> Res<ExitCode> {
        let problems = match result {
            Ok(Ok(())) => {
                if let Some(w) = &self.waiting {
                    w.forget();
                }
                return Ok(ExitCode::SUCCESS);
            }
            Ok(Err(problems)) => {
                report(&problems, &self.source);
                problems
            }
            Err(e) if is_broken_pipe(e.as_ref()) => return Err(e),
            Err(e) => {
                eprintln!("blendpeek: {e}");
                Vec::new()
            }
        };
        if let Some(w) = self.waiting.as_ref().filter(|_| !self.src.trim().is_empty()) {
            w.keep(&self.src, &problems);
        }
        Ok(ExitCode::from(2))
    }
}

/// A text that was part of the command and failed. It waits here, so that only its wrong lines have to be sent again.
struct Waiting {
    /// `build`, or `edit room.blend`.
    command: String,
    /// `-o room.blend`
    target: String,
    file: String,
}

impl Waiting {
    fn new(command: String, m: &MakeArgs, about: Option<&Path>) -> Waiting {
        use std::hash::{Hash, Hasher};
        let first = m.output.first().map(|p| ("-o", p)).or(m.render.as_ref().map(|p| ("--render", p)));
        let target = first.map(|(o, p)| format!("{o} {}", shown(p))).unwrap_or_default();
        let mut h = std::hash::DefaultHasher::new();
        command.split(' ').next().hash(&mut h);
        about.or(first.map(|f| f.1.as_path())).map(build::absolute).and_then(Result::ok).hash(&mut h);
        Waiting { command, target, file: format!("{:016x}.txt", h.finish()) }
    }

    /// Folders of this user only, the best first.
    fn rooms() -> Vec<PathBuf> {
        if cfg!(windows) {
            return vec![std::env::temp_dir().join("blendpeek")];
        }
        let var = |n: &str| std::env::var_os(n).map(PathBuf::from).filter(|p| p.is_absolute());
        let own = [var("XDG_RUNTIME_DIR"), var("TMPDIR"), var("XDG_CACHE_HOME"), var("HOME").map(|h| h.join(".cache"))];
        let shared = |p: &PathBuf| [Path::new("/tmp"), Path::new("/var/tmp")].contains(&p.as_path());
        own.into_iter().flatten().filter(|p| !shared(p)).map(|p| p.join("blendpeek")).collect()
    }

    fn forget(&self) {
        for d in Waiting::rooms() {
            let _ = std::fs::remove_file(d.join(&self.file));
        }
    }

    /// The text that waits, with these lines corrected.
    fn corrected(&self, lines: &str) -> Res<String> {
        let found = Waiting::rooms().into_iter().find_map(|d| std::fs::read_to_string(d.join(&self.file)).ok());
        let text = found.ok_or("--fix corrects a text that just failed for the same file, and there is none")?;
        Ok(correct(&text, lines)?)
    }

    /// Puts the text aside and says how to go on.
    fn keep(&self, text: &str, problems: &[scene::Problem]) {
        self.forget();
        let put =
            |d: PathBuf| std::fs::create_dir_all(&d).and_then(|()| std::fs::write(d.join(&self.file), text)).is_ok();
        if !Waiting::rooms().into_iter().any(put) {
            return;
        }
        let mut wrong: Vec<usize> = problems.iter().map(|p| p.line).filter(|n| *n > 0).collect();
        wrong.dedup();
        let sample = |n: &usize| {
            let line = text.lines().nth(n - 1).unwrap_or("").trim();
            let name = line.split_once(':').map(|(n, _)| n).filter(|n| n.len() < 40 && !n.contains('\''));
            format!("{n}: {}...", name.map(|n| format!("{n}: ")).unwrap_or_default())
        };
        let lines = wrong.iter().take(3).map(sample).collect::<Vec<_>>().join("\n");
        let (what, fix) = match wrong.len() {
            0 => ("The text is kept; to use it again", "--fix".to_string()),
            1 => ("The text is kept; to send only the corrected line", format!("--fix '{lines}'")),
            _ => ("The text is kept; to send only the corrected lines", format!("--fix '{lines}'")),
        };
        let command = [self.command.as_str(), &fix, &self.target].join(" ");
        eprintln!("{what}: blendpeek {} (and the other options as before)", command.trim_end());
    }
}

/// A path as it can stand in a command.
fn shown(p: &Path) -> String {
    let s = p.display().to_string();
    if s.contains(' ') {
        format!("\"{s}\"")
    } else {
        s
    }
}

/// Puts corrected lines in place of those with their numbers, like `27: Lamp: cube 1`. Lines without a number go after
/// the one before them, and a number alone takes its line out.
fn correct(text: &str, lines: &str) -> Result<String, String> {
    let mut out: Vec<String> = text.lines().map(str::to_string).collect();
    let (mut last, count) = (None, out.len());
    for l in lines.lines() {
        let numbered = l.split_once(':').and_then(|(n, rest)| {
            let n = n.trim();
            Some((n.strip_prefix("line ").unwrap_or(n).parse::<usize>().ok()?, rest))
        });
        match (numbered, last) {
            (Some((n, rest)), _) => {
                if n == 0 || n > count {
                    return Err(format!("there is no line {n}; the text has {count}"));
                }
                // As far in as before, unless it says how far.
                let old = &out[n - 1];
                let space = &old[..old.len() - old.trim_start().len()];
                let rest = rest.strip_prefix(' ').unwrap_or(rest).trim_end();
                out[n - 1] = if rest.starts_with(char::is_whitespace) || rest.is_empty() {
                    rest.to_string()
                } else {
                    format!("{space}{rest}")
                };
                last = Some(n - 1);
            }
            (None, Some(i)) => out[i] = format!("{}\n{l}", out[i]),
            (None, None) if l.trim().is_empty() => {}
            (None, None) => return Err("a corrected line starts with its number, like --fix '27: Lamp: cube 1'".into()),
        }
    }
    Ok(out.join("\n") + "\n")
}

fn report(problems: &[scene::Problem], source: &str) {
    // One mistake can cause many; the first ones are the ones to fix.
    const MAX: usize = 20;
    for p in problems.iter().take(MAX) {
        match p.line {
            0 => eprintln!("{}", p.msg),
            n => eprintln!("line {n}: {}", p.msg),
        }
    }
    if problems.len() > MAX {
        eprintln!("+{} more", problems.len() - MAX);
    }
    eprintln!("blendpeek: {} in {source}; nothing was written", plural(problems.len(), "problem"));
}

/// Whether blendpeek rendered this picture. A new one may take its place without asking.
fn our_render(p: &Path) -> bool {
    const NOTE: &[u8] = b"tEXtNote\0blendpeek";
    let mut head = Vec::new();
    let read = std::fs::File::open(p).and_then(|f| f.take(1 << 16).read_to_end(&mut head));
    read.is_ok() && head.starts_with(b"\x89PNG") && head.windows(NOTE.len()).any(|w| w == NOTE)
}

impl MakeArgs {
    fn render_size(&self) -> Res<Option<[u32; 2]>> {
        let Some(s) = &self.render_size else { return Ok(None) };
        let size = s.split_once('x').and_then(|(w, h)| Some([w.parse::<u32>().ok()?, h.parse::<u32>().ok()?]));
        let size = size.filter(|s| s.iter().all(|v| (4..=16384).contains(v)));
        Ok(Some(size.ok_or("--render-size needs WxH, like 640x360")?))
    }

    /// Checks the names of the files to write, before any work is done.
    fn check_names(&self) -> Res<()> {
        if let Some(p) = self.output.iter().find(|p| !["blend", "glb", "gltf"].contains(&ext(p).as_str())) {
            return Err(format!("can't write {}; use .blend, .glb or .gltf", p.display()).into());
        }
        if let Some(p) = self.render.iter().find(|p| ext(p) != "png") {
            return Err(format!("can't render to {}; use .png", p.display()).into());
        }
        Ok(())
    }

    /// Full paths of the files and the picture to write, if nothing is in the way.
    fn targets(&self, also: Option<&Path>) -> Res<(Vec<PathBuf>, Option<PathBuf>)> {
        let outputs = self.output.iter().map(|p| build::absolute(p)).collect::<Result<Vec<_>, _>>()?;
        let render = self.render.as_deref().map(build::absolute).transpose()?;
        for p in outputs.iter().chain(&render).map(PathBuf::as_path).chain(also) {
            if p.exists() && !self.force && !(Some(p) == render.as_deref() && our_render(p)) {
                return Err(format!("{} already exists; add --force to replace it", p.display()).into());
            }
            if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty() && !d.is_dir()) {
                return Err(format!("no folder {}", d.display()).into());
            }
        }
        Ok((outputs, render))
    }

    fn check_camera(&self, cameras: &[&str], source: &str) -> Res<()> {
        let Some(name) = self.render_camera.as_deref().filter(|n| !cameras.contains(n)) else { return Ok(()) };
        let have = if cameras.is_empty() { "it has none".into() } else { format!("it has {}", cameras.join(", ")) };
        Err(format!("no camera '{name}' in {source}; {have}").into())
    }
}

/// The object to look at from near, if the plan makes it.
fn made_here<'a>(plan: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    let objects = plan["objects"].as_array().into_iter().flatten();
    let mut names =
        objects.flat_map(|o| o["copies"].as_array().into_iter().flatten()).filter_map(|c| c["name"].as_str());
    names.find(|n| *n == name)
}

/// Names of the cameras that a plan makes.
fn new_cameras(plan: &serde_json::Value) -> Vec<&str> {
    let objects = plan["objects"].as_array().into_iter().flatten().filter(|o| o["kind"] == "camera");
    objects.flat_map(|o| o["copies"].as_array().into_iter().flatten()).filter_map(|c| c["name"].as_str()).collect()
}

/// `file` is where all of it can be seen, if not all is shown.
fn print_built(built: &build::Built, file: Option<&Path>, render: Option<&Path>) -> Res<()> {
    // A picture says a lot, but not the sizes.
    let (many, count) = (if render.is_some() { 12 } else { 20 }, built.shapes.len());
    if count > 0 {
        emit(&built.shapes.iter().take(many).map(build::Shape::line).collect::<Vec<_>>().join("\n"))?;
        if count > many {
            let all = file.map(|f| f.display().to_string()).map(|f| if f.contains(' ') { format!("'{f}'") } else { f });
            let all = all.map_or(String::new(), |f| format!("; all: blendpeek {f}"));
            emit(&format!("+{} more{all}", count - many))?;
        }
    }
    let by = built.exposure_by;
    // As fine as the text writes its own: -.25 stays that.
    let fine = if ((by * 10.0).round() / 10.0 - by).abs() > 1e-6 { 100.0 } else { 10.0 };
    let num = |v: f64| blendpeek::fmt::num((v * fine).round() / fine);
    let found = match built.exposure {
        Some(e) if by == 0.0 => Some(format!("exposure {} fits its light", num(e))),
        Some(e) => Some(format!("exposure {}: {} that fits its light, and your {}", num(e), num(e - by), num(by))),
        None => built.white.map(|w| format!("white {w} fits its light")),
    };
    if let Some(p) = render {
        let found = found.map(|f| format!("; {f}")).unwrap_or_default();
        let beyond = if built.beyond.is_empty() { String::new() } else { format!("\n{}", built.beyond) };
        let tone = if built.tone.is_empty() { String::new() } else { format!("\n{}", built.tone) };
        emit(&format!("rendered {}{found}{tone}{beyond}", p.display()))?;
    } else if let Some(f) = found {
        emit(&f)?;
    }
    Ok(())
}

/// Problems worth telling; a scene without a camera is fine when it is an asset, not a picture.
fn warnings(s: &Summary) -> Vec<check::Issue> {
    // A part that got no color in the text is no surprise.
    let expected = ["no active camera", "has an empty material slot"];
    let wanted = |i: &check::Issue| i.severity != Severity::Info && !expected.iter().any(|e| i.message.starts_with(e));
    check::check(s).into_iter().filter(wanted).collect()
}

/// Problems that an edit brought: not those that were there, nor those a copy has from its original.
fn new_warnings(before: &Summary, after: &Summary) -> Vec<String> {
    // The numbers in a message may be different now, and the slashes in paths.
    let what = |i: &check::Issue| i.message.split('(').next().unwrap_or("").replace('\\', "/");
    let mesh = |s: &Summary, i: &check::Issue| {
        let name = i.subject.strip_prefix("object:")?;
        s.objects.iter().find(|o| o.name == name)?.data.clone()
    };
    let known: Vec<_> = warnings(before).iter().map(|i| (what(i), i.subject.clone(), mesh(before, i))).collect();
    let old = |i: &check::Issue| {
        let data = mesh(after, i);
        known.iter().any(|k| k.0 == what(i) && (k.1 == i.subject || data.is_some() && k.2 == data))
    };
    grouped(warnings(after).into_iter().filter(|i| !old(i)).collect())
}

/// The same for several objects is one line, without the numbers.
fn grouped(issues: Vec<check::Issue>) -> Vec<String> {
    let mut groups: Vec<(String, Vec<check::Issue>)> = Vec::new();
    for i in issues {
        let text = match i.message.split_once(" (").and_then(|(a, b)| Some((a, b.split_once(')')?.1))) {
            Some((a, b)) => format!("{a}{b}"),
            None => i.message.clone(),
        };
        match groups.iter_mut().find(|g| g.0 == text && g.1[0].subject.starts_with("object:")) {
            Some(g) if i.subject.starts_with("object:") => g.1.push(i),
            _ => groups.push((text, vec![i])),
        }
    }
    let name = |i: &check::Issue| i.subject.trim_start_matches("object:").to_string();
    let line = |(text, list): &(String, Vec<check::Issue>)| match &list[..] {
        [one] => check::line(one),
        list => format!("warning {}: {text}", blendpeek::fmt::name_range(&list.iter().map(name).collect::<Vec<_>>())),
    };
    groups.iter().map(line).collect()
}

fn build_cmd(a: &BuildArgs) -> Res<ExitCode> {
    let m = &a.make;
    if m.output.is_empty() && m.render.is_none() && a.script.is_none() {
        return Err("nothing to write; add -o scene.blend".into());
    }
    m.check_names()?;
    let text = Text::get(a.file.as_deref(), m.fix.as_deref(), Waiting::new("build".into(), m, None))?;
    text.finish(build_text(a, &text))
}

type Tried = Res<Result<(), Vec<scene::Problem>>>;

fn build_text(a: &BuildArgs, text: &Text) -> Tried {
    let m = &a.make;
    let render_size = m.render_size()?;
    let plan = match scene::parse(&text.src) {
        Ok(p) => p,
        Err(problems) => return Ok(Err(problems)),
    };
    m.check_camera(&new_cameras(&plan), &text.source)?;
    let near = m
        .near
        .as_deref()
        .map(|n| made_here(&plan, n).ok_or(format!("no object '{n}' in {}", text.source)))
        .transpose()?;
    let (outputs, render) = m.targets(a.script.as_deref())?;
    let base = base_of(a.file.as_deref().unwrap_or(Path::new("-")))?;
    if let Some(p) = &a.script {
        std::fs::write(p, build::script(&plan, &base)?)?;
        emit(&format!("wrote {}; run it in Blender with exec(open(path).read())", p.display()))?;
    }
    if outputs.is_empty() && render.is_none() {
        return Ok(Ok(()));
    }
    let blender = build::find_blender(m.blender.as_deref())?;
    let job = build::Job {
        plan: &plan,
        code: None,
        file: None,
        base: &base,
        outputs: &outputs,
        render: render.as_deref(),
        render_size,
        render_frame: m.render_frame,
        render_camera: m.render_camera.as_deref(),
        render_near: near,
        compress: a.compress,
    };
    let built = match build::run(&blender, &job)? {
        Ok(b) => b,
        Err(problems) => return Ok(Err(problems)),
    };
    for n in &built.notes {
        let place = if n.line > 0 { format!(", line {}", n.line) } else { String::new() };
        emit(&format!("note{place}: {}", n.msg))?;
    }
    for (shown, p) in m.output.iter().zip(&outputs) {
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
        for w in grouped(warnings(&s)) {
            emit(&w)?;
        }
        if a.summary {
            emit(&text::render(&s, &TextOpts::default()))?;
        }
    }
    let file = m.output.iter().find(|p| ext(p) == "blend");
    print_built(&built, file.map(|p| p.as_path()), m.render.as_deref())?;
    Ok(Ok(()))
}

/// `edit`, or `run` if the text is Python code.
fn edit_cmd(a: &EditArgs, code: bool) -> Res<ExitCode> {
    let m = &a.make;
    m.check_names()?;
    let arg = a.text.as_ref().map(PathBuf::from);
    // Only a picture of the file as it is needs no text.
    let none = match &arg {
        Some(t) => t.as_os_str().is_empty(),
        None => m.fix.is_some() || std::io::stdin().is_terminal(),
    };
    let arg = (!none).then(|| arg.unwrap_or_else(|| "-".into()));
    let waiting = Waiting::new(format!("{} {}", if code { "run" } else { "edit" }, shown(&a.file)), m, Some(&a.file));
    let text = Text::get(arg.as_deref(), m.fix.as_deref(), waiting)?;
    text.finish(edit_text(a, &text, arg.as_deref(), code))
}

fn edit_text(a: &EditArgs, text: &Text, arg: Option<&Path>, code: bool) -> Tried {
    let m = &a.make;
    let render_size = m.render_size()?;
    let before = summarize(&open(&a.file)?, true);
    let plan = match scene::parse_edit(if code { "" } else { &text.src }, scene::Existing::of(&before)) {
        Ok(p) => p,
        Err(problems) => return Ok(Err(problems)),
    };
    let empty = text.src.trim().is_empty();
    if empty && m.output.is_empty() && m.render.is_none() {
        return Err(if code {
            "no code; write it after the file, like blendpeek run a.blend 'D.objects[\"Table\"].location.z = 1'".into()
        } else {
            "no changes; write them after the file, like blendpeek edit a.blend 'Table: at 0 0 1'".into()
        });
    }
    let mut cameras = new_cameras(&plan);
    cameras.extend(before.objects.iter().filter(|o| o.kind == "camera").map(|o| o.name.as_str()));
    m.check_camera(&cameras, &a.file.display().to_string())?;
    let near = match m.near.as_deref() {
        Some(n) if made_here(&plan, n).is_some() => Some(n.to_string()),
        Some(n) => blendpeek::scene::find_objects(&before, n)?.into_iter().next(),
        None => None,
    };
    let (mut outputs, render) = m.targets(None)?;
    let mut shown: Vec<&Path> = m.output.iter().map(PathBuf::as_path).collect();
    let file = build::absolute(&a.file)?;
    if outputs.is_empty() && !empty {
        outputs.push(file.clone());
        shown.push(&a.file);
    }
    let blender = build::find_blender(m.blender.as_deref())?;
    let base = base_of(arg.unwrap_or(Path::new("-")))?;
    let job = build::Job {
        plan: &plan,
        code: code.then_some(&text.src),
        file: Some(&file),
        base: &base,
        outputs: &outputs,
        render: render.as_deref(),
        render_size,
        render_frame: m.render_frame,
        render_camera: m.render_camera.as_deref(),
        render_near: near.as_deref(),
        compress: before.file.compression != blendpeek::file::Compression::None,
    };
    let built = match build::run(&blender, &job)? {
        Ok(b) => b,
        Err(problems) => return Ok(Err(problems)),
    };
    for n in &built.notes {
        let place = if n.line > 0 { format!(", line {}", n.line) } else { String::new() };
        emit(&format!("note{place}: {}", n.msg))?;
    }
    for l in &built.said {
        emit(l)?;
    }
    for (shown, p) in shown.into_iter().zip(&outputs) {
        if !p.is_file() {
            return Err(format!("Blender did not write {}", shown.display()).into());
        }
        if ext(p) != "blend" {
            emit(&format!("wrote {}", shown.display()))?;
            continue;
        }
        // What is different now, read back from the saved file.
        let after = summarize(&open(p)?, true);
        let lines = diff::brief(&diff::diff(&before, &after), &after, &built.shapes);
        const MAX: usize = 40;
        let what = if lines.is_empty() { "; nothing is different" } else { "" };
        emit(&format!("saved {}{what}", shown.display()))?;
        for l in lines.iter().take(MAX) {
            emit(l)?;
        }
        if lines.len() > MAX {
            emit(&format!("+{} more lines", lines.len() - MAX))?;
        }
        let through = after.scenes.iter().find(|s| s.active).and_then(|s| s.camera.as_deref());
        if let (Some(new), Some(old)) = (new_cameras(&plan).first(), through) {
            if !new_cameras(&plan).contains(&old) {
                emit(&format!(
                    "the scene still looks through {old}; to change that: scene camera {}",
                    blendpeek::fmt::q(new)
                ))?;
            }
        }
        if before.file.blender != after.file.blender {
            let (old, new) = (&before.file.blender, &after.file.blender);
            emit(&format!("note: the file was from Blender {old} and is now from {new}"))?;
        }
        for w in new_warnings(&before, &after) {
            emit(&w)?;
        }
    }
    if let Some(p) = &m.render {
        let said = [&built.tone, &built.beyond].into_iter().filter(|s| !s.is_empty()).map(|s| format!("\n{s}"));
        emit(&format!("rendered {}{}", p.display(), said.collect::<String>()))?;
    }
    Ok(Ok(()))
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_known_to_the_shortcut_for_summary() {
        let known = |n: &str| assert!(SUBCOMMANDS.contains(&n), "blendpeek {n} would look for a file of that name");
        <Cli as clap::CommandFactory>::command().get_subcommands().for_each(|c| known(c.get_name()));
    }
}
