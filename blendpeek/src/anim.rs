//! Actions: F-curves from both layered actions (Blender 4.4+: layers ->
//! strips -> channel bags) and legacy actions (a flat `curves` list).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::bytes::Bytes;
use crate::fmt::num;
use crate::view::SRef;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ActionInfo {
    pub name: String,
    pub fcurves: usize,
    pub keys: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<[f64; 2]>,
    /// Animated channels, condensed: `location[0-2]`, `pose.bones(3).rotation_euler`.
    pub channels: Vec<String>,
    /// Slot identifiers of layered actions, e.g. `OBCube`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<String>,
    /// What the keys are, to see what is different in another file.
    #[serde(skip)]
    pub said: Vec<(String, String)>,
}

pub struct Curve {
    pub path: String,
    pub index: i64,
    pub keys: usize,
    pub range: Option<[f64; 2]>,
    /// Frames and values in a few words, like `1:0 120:360`.
    pub said: String,
    sum: f64,
}

/// A few keys as they are, many by their ends and their mean.
fn said(points: &[[f64; 2]], path: &str) -> String {
    let value = |v: f64| num(if path.ends_with("rotation_euler") { v.to_degrees() } else { v });
    let key = |p: &[f64; 2]| format!("{}:{}", num(p[0]), value(p[1]));
    match points {
        [] => String::new(),
        [first, .., last] if points.len() > 4 => {
            let mean = points.iter().map(|p| p[1]).sum::<f64>() / points.len() as f64;
            format!("{} .. {} ({} keys, mean {})", key(first), key(last), points.len(), value(mean))
        }
        _ => points.iter().map(key).collect::<Vec<_>>().join(" "),
    }
}

pub fn fcurve(fc: SRef<'_>) -> Curve {
    let keys = fc.int("totvert").unwrap_or(0).max(0) as usize;
    let path = fc.string("rna_path").unwrap_or_default();
    let mut range: Option<[f64; 2]> = None;
    let mut points = Vec::new();
    if let Some(first) = fc.deref("bezt") {
        let size = first.def().size;
        if let Some((_, vec_off)) = first.field("vec") {
            let bl = &fc.f.blocks[first.block];
            let raw = &fc.f.data[first.off..bl.start + bl.len];
            let b = Bytes::new(raw, fc.f.header.big_endian);
            // vec[3][3]: the key itself is vec[1] = (frame, value, 0)
            let key_off = vec_off - first.off + 12;
            for i in 0..keys.min(raw.len() / size.max(1)) {
                if let Some(frame) = b.f32(i * size + key_off) {
                    let fr = frame as f64;
                    points.push([fr, b.f32(i * size + key_off + 4).unwrap_or(0.0) as f64]);
                    range = Some(match range {
                        None => [fr, fr],
                        Some([a, b]) => [a.min(fr), b.max(fr)],
                    });
                }
            }
        }
    }
    let sum = points.iter().map(|p| p[0] + p[1]).sum();
    Curve { said: said(&points, &path), path, index: fc.int("array_index").unwrap_or(0), keys, range, sum }
}

/// All F-curves of an action, whatever its storage generation. Layered actions
/// are saved with a flat `curves` copy for older versions, so it only counts
/// when there are no layers.
pub fn action_curves<'a>(act: SRef<'a>) -> Vec<SRef<'a>> {
    let mut out: Vec<SRef<'a>> = Vec::new();
    let n = act.int("strip_keyframe_data_array_num").unwrap_or(0).max(0) as usize;
    for data in act.ptr_array("strip_keyframe_data_array", n).into_iter().flatten() {
        let nb = data.int("channelbag_array_num").unwrap_or(0).max(0) as usize;
        for bag in data.ptr_array("channelbag_array", nb).into_iter().flatten() {
            let nf = bag.int("fcurve_array_num").unwrap_or(0).max(0) as usize;
            out.extend(bag.ptr_array("fcurve_array", nf).into_iter().flatten());
        }
    }
    if out.is_empty() {
        out = act.list("curves");
    }
    out
}

/// Turns `pose.bones["Arm"].location` x3 bones into `pose.bones(3).location`.
pub fn condense(curves: &[Curve]) -> Vec<String> {
    let mut plain: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    let mut bone_props: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for c in curves {
        if let Some(rest) = c.path.strip_prefix("pose.bones[\"") {
            if let Some((bone, prop)) = rest.split_once("\"].") {
                bone_props.entry(prop.to_string()).or_default().insert(bone.to_string());
                continue;
            }
        }
        plain.entry(c.path.clone()).or_default().insert(c.index);
    }
    let mut out = Vec::new();
    for (path, idx) in plain {
        out.push(format!("{path}{}", index_range(&idx)));
    }
    for (prop, bones) in bone_props {
        if bones.len() <= 2 {
            let names: Vec<_> = bones.into_iter().collect();
            out.push(format!("pose.bones[{}].{prop}", names.join(",")));
        } else {
            out.push(format!("pose.bones({}).{prop}", bones.len()));
        }
    }
    out
}

fn index_range(idx: &BTreeSet<i64>) -> String {
    if idx.len() == 1 && idx.contains(&0) {
        return String::new();
    }
    let v: Vec<i64> = idx.iter().copied().collect();
    let contiguous = v.windows(2).all(|w| w[1] == w[0] + 1);
    if contiguous && v.len() > 1 {
        format!("[{}-{}]", v[0], v[v.len() - 1])
    } else {
        format!("[{}]", v.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(","))
    }
}

pub fn action_info(act: SRef<'_>) -> ActionInfo {
    let curves: Vec<Curve> = action_curves(act).into_iter().map(fcurve).collect();
    let keys = curves.iter().map(|c| c.keys).sum();
    let frames = curves.iter().filter_map(|c| c.range).fold(None, |acc: Option<[f64; 2]>, r| {
        Some(match acc {
            None => r,
            Some([a, b]) => [a.min(r[0]), b.max(r[1])],
        })
    });
    const MAX: usize = 24;
    let said = if curves.len() > MAX {
        vec![("sum of all keys".to_string(), num(curves.iter().map(|c| c.sum).sum()))]
    } else {
        curves
            .iter()
            .map(|c| (format!("{}{}", c.path, index_range(&BTreeSet::from([c.index]))), c.said.clone()))
            .collect()
    };
    let n = act.int("slot_array_num").unwrap_or(0).max(0) as usize;
    let slots =
        act.ptr_array("slot_array", n).into_iter().flatten().filter_map(|s| s.string("identifier|name")).collect();
    ActionInfo {
        name: act.id_name().unwrap_or_default(),
        fcurves: curves.len(),
        keys,
        frames,
        channels: condense(&curves),
        slots,
        users: Vec::new(),
        said,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(path: &str, index: i64) -> Curve {
        Curve { path: path.into(), index, keys: 2, range: None, said: String::new(), sum: 0.0 }
    }

    #[test]
    fn condensing() {
        let curves = vec![
            c("location", 0),
            c("location", 1),
            c("location", 2),
            c("hide_render", 0),
            c("pose.bones[\"A\"].rotation_quaternion", 0),
            c("pose.bones[\"B\"].rotation_quaternion", 1),
            c("pose.bones[\"C\"].rotation_quaternion", 2),
        ];
        assert_eq!(condense(&curves), vec!["hide_render", "location[0-2]", "pose.bones(3).rotation_quaternion"]);
    }
}
