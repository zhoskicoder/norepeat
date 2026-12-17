//! Mesh statistics across storage generations:
//! - Blender 5.x: `AttributeStorage` (named attributes with `AttrType`)
//! - Blender 3.5–4.x: `CustomData` layers with generic attributes
//! - older: `MVert` / `MPoly` arrays

use serde::Serialize;

use crate::bytes::Bytes;
use crate::view::SRef;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct MeshStats {
    pub verts: i64,
    pub edges: i64,
    pub faces: i64,
    pub corners: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tris: Option<i64>,
    #[serde(skip_serializing_if = "is_zero")]
    pub ngons: i64,
    /// Bounding box of the base mesh (before modifiers): min, max.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[[f64; 3]; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uv_maps: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub color_attributes: Vec<String>,
    /// Other user-visible attributes as `name (type, domain)`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shape_keys: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vertex_groups: Vec<String>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Built-in attribute names that every mesh may carry; not worth listing.
const BUILTIN: &[&str] = &[
    "position",
    "sharp_face",
    "sharp_edge",
    "material_index",
    "crease_vert",
    "crease_edge",
    "bevel_weight_vert",
    "bevel_weight_edge",
    "custom_normal",
    "uv_seam",
    "freestyle_edge",
    "freestyle_face",
];

struct Attr<'a> {
    name: String,
    kind: AttrKind,
    domain: &'static str,
    data: Option<&'a [u8]>,
}

#[derive(Clone, Copy, PartialEq)]
enum AttrKind {
    Bool,
    Int8,
    Int16x2,
    Int32,
    Int32x2,
    Float,
    Float2,
    Float3,
    Float4,
    Float4x4,
    ByteColor,
    FloatColor,
    Quaternion,
    String,
    Legacy,
}

impl AttrKind {
    /// The Python API identifier, lowercased (`attributes.new(name, "INT8", ...)`).
    fn label(self) -> &'static str {
        match self {
            AttrKind::Bool => "boolean",
            AttrKind::Int8 => "int8",
            AttrKind::Int16x2 => "int16_2d",
            AttrKind::Int32 => "int",
            AttrKind::Int32x2 => "int32_2d",
            AttrKind::Float => "float",
            AttrKind::Float2 => "float2",
            AttrKind::Float3 => "float_vector",
            AttrKind::Float4 => "float4",
            AttrKind::Float4x4 => "float4x4",
            AttrKind::ByteColor => "byte_color",
            AttrKind::FloatColor => "float_color",
            AttrKind::Quaternion => "quaternion",
            AttrKind::String => "string",
            AttrKind::Legacy => "legacy",
        }
    }
}

/// Blender 5 `bke::AttrType`.
fn attr_type(t: i64) -> AttrKind {
    match t {
        0 => AttrKind::Bool,
        1 => AttrKind::Int8,
        2 => AttrKind::Int16x2,
        3 => AttrKind::Int32,
        4 => AttrKind::Int32x2,
        5 => AttrKind::Float,
        6 => AttrKind::Float2,
        7 => AttrKind::Float3,
        8 => AttrKind::Float4x4,
        9 => AttrKind::ByteColor,
        10 => AttrKind::FloatColor,
        11 => AttrKind::Quaternion,
        12 => AttrKind::String,
        13 => AttrKind::Float4,
        _ => AttrKind::Legacy,
    }
}

/// Legacy `eCustomDataType` values of generic attribute layers.
fn cd_type(t: i64) -> Option<AttrKind> {
    Some(match t {
        10 => AttrKind::Float,
        11 => AttrKind::Int32,
        12 => AttrKind::String,
        16 => AttrKind::Float2, // CD_MLOOPUV (UV maps before 3.5)
        17 => AttrKind::ByteColor,
        20 => AttrKind::Float4x4,
        22 => AttrKind::Int16x2,
        24 => AttrKind::Float4,
        45 => AttrKind::Int8,
        46 => AttrKind::Int32x2,
        47 => AttrKind::FloatColor,
        48 => AttrKind::Float3,
        49 => AttrKind::Float2,
        50 => AttrKind::Bool,
        52 => AttrKind::Quaternion,
        _ => return None,
    })
}

