//! Runs Blender in the background to turn a build plan into files.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use crate::scene::Problem;

const RUNTIME: &str = include_str!("build_runtime.py");
/// The scene language on one short page, for agents to read once.
pub const SYNTAX: &str = include_str!("syntax.txt");
/// What that page leaves out, with examples. It is a scene itself.
pub const MORE: &str = include_str!("more.txt");
/// How to make a picture that looks like a photo, and the words for it. It is a scene too.
pub const PHOTO: &str = include_str!("photo.txt");

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// What to make from a plan.
pub struct Job<'a> {
    pub plan: &'a Value,
    /// Python that `blendpeek run` was given. A text never has any.
    pub code: Option<&'a str>,
    /// The `.blend` that the plan changes; without it, a new one is made.
    pub file: Option<&'a Path>,
    /// Folder that image and font paths in the text are relative to.
    pub base: &'a Path,
    /// `.blend`, `.glb` or `.gltf` files to write.
    pub outputs: &'a [PathBuf],
    pub render: Option<&'a Path>,
    pub render_size: Option<[u32; 2]>,
    pub render_frame: Option<i32>,
    pub render_camera: Option<&'a str>,
    /// An object to look at from near.
    pub render_near: Option<&'a str>,
    pub compress: bool,
}

/// `/a/b.txt` even if the file doesn't exist yet. Blender gets full paths
/// because it resolves relative ones in its own way.
pub fn absolute(p: &Path) -> std::io::Result<PathBuf> {
    std::path::absolute(p)
}

/// Finds Blender: `--blender`, then `$BLENDER`, then `PATH`, then the usual install folders.
pub fn find_blender(given: Option<&Path>) -> Res<PathBuf> {
    if let Some(p) = given.map(Path::to_path_buf).or_else(|| std::env::var_os("BLENDER").map(PathBuf::from)) {
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("no Blender program at {}", p.display()).into());
    }
    let exe = if cfg!(windows) { "blender.exe" } else { "blender" };
    let on_path =
        std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(exe)).find(|f| f.is_file()));
    if let Some(p) = on_path {
        return Ok(p);
    }
    usual_places().into_iter().find(|p| p.is_file()).ok_or_else(|| {
        "can't find Blender, which 'build' needs; pass --blender PATH or set the BLENDER environment variable \
         (reading files works without it)"
            .into()
    })
}

fn usual_places() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        return vec!["/Applications/Blender.app/Contents/MacOS/Blender".into()];
    }
    if !cfg!(windows) {
        return vec!["/snap/bin/blender".into(), "/usr/local/bin/blender".into()];
    }
    // `Blender Foundation\Blender 5.3\blender.exe`; the newest version first.
    let mut found: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    for root in ["ProgramFiles", "ProgramW6432"].iter().filter_map(std::env::var_os) {
        let dirs = std::fs::read_dir(Path::new(&root).join("Blender Foundation"));
        for d in dirs.into_iter().flatten().flatten() {
            let name = d.file_name().to_string_lossy().into_owned();
            let version = name.trim_start_matches("Blender ").split('.').map(|n| n.parse().unwrap_or(0)).collect();
            found.push((version, d.path().join("blender.exe")));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, p)| p).collect()
}

/// A folder for the script and its input that is removed afterwards.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::io::Result<TempDir> {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!("blendpeek-{}-{t}", std::process::id()));
        std::fs::create_dir(&p)?;
        Ok(TempDir(p))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What came out, as far as it can be checked without a picture.
pub struct Built {
    /// Things that were read differently than written, with their lines.
    pub notes: Vec<Problem>,
    pub shapes: Vec<Shape>,
    /// What the code of `run` printed.
    pub said: Vec<String>,
    /// The exposure that was found for it, if the text doesn't say one.
    pub exposure: Option<f64>,
    /// How much lighter or darker the text wants it.
    pub exposure_by: f64,
    /// How dark a picture is, and how large what it is about.
    pub tone: String,
    /// What the picture doesn't show, or only in part.
    pub beyond: String,
    /// The light that was found to count as white, in kelvin, for `white auto`.
    pub white: Option<f64>,
}

/// A shape that was made, with all its copies.
pub struct Shape {
    pub names: Vec<String>,
    /// Where it is and whether it is whole.
    pub text: String,
    pub materials: Vec<String>,
}

impl Shape {
    pub fn line(&self) -> String {
        format!("{}: {}", crate::fmt::name_range(&self.names), self.text)
    }
}

