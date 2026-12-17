//! IDProperties: custom properties (`obj["health"] = 100`), add-on settings
//! (`scene.cycles.samples`) and geometry-node modifier inputs.

use serde_json::{Map, Value};

use crate::fmt::round6;
use crate::view::SRef;

const IDP_STRING: i64 = 0;
const IDP_INT: i64 = 1;
const IDP_FLOAT: i64 = 2;
const IDP_ARRAY: i64 = 5;
const IDP_GROUP: i64 = 6;
const IDP_ID: i64 = 7;
const IDP_DOUBLE: i64 = 8;
const IDP_IDPARRAY: i64 = 9;
const IDP_BOOLEAN: i64 = 10;

const MAX_DEPTH: usize = 8;
const MAX_ARRAY: usize = 64;

fn float(x: f64) -> Value {
    serde_json::Number::from_f64(round6(x)).map(Value::Number).unwrap_or(Value::Null)
}

/// Reads one IDProperty into a JSON value.
pub fn read(p: SRef<'_>) -> Value {
    read_depth(p, 0)
}

fn read_depth(p: SRef<'_>, depth: usize) -> Value {
    let f = p.f;
    let b = f.bytes();
    let ty = p.int("type").unwrap_or(-1);
    let len = p.int("len").unwrap_or(0).max(0) as usize;
    let val_off = p.field("data.val").map(|(_, off)| off);
    match ty {
        IDP_STRING => {
            let raw = p.raw("data.pointer").unwrap_or(&[]);
            let raw = &raw[..raw.len().min(len.max(1))];
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            Value::String(String::from_utf8_lossy(&raw[..end]).into_owned())
        }
        IDP_INT => Value::from(p.int("data.val").unwrap_or(0) as i32),
        IDP_FLOAT => float(f32::from_bits(p.int("data.val").unwrap_or(0) as u32) as f64),
        IDP_DOUBLE => float(val_off.and_then(|o| b.f64(o)).unwrap_or(0.0)),
        IDP_BOOLEAN => Value::Bool(p.int("data.val").unwrap_or(0) != 0),
        IDP_ARRAY => {
            let sub = p.int("subtype").unwrap_or(-1);
            let raw = p.raw("data.pointer").unwrap_or(&[]);
            let rb = crate::bytes::Bytes::new(raw, f.header.big_endian);
            let n = len.min(MAX_ARRAY);
            let items: Vec<Value> = match sub {
                IDP_INT => (0..n).filter_map(|i| rb.i32(i * 4)).map(Value::from).collect(),
                IDP_FLOAT => (0..n).filter_map(|i| rb.f32(i * 4)).map(|x| float(x as f64)).collect(),
                IDP_DOUBLE => (0..n).filter_map(|i| rb.f64(i * 8)).map(float).collect(),
                IDP_BOOLEAN => (0..n).filter_map(|i| rb.u8(i)).map(|x| Value::Bool(x != 0)).collect(),
                _ => Vec::new(),
            };
            let mut items = items;
            if len > MAX_ARRAY {
                items.push(Value::String(format!("... {} more", len - MAX_ARRAY)));
            }
            Value::Array(items)
        }
        IDP_GROUP if depth < MAX_DEPTH => {
            let mut m = Map::new();
            for child in p.list("data.group") {
                if let Some(name) = child.string("name") {
                    m.insert(name, read_depth(child, depth + 1));
                }
            }
            Value::Object(m)
        }
        IDP_ID => match p.deref("data.pointer").or_else(|| {
            let addr = p.ptr("data.pointer");
            f.id_map.get(&addr).and_then(|&bi| f.block_ref(bi))
        }) {
            Some(id) => id.id_name().map(Value::String).unwrap_or(Value::Null),
            None => Value::Null,
        },
        IDP_IDPARRAY if depth < MAX_DEPTH => {
            let items = p.deref_array("data.pointer", len.min(MAX_ARRAY));
            Value::Array(items.into_iter().map(|c| read_depth(c, depth + 1)).collect())
        }
        _ => Value::Null,
    }
}

/// Reads an IDProperty group pointer field (e.g. `id.properties`) as a map.
pub fn group(owner: SRef<'_>, path: &str) -> Map<String, Value> {
    match owner.deref(path).map(read) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Custom properties a user added (`obj["key"]`), excluding add-on groups.
pub fn user_props(id_owner: SRef<'_>) -> Map<String, Value> {
    let mut m = group(id_owner, "id.properties");
    // Before Blender 5.0, add-on settings lived in the same group as user
    // properties. Add-ons store theirs as groups (PointerProperty), which
    // the UI cannot create, so legacy files drop top-level groups.
    let legacy = id_owner.f.header.version < 500;
    m.retain(|k, v| !(k.starts_with('_') || (v.is_object() && (legacy || is_addon_group(k)))));
    prune_empty(&mut m);
    m
}

/// Removes groups that are empty, or become empty once their own empty groups are gone.
fn prune_empty(m: &mut Map<String, Value>) {
    m.retain(|_, v| match v {
        Value::Object(inner) => {
            prune_empty(inner);
            !inner.is_empty()
        }
        _ => true,
    });
}

fn is_addon_group(key: &str) -> bool {
    matches!(
        key,
        "cycles"
            | "cycles_curves"
            | "cycles_visibility"
            | "eevee"
            | "ant_landscape"
            | "rigify_parameters"
            | "rigify_layers"
    )
}

/// Add-on settings: `system_properties` (Blender 5+) or legacy `properties`.
pub fn system_props(id_owner: SRef<'_>) -> Map<String, Value> {
    let mut m = group(id_owner, "id.system_properties");
    if m.is_empty() {
        m = group(id_owner, "id.properties");
    }
    m
}

/// Compact `k=v` text for a JSON value.
pub fn short(v: &Value) -> String {
    match v {
        Value::String(s) => format!("{s:?}"),
        Value::Number(n) => n.as_f64().map(crate::fmt::num).unwrap_or_else(|| n.to_string()),
        Value::Array(a) => format!("[{}]", a.iter().map(short).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            format!("{{{}}}", o.iter().map(|(k, v)| format!("{k}={}", short(v))).collect::<Vec<_>>().join(", "))
        }
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".into(),
    }
}