fn domain_name(d: i64) -> &'static str {
    match d {
        0 => "point",
        1 => "edge",
        2 => "face",
        3 => "corner",
        4 => "curve",
        5 => "instance",
        6 => "layer",
        _ => "?",
    }
}

/// CustomData fields of a mesh and the attribute domain each one holds.
const MESH_LAYERS: &[(&str, &str)] = &[("vdata", "point"), ("edata", "edge"), ("pdata", "face"), ("ldata", "corner")];
const CURVES_LAYERS: &[(&str, &str)] = &[("point_data", "point"), ("curve_data", "curve")];
const POINTCLOUD_LAYERS: &[(&str, &str)] = &[("pdata", "point")];

/// Built-in attributes of curves and point clouds; not worth listing.
const CURVES_BUILTIN: &[&str] = &[
    "position",
    "radius",
    "tilt",
    "handle_left",
    "handle_right",
    "handle_type_left",
    "handle_type_right",
    "nurbs_weight",
    "nurbs_order",
    "knots_mode",
    "curve_type",
    "cyclic",
    "resolution",
    "normal_mode",
    "custom_normal",
    "surface_uv_coordinate",
];

fn attributes<'a>(me: SRef<'a>, layers: &[(&str, &'static str)]) -> Vec<Attr<'a>> {
    let mut out = Vec::new();
    // Blender 5.x
    let n = me.int("attribute_storage.dna_attributes_num").unwrap_or(0).max(0) as usize;
    if n > 0 {
        if let Some(storage) = me.sub("attribute_storage") {
            for a in storage.deref_array("dna_attributes", n) {
                let Some(name) = a.string("name") else { continue };
                // storage_type 0 = array (AttributeArray), 1 = single value
                let data = if a.int("storage_type").unwrap_or(0) == 0 {
                    a.deref("data").and_then(|arr| arr.raw("data"))
                } else {
                    None
                };
                out.push(Attr {
                    name,
                    kind: attr_type(a.int("data_type").unwrap_or(-1)),
                    domain: domain_name(a.int("domain").unwrap_or(-1)),
                    data,
                });
            }
            return out;
        }
    }
    // CustomData layers (2.8 – 4.x)
    for &(cd, domain) in layers {
        let Some(c) = me.sub(cd) else { continue };
        let total = c.int("totlayer").unwrap_or(0).max(0) as usize;
        for layer in c.deref_array("layers", total) {
            let Some(kind) = cd_type(layer.int("type").unwrap_or(-1)) else { continue };
            let name = layer.string("name").unwrap_or_default();
            out.push(Attr { name, kind, domain, data: layer.raw("data") });
        }
    }
    out
}

/// Custom attributes of hair curves (`geometry` of a `Curves`) or a point cloud,
/// as `name (type domain)`.
pub fn custom_attributes(owner: SRef<'_>, curves: bool) -> Vec<String> {
    let layers = if curves { CURVES_LAYERS } else { POINTCLOUD_LAYERS };
    attributes(owner, layers)
        .into_iter()
        .filter(|a| {
            !a.name.starts_with('.') && !CURVES_BUILTIN.contains(&a.name.as_str()) && a.kind != AttrKind::Legacy
        })
        .map(|a| format!("{} ({} {})", a.name, a.kind.label(), a.domain))
        .collect()
}

fn floats3(raw: &[u8], big_endian: bool, count: usize, stride: usize, offset: usize) -> Option<[[f64; 3]; 2]> {
    let b = Bytes::new(raw, big_endian);
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for i in 0..count {
        let base = i * stride + offset;
        let (Some(x), Some(y), Some(z)) = (b.f32(base), b.f32(base + 4), b.f32(base + 8)) else { break };
        for (k, v) in [x, y, z].into_iter().enumerate() {
            let v = v as f64;
            if v.is_finite() {
                lo[k] = lo[k].min(v);
                hi[k] = hi[k].max(v);
                any = true;
            }
        }
    }
    any.then_some([lo, hi])
}

fn face_sizes(me: SRef<'_>, faces: usize) -> Option<Vec<i64>> {
    let be = me.f.header.big_endian;
    if let Some(raw) = me.raw("poly_offset_indices|face_offset_indices") {
        let b = Bytes::new(raw, be);
        if raw.len() / 4 > faces {
            let offs: Vec<i64> = (0..=faces).filter_map(|i| b.i32(i * 4).map(i64::from)).collect();
            return Some(offs.windows(2).map(|w| w[1] - w[0]).collect());
        }
    }
    let polys = me.deref_array("mpoly", faces);
    if polys.len() == faces && faces > 0 {
        return polys.iter().map(|p| p.int("totloop")).collect();
    }
    None
}

pub fn mesh_stats(me: SRef<'_>) -> MeshStats {
    let verts = me.int("totvert|verts_num").unwrap_or(0);
    let faces = me.int("totpoly|faces_num|polys_num").unwrap_or(0);
    let mut s = MeshStats {
        verts,
        edges: me.int("totedge|edges_num").unwrap_or(0),
        faces,
        corners: me.int("totloop|corners_num|loops_num").unwrap_or(0),
        ..Default::default()
    };
    if let Some(sizes) = face_sizes(me, faces.max(0) as usize) {
        s.tris = Some(sizes.iter().map(|&n| (n - 2).max(0)).sum());
        s.ngons = sizes.iter().filter(|&&n| n > 4).count() as i64;
    } else if faces == 0 {
        s.tris = Some(0);
    }

    let be = me.f.header.big_endian;
    let attrs = attributes(me, MESH_LAYERS);
    if let Some(pos) = attrs.iter().find(|a| a.name == "position" && a.kind == AttrKind::Float3) {
        if let Some(raw) = pos.data {
            s.bbox = floats3(raw, be, verts.max(0) as usize, 12, 0);
        }
    } else {
        // Before 3.5 positions lived in MVert.co
        let mverts = me.deref_array("mvert", verts.max(0) as usize);
        if let Some(first) = mverts.first() {
            if let Some((_, co_off)) = first.field("co") {
                let size = first.def().size;
                let bl = &me.f.blocks[first.block];
                let raw = &me.f.data[first.off..bl.start + bl.len];
                s.bbox = floats3(raw, be, mverts.len(), size, co_off - first.off);
            }
        }
    }

    for a in &attrs {
        if a.name.starts_with('.') || BUILTIN.contains(&a.name.as_str()) {
            continue;
        }
        match (a.kind, a.domain) {
            (AttrKind::Float2, "corner") => s.uv_maps.push(a.name.clone()),
            (AttrKind::ByteColor | AttrKind::FloatColor, _) => s.color_attributes.push(a.name.clone()),
            (AttrKind::Legacy, _) => {}
            _ => s.attributes.push(format!("{} ({} {})", a.name, a.kind.label(), a.domain)),
        }
    }

    if let Some(key) = me.deref("key") {
        s.shape_keys = key.list("block").iter().filter_map(|k| k.string("name")).collect();
    }
    s.vertex_groups = me.list("vertex_group_names").iter().filter_map(|g| g.string("name")).collect();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bbox_from_floats() {
        let mut raw = Vec::new();
        for v in [[0.0f32, 1.0, 2.0], [-1.0, 3.0, 0.5]] {
            for x in v {
                raw.extend_from_slice(&x.to_le_bytes());
            }
        }
        let bb = floats3(&raw, false, 2, 12, 0).unwrap();
        assert_eq!(bb, [[-1.0, 1.0, 0.5], [0.0, 3.0, 2.0]]);
        assert!(floats3(&[], false, 2, 12, 0).is_none());
    }
}