/// `x -1..1, y -0.5..0.5, z 0..1; closed, 1 piece, 2 holes`, and of a plant `; 46 leaves`.
fn shape(s: &Value) -> Shape {
    // Of a small thing also tenths of a millimeter.
    let small = s["size"].as_array().into_iter().flatten().all(|v| v.as_f64().unwrap_or(1.0) < 0.1);
    let n = |v: &Value| crate::fmt::num_prec(v.as_f64().unwrap_or(0.0), if small { 4 } else { 3 });
    let list = |v: &Value| v.as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)).collect();
    let names: Vec<String> = list(&s["names"]);
    let spans: Vec<String> =
        (0..3).map(|i| format!("{} {}..{}", ["x", "y", "z"][i], n(&s["box"][0][i]), n(&s["box"][1][i]))).collect();
    let mut t = spans.join(", ");
    if names.len() > 1 {
        t = format!("{} of {}x{}x{} within {t}", names.len(), n(&s["size"][0]), n(&s["size"][1]), n(&s["size"][2]));
    }
    if let Some(pieces) = s["pieces"].as_u64() {
        let count = |n: u64, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        t.push_str(&match s["open_edges"].as_u64() {
            Some(0) => format!("; closed, {}", count(pieces, "piece")),
            n => format!("; NOT CLOSED ({}), {}", count(n.unwrap_or(0), "open edge"), count(pieces, "piece")),
        });
        for (key, word, end) in [("hollows", "hollow", "inside"), ("holes", "hole", "through")] {
            if let Some(n) = s[key].as_i64().filter(|n| *n > 0) {
                t.push_str(&format!(", {} {end}", count(n as u64, word)));
            }
        }
    }
    if let Some(n) = s["leaves"].as_u64().filter(|n| *n > 0) {
        t.push_str(&format!("; {n} leaves"));
    }
    Shape { names, text: t, materials: list(&s["mats"]) }
}

/// Builds the files. Problems only Blender can find (an unknown modifier
/// setting, a missing image) come back with their lines, and then no file is written.
pub fn run(blender: &Path, job: &Job<'_>) -> Res<Result<Built, Vec<Problem>>> {
    let dir = TempDir::new()?;
    let (script, input, output) = (dir.0.join("build.py"), dir.0.join("job.json"), dir.0.join("result.json"));
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let data = json!({
        "plan": job.plan,
        "code": job.code,
        "file": job.file.map(text),
        "base": text(job.base),
        "outputs": job.outputs.iter().map(|p| text(p)).collect::<Vec<_>>(),
        "render": job.render.map(text),
        "render_size": job.render_size,
        "render_frame": job.render_frame,
        "render_camera": job.render_camera,
        "render_near": job.render_near,
        "compress": job.compress,
    });
    std::fs::write(&input, serde_json::to_vec(&data)?)?;
    let tail = "\n\nif __name__ == \"__main__\":\n    import sys\n    import traceback\n\n    \
         source, target = sys.argv[-2:]\n    \
         try:\n        with open(source, encoding=\"utf-8\") as f:\n            result = run(json.load(f))\n    \
         except Exception:\n        result = {\"crash\": traceback.format_exc()}\n    \
         with open(target, \"w\", encoding=\"utf-8\") as f:\n        json.dump(result, f)\n";
    std::fs::write(&script, format!("{RUNTIME}{tail}"))?;
    let start = || {
        Command::new(blender)
            .args(["--background", "--factory-startup", "--python"])
            .arg(&script)
            .arg("--")
            .args([&input, &output])
            .output()
            .map_err(|e| format!("can't run {}: {e}", blender.display()))
    };
    let mut out = start()?;
    if !out.status.success() && !output.exists() {
        // It crashed. Several that start at once can break each other's shaders in the driver, so once more.
        out = start()?;
    }
    let result: Value = match std::fs::read(&output) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(_) => {
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            let tail: Vec<&str> = log.lines().rev().take(8).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return Err(format!("Blender stopped without a result ({}):\n{}", out.status, tail.join("\n")).into());
        }
    };
    if let Some(trace) = result["crash"].as_str() {
        return Err(format!("the build failed inside Blender:\n{}", trace.trim_end()).into());
    }
    let listed = |key: &str| {
        let mut v: Vec<Problem> = result[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| Problem {
                line: e["line"].as_u64().unwrap_or(0) as usize,
                msg: e["msg"].as_str().unwrap_or("unknown problem").to_string(),
            })
            .collect();
        v.sort_by_key(|p| p.line);
        v.dedup();
        v
    };
    let problems = listed("errors");
    if !problems.is_empty() {
        return Ok(Err(problems));
    }
    let shapes = result["shapes"].as_array().into_iter().flatten().map(shape).collect();
    Ok(Ok(Built {
        notes: listed("notes"),
        shapes,
        said: result["said"].as_array().into_iter().flatten().filter_map(|l| Some(l.as_str()?.to_string())).collect(),
        exposure: result["exposure"].as_f64(),
        exposure_by: result["exposure_by"].as_f64().unwrap_or(0.0),
        beyond: result["beyond"].as_str().unwrap_or_default().to_string(),
        tone: result["tone"].as_str().unwrap_or_default().to_string(),
        white: result["white"].as_f64(),
    }))
}

/// A Python script that builds the plan in an open Blender, for example through
/// an MCP server: `exec(open("scene.py").read())`.
pub fn script(plan: &Value, base: &Path) -> Res<String> {
    let lit = |s: &str| serde_json::to_string(s);
    Ok(format!(
        "{RUNTIME}\n\nrun_in_open_blender(json.loads({}), {})\n",
        lit(&serde_json::to_string(plan)?)?,
        lit(&base.to_string_lossy())?
    ))
}
