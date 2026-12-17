//! `blendpeek check`: problems an agent (or CI) should know about before
//! rendering, exporting or shipping a .blend file.

use serde::Serialize;

use crate::fmt::{q, vec3};
use crate::model::{DataDetail, Summary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub severity: Severity,
    /// The datablock concerned, e.g. `object:Cube`.
    pub subject: String,
    pub message: String,
}

fn issue(severity: Severity, subject: String, message: String) -> Issue {
    Issue { severity, subject, message }
}

/// Modifiers that do nothing without the datablock they point at.
fn required_target(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Boolean" => "operand object or collection",
        "Armature" => "armature object",
        "Lattice" => "lattice object",
        "Curve" => "curve object",
        "Shrinkwrap" => "target object",
        "SurfaceDeform" => "target object",
        "MeshDeform" => "cage object",
        "DataTransfer" => "source object",
        "Hook" => "hook object",
        "GeometryNodes" => "node group",
        "MeshSequenceCache" => "cache file",
        _ => return None,
    })
}

pub fn check(s: &Summary) -> Vec<Issue> {
    use Severity::*;
    let mut out = Vec::new();

    for w in &s.warnings {
        out.push(issue(Error, "file".into(), w.clone()));
    }
    for e in &s.external_files {
        if e.status == "missing" {
            let msg = if e.resolved.is_empty() || e.resolved == e.path {
                format!("file not found: {}", e.path)
            } else {
                format!("file not found: {} (looked at {})", e.path, e.resolved)
            };
            out.push(issue(Error, format!("{}:{}", e.kind, e.owner), msg));
        }
    }
    for im in &s.images {
        if im.status == "missing" && im.filepath.is_empty() && im.source == "file" {
            out.push(issue(Error, format!("image:{}", im.name), "image has no file path and is not packed".into()));
        }
    }

    for sc in &s.scenes {
        if sc.camera.is_none() {
            out.push(issue(Warning, format!("scene:{}", sc.name), "no active camera; rendering will fail".into()));
        }
        if sc.frames[1] < sc.frames[0] {
            out.push(issue(
                Warning,
                format!("scene:{}", sc.name),
                format!("frame end {} is before frame start {}", sc.frames[1], sc.frames[0]),
            ));
        }
    }

    for ob in &s.objects {
        let subject = format!("object:{}", ob.name);
        if ob.kind == "linked" {
            continue;
        }
        if ob.collections.is_empty() {
            out.push(issue(Info, subject.clone(), "not in any collection of any scene".into()));
        }
        if ob.scale.iter().any(|v| *v < 0.0) {
            out.push(issue(
                Warning,
                subject.clone(),
                format!("negative scale {}: normals are flipped until scale is applied", vec3(&ob.scale)),
            ));
        } else if ob.scale.contains(&0.0) {
            out.push(issue(Warning, subject.clone(), format!("zero scale {}", vec3(&ob.scale))));
        }
        let is_mesh = matches!(ob.detail, Some(DataDetail::Mesh(_)));
        if is_mesh && ob.scale.iter().any(|v| (*v - 1.0).abs() > 1e-4) && ob.scale.iter().all(|v| *v > 0.0) {
            let sensitive: Vec<&str> = ob
                .modifiers
                .iter()
                .filter(|m| matches!(m.kind.as_str(), "Bevel" | "Solidify" | "Wireframe" | "Weld" | "Remesh"))
                .map(|m| m.name.as_str())
                .collect();
            if !sensitive.is_empty() {
                out.push(issue(
                    Warning,
                    subject.clone(),
                    format!("unapplied scale {} distorts modifier(s) {}", vec3(&ob.scale), sensitive.join(", ")),
                ));
            }
        }
        for m in &ob.modifiers {
            if let Some(what) = required_target(&m.kind) {
                if m.uses.is_empty() {
                    out.push(issue(
                        Warning,
                        subject.clone(),
                        format!("modifier {} has no {what}; it does nothing", q(&m.name)),
                    ));
                }
            }
            if !m.viewport && !m.render {
                out.push(issue(
                    Info,
                    subject.clone(),
                    format!("modifier {} is disabled in viewport and render", q(&m.name)),
                ));
            } else if m.viewport != m.render {
                let which = if m.render { "render only" } else { "viewport only" };
                out.push(issue(Info, subject.clone(), format!("modifier {} is {which}", q(&m.name))));
            }
        }
        for c in &ob.constraints {
            if c.missing_target && !c.muted {
                out.push(issue(Warning, subject.clone(), format!("constraint {} has no target", q(&c.name))));
            }
        }
        if let Some(DataDetail::Mesh(m)) = &ob.detail {
            if ob.materials.iter().any(Option::is_none) && m.faces > 0 {
                out.push(issue(
                    Warning,
                    subject.clone(),
                    "has an empty material slot (renders with the default material)".into(),
                ));
            }
            if m.uv_maps.is_empty() && m.faces > 0 {
                let textured: Vec<&str> = ob
                    .materials
                    .iter()
                    .flatten()
                    .filter(|name| {
                        s.materials.iter().any(|mat| {
                            &&mat.name == name
                                && mat.nodes.as_ref().is_some_and(|t| {
                                    t.nodes.iter().any(|n| n.idname == "ShaderNodeTexImage" && n.uses.is_some())
                                })
                        })
                    })
                    .map(String::as_str)
                    .collect();
                if !textured.is_empty() {
                    out.push(issue(
                        Warning,
                        subject.clone(),
                        format!("no UV map, but material(s) {} use image textures", textured.join(", ")),
                    ));
                }
            }
        }
        let hidden_in_viewport = ob.flags.iter().any(|f| *f == "hidden" || *f == "hide_viewport");
        let renders = !ob.flags.contains(&"hide_render");
        if hidden_in_viewport
            && renders
            && matches!(
                ob.kind.as_str(),
                "mesh" | "curve" | "text" | "surface" | "metaball" | "volume" | "hair" | "pointcloud"
            )
        {
            out.push(issue(Info, subject.clone(), "hidden in the viewport but still renders".into()));
        }
    }

    for im in &s.images {
        if im.users == 0 && im.used_by.is_empty() && im.status != "viewer" {
            out.push(issue(Info, format!("image:{}", im.name), "has no users".into()));
        }
    }
    for lib in &s.libraries {
        if lib.status == "missing" && !lib.linked.is_empty() {
            out.push(issue(
                Error,
                format!("library:{}", lib.name),
                format!("{} linked datablock(s) cannot load", lib.linked.len()),
            ));
        }
    }

    out.sort_by_key(|i| i.severity);
    out
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// `warning object:Cube: ...`
pub fn line(i: &Issue) -> String {
    let tag = match i.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "note",
    };
    format!("{tag} {}: {}", i.subject, i.message)
}

pub fn render(issues: &[Issue], file: &str) -> String {
    let count = |sev: Severity| issues.iter().filter(|i| i.severity == sev).count();
    let (e, w, i) = (count(Severity::Error), count(Severity::Warning), count(Severity::Info));
    let mut o = format!("{file}: {}, {}, {}\n", plural(e, "error"), plural(w, "warning"), plural(i, "note"));
    for is in issues {
        o.push_str(&line(is));
        o.push('\n');
    }
    o
}
