# Builds a scene from a blendpeek plan (JSON) inside Blender.
# The plan is plain data: nothing in it is ever executed.
import difflib
import json
import math
import os
import re

import bmesh
import bpy
import numpy
from mathutils import Euler, Matrix, Vector


class Fail(Exception):
    pass


ERRORS = []


class at_line:
    """Collects a problem with its line instead of stopping at the first one."""

    def __init__(self, line):
        self.line = line

    def __enter__(self):
        return self

    def __exit__(self, kind, exc, tb):
        if exc is None or not isinstance(exc, Exception):
            return False
        msg = str(exc) if isinstance(exc, Fail) else "%s: %s" % (kind.__name__, exc)
        ERRORS.append({"line": self.line, "msg": " ".join(msg.split())})
        return True


def norm(s):
    return re.sub(r"[^a-z0-9]", "", str(s).lower())


def suggest(word, options):
    options = [str(o) for o in options]
    close = difflib.get_close_matches(str(word).lower(), [o.lower() for o in options], 3, 0.5)
    near = [o for o in options if o.lower() in close]
    return "; did you mean %s?" % " or ".join(near) if near else "; use one of: " + ", ".join(options[:40])


# ------------------------------------------------------------ properties


def plain(v):
    """Plan value -> Python value. Words become str, colors tuples, degrees radians."""
    if isinstance(v, dict):
        if "word" in v:
            return v["word"]
        if "color" in v:
            return tuple(v["color"])
        return math.radians(v["deg"])
    if isinstance(v, list):
        return [plain(x) for x in v]
    return v


def is_word(v):
    return isinstance(v, dict) and "word" in v


def has_deg(v):
    return isinstance(v, dict) and "deg" in v or isinstance(v, list) and any(has_deg(x) for x in v)


def find_enum(prop, word):
    for e in prop.enum_items:
        if norm(word) in (norm(e.identifier), norm(e.name)):
            return e.identifier
    return None


POINTER_SETS = {
    "Object": "objects", "Collection": "collections", "Material": "materials", "Image": "images",
    "Texture": "textures", "NodeTree": "node_groups", "Mesh": "meshes", "Curve": "curves",
}


def coerce(prop, v, owner=""):
    """Converts a plan value to what an RNA property takes. Angles are in degrees."""
    name = prop.identifier
    if prop.type == "ENUM":
        words = [plain(x) for x in (v if isinstance(v, list) else [v])]
        ids = []
        for w in words:
            e = find_enum(prop, w)
            if e is None:
                raise Fail("%s has no option '%s'%s" % (name, w, suggest(w, [i.identifier for i in prop.enum_items])))
            ids.append(e)
        return set(ids) if prop.is_enum_flag else ids[0]
    if prop.type == "POINTER":
        group = POINTER_SETS.get(prop.fixed_type.identifier)
        data = getattr(bpy.data, group).get(str(plain(v))) if group else None
        if data is None:
            raise Fail("%s: no %s named '%s'" % (name, prop.fixed_type.identifier.lower(), plain(v)))
        return data
    if prop.type == "STRING":
        return str(plain(v))
    size = prop.array_length if prop.is_array else 0
    if prop.type == "BOOLEAN":
        if size and is_word(v) and set(norm(v["word"])) <= set("xyz"):
            return [a in norm(v["word"]) for a in "xyz"[:size]]  # axis XY
        x = plain(v)
        if size:
            return [bool(b) for b in x] if isinstance(x, list) else [bool(x)] * size
        return bool(x)
    if prop.type in ("INT", "FLOAT"):
        x = plain(v)
        if isinstance(x, (str, bool)):
            raise Fail("%s needs a number, not '%s'" % (name, x))
        if prop.unit == "ROTATION" and not has_deg(v):
            x = [math.radians(a) for a in x] if isinstance(x, (list, tuple)) else math.radians(x)
        if prop.type == "INT":
            x = [int(round(a)) for a in x] if isinstance(x, (list, tuple)) else int(round(x))
        if size:
            x = list(x) if isinstance(x, (list, tuple)) else [x] * size
            if size == 4 and len(x) == 3:
                x.append(1.0)
            if size == 3 and len(x) == 4:
                x = x[:3]
            if len(x) != size:
                raise Fail("%s needs %d numbers, not %d" % (name, size, len(x)))
        elif isinstance(x, (list, tuple)):
            raise Fail("%s needs one number, not %d" % (name, len(x)))
        return x
    raise Fail("%s can't be set from text" % name)


def props_of(owner):
    base = {p.identifier for p in bpy.types.Modifier.bl_rna.properties}
    base |= {p.identifier for p in bpy.types.Constraint.bl_rna.properties} - {"influence", "owner_space", "target_space"}
    if isinstance(owner, bpy.types.Node):
        base = {p.identifier for p in bpy.types.Node.bl_rna.properties}
    return [p for p in owner.bl_rna.properties if p.identifier not in base and not p.is_readonly]


def find_prop(owner, word, aliases=None):
    props = props_of(owner)
    if not any(p.identifier == word for p in props):
        word = (aliases or {}).get(norm(word), word)
    n = norm(word)
    for test in (
        lambda p: norm(p.identifier) == n or norm(p.name) == n,
        lambda p: norm(p.identifier) == "use" + n,
        lambda p: norm(p.identifier).endswith(n) or norm(p.identifier).startswith(n),
    ):
        hits = [p for p in props if test(p)]
        if len(hits) == 1 or hits and norm(hits[0].identifier) == n:
            return hits[0]
    return None


def set_prop(owner, word, v, aliases=None):
    p = find_prop(owner, word, aliases)
    if p is None:
        raise Fail("%s has no setting '%s'%s" % (owner.bl_rna.name, word, suggest(word, [q.identifier for q in props_of(owner)])))
    setattr(owner, p.identifier, coerce(p, v))
    return p.identifier


def set_path(ob, path, v):
    """`data.clip_end`, `display_type`: any property reachable from the object."""
    owner, _, last = path.rpartition(".")
    # `set lens=50` means the camera's lens: what the object doesn't have is looked up in its data.
    first = path.split(".")[0]
    target = ob.data if ob.data and first not in ob.bl_rna.properties and first in ob.data.bl_rna.properties else ob
    for part in filter(None, owner.split(".")):
        if part.startswith("_") or not hasattr(target, "bl_rna") or part not in target.bl_rna.properties:
            raise Fail("no property '%s' in %s" % (part, path))
        target = getattr(target, part)
    p = target.bl_rna.properties.get(last)
    if p is None or p.is_readonly:
        raise Fail("%s has no setting '%s'%s" % (target.bl_rna.name, last, suggest(last, [q.identifier for q in target.bl_rna.properties if not q.is_readonly])))
    setattr(target, last, coerce(p, v))


# ------------------------------------------------------------ modifiers, constraints

MOD_TYPES = {"subdivision": "SUBSURF", "subsurf": "SUBSURF", "geometrynodes": "NODES", "multires": "MULTIRES"}
CON_TYPES = {"ik": "IK", "transformation": "TRANSFORM"}
MOD_ALIASES = {
    "ARRAY": {"offset": "constant_offset_displace", "relative": "relative_offset_displace", "object": "offset_object"},
    "BEVEL": {"angle": "angle_limit", "limit": "limit_method"},
    "MIRROR": {"axis": "use_axis", "bisect": "use_bisect_axis", "object": "mirror_object", "clip": "use_clip"},
    "SUBSURF": {"render": "render_levels"},
    "MULTIRES": {"sculpt": "sculpt_levels", "render": "render_levels"},
    "WELD": {"distance": "merge_threshold"},
    "SIMPLE_DEFORM": {"axis": "deform_axis"},
    "DECIMATE": {"ratio": "ratio"},
    "REMESH": {"voxel": "voxel_size"},
}


def enum_type(cls, aliases, word):
    items = cls.bl_rna.properties["type"].enum_items
    if norm(word) in aliases:
        return aliases[norm(word)]
    exact = [e.identifier for e in items if norm(e.identifier) == norm(word)]
    named = [e.identifier for e in items if norm(e.name) == norm(word) and not e.identifier.startswith("GREASE")]
    return (exact + named + [None])[0]


def set_ref(owner, arg, preferred=None):
    """`-> Name`: fills the first empty reference that can hold it."""
    for p in props_of(owner):
        if p.type != "POINTER" or getattr(owner, p.identifier) is not None:
            continue
        group = POINTER_SETS.get(p.fixed_type.identifier)
        kinds = {"objects": "object", "collections": "collection", "node_groups": "nodegroup", "materials": "material", "images": "image"}
        if group is None or arg["kind"] not in ("", kinds.get(group)):
            continue
        data = getattr(bpy.data, group).get(arg["ref"])
        if data is not None:
            if group == "collections" and hasattr(owner, "operand_type"):
                owner.operand_type = "COLLECTION"
            setattr(owner, p.identifier, data)
            return data
    raise Fail("%s can't refer to '%s'" % (owner.bl_rna.name, arg["ref"]))


def apply_args(owner, args, aliases):
    """`width 0.1`, `segments=3`, `difference`, `clamp`, `axis X`, `-> Name`."""
    done = set()
    # References first: a Geometry Nodes input needs the node group.
    for a in args:
        if "ref" in a:
            ob = owner
            if ":" in a["ref"] and a["ref"] not in bpy.data.objects:  # Rig:Bone
                name, bone = a["ref"].split(":", 1)
                set_ref(ob, {"ref": name, "kind": "object"})
                owner.subtarget = bone
            else:
                set_ref(ob, a)
    for a in args:
        if "ref" in a:
            continue
        if "key" in a:
            if isinstance(owner, bpy.types.NodesModifier) and set_group_input(owner, a["key"], a["value"]):
                continue
            done.add(set_prop(owner, a["key"], a["value"], aliases))
            continue
        words = a["words"]
        text = " ".join(str(plain(w)) for w in words) if all(is_word(w) for w in words) else None
        if text in ("render only", "viewport only", "off"):
            owner.show_viewport = text == "viewport only"
            owner.show_render = text == "render only"
            continue
        if text == "muted":
            owner.mute = True
            continue
        if text is not None:
            # A bare option: an enum value or a yes/no setting.
            hits = [(p, find_enum(p, text)) for p in props_of(owner) if p.type == "ENUM" and p.identifier not in done]
            hits = [(p, e) for p, e in hits if e is not None]
            if hits:
                p, e = hits[0]
                setattr(owner, p.identifier, {e} if p.is_enum_flag else e)
                done.add(p.identifier)
                continue
            p = find_prop(owner, text, aliases)
            if p is not None and p.type == "BOOLEAN" and not p.is_array:
                setattr(owner, p.identifier, True)
                done.add(p.identifier)
                continue
            if len(words) < 2:
                known = [q.identifier for q in props_of(owner)]
                known += [e.identifier.lower() for q in props_of(owner) if q.type == "ENUM" for e in q.enum_items]
                raise Fail("%s has no setting or option '%s'%s" % (owner.bl_rna.name, text, suggest(text, known)))
        n = 0
        while n < len(words) - 1 and is_word(words[n]):
            n += 1
        if n == 0:
            raise Fail("'%s' has no name; write e.g. 'width 0.1'" % plain(words[0]))
        rest = words[n:]
        key = " ".join(w["word"] for w in words[:n])
        value = rest[0] if len(rest) == 1 else rest
        if isinstance(owner, bpy.types.NodesModifier) and set_group_input(owner, key, value):
            continue
        done.add(set_prop(owner, key, value, aliases))
    return done


def set_group_input(mod, name, v):
    tree = mod.node_group
    if tree is None:
        raise Fail("the modifier has no node group; add '-> nodegroup:Name'")
    for item in tree.interface.items_tree:
        if item.item_type == "SOCKET" and item.in_out == "INPUT" and norm(item.name) == norm(name):
            x = plain(v)
            kind = item.bl_socket_idname
            if "Int" in kind:
                x = int(x)
            elif "Bool" in kind:
                x = bool(x)
            elif "Float" in kind:
                x = float(x)
            elif "Color" in kind:
                x = list(x) + [1.0] * (4 - len(x))
            else:
                for word, group in (("Object", "objects"), ("Collection", "collections"), ("Material", "materials"), ("Image", "images")):
                    if word in kind:
                        x = getattr(bpy.data, group).get(str(x))
                        if x is None:
                            raise Fail("%s: no %s named '%s'" % (name, word.lower(), plain(v)))
            if hasattr(mod, "properties") and hasattr(mod.properties, "inputs"):  # Blender 5.3+
                getattr(mod.properties.inputs, item.identifier).value = x
            else:
                mod[item.identifier] = x
            return True
    return False


def add_modifier(ob, spec):
    kind, args, name = enum_type(bpy.types.Modifier, MOD_TYPES, spec["type"]), list(spec["args"]), None
    if kind is None and args and len(args[0].get("words", [])) == 1 and is_word(args[0]["words"][0]):
        # `MyBevel(Bevel, width 0.1)`: the summary's way to show a custom name.
        kind, name = enum_type(bpy.types.Modifier, MOD_TYPES, args[0]["words"][0]["word"]), spec["type"]
        args = args[1:]
    if kind is None:
        options = [e.name for e in bpy.types.Modifier.bl_rna.properties["type"].enum_items if not e.identifier.startswith("GREASE")]
        raise Fail("unknown modifier '%s'%s" % (spec["type"], suggest(spec["type"], options)))
    mod = ob.modifiers.new(name or spec["type"], kind)
    if mod is None:
        raise Fail("a %s can't have a %s modifier" % (ob.type.lower(), spec["type"]))
    if kind == "NODES" and args and "words" in args[0] and mod.node_group is None:
        # `GeometryNodes(Scatter, Density=20)`
        name = " ".join(str(plain(w)) for w in args[0]["words"])
        if name in bpy.data.node_groups:
            mod.node_group = bpy.data.node_groups[name]
            args = args[1:]
        elif not any("ref" in a for a in args):
            raise Fail("no node group named '%s'%s" % (name, suggest(name, [g.name for g in bpy.data.node_groups])))
    done = apply_args(mod, args, MOD_ALIASES.get(kind, {}))
    if kind == "SUBSURF" and "render_levels" not in done:
        mod.render_levels = mod.levels
    if kind == "ARRAY":
        if "constant_offset_displace" in done:
            mod.use_constant_offset = True
            mod.use_relative_offset = "relative_offset_displace" in done
        if mod.offset_object is not None:
            mod.use_object_offset = True
            mod.use_relative_offset = "relative_offset_displace" in done
    if kind == "BOOLEAN":
        # A cutter that renders hides the hole it makes.
        cutters = [mod.object] if mod.object else list(mod.collection.objects) if mod.collection else []
        if not cutters:
            raise Fail("Boolean needs the object to use: Boolean(difference, -> Cutter)")
        for c in cutters:
            c.hide_render = True
            c.display_type = "WIRE"
    if kind == "NODES" and mod.node_group is None:
        raise Fail("GeometryNodes needs a node group: GeometryNodes(Name, Input=value)")


def add_constraint(ob, spec):
    kind = enum_type(bpy.types.Constraint, CON_TYPES, spec["type"])
    if kind is None:
        options = [e.name for e in bpy.types.Constraint.bl_rna.properties["type"].enum_items]
        raise Fail("unknown constraint '%s'%s" % (spec["type"], suggest(spec["type"], options)))
    con = ob.constraints.new(kind)
    apply_args(con, spec["args"], {})


# ------------------------------------------------------------ images and nodes


def load_image(name):
    name = str(name)
    im = bpy.data.images.get(name) or bpy.data.images.get(os.path.basename(name))
    if im is not None:
        return im
    path = name[2:] if name.startswith("//") else name
    path = os.path.normpath(os.path.join(BASE, os.path.expanduser(path)))
    if not os.path.isfile(path):
        raise Fail("image file not found: %s" % path)
    return bpy.data.images.load(path, check_existing=True)


NODE_PREFIXES = {
    "ShaderNodeTree": ["ShaderNode", "Node"],
    "GeometryNodeTree": ["GeometryNode", "FunctionNode", "ShaderNode", "Node"],
}


def node_classes(tree):
    out = {}
    for name in dir(bpy.types):
        for prefix in NODE_PREFIXES[tree.bl_idname]:
            if name.startswith(prefix) and len(name) > len(prefix):
                cls = getattr(bpy.types, name)
                if issubclass(cls, bpy.types.Node):
                    out.setdefault(name[len(prefix):], (name, cls.bl_rna.name))
                break
    return out


def new_node(tree, kind):
    if kind == "Group":
        return tree.nodes.new(tree.bl_idname.replace("Tree", "Group"))
    classes = node_classes(tree)
    if kind in classes:
        return tree.nodes.new(classes[kind][0])
    for short, (idname, label) in classes.items():
        if norm(kind) in (norm(short), norm(idname), norm(label)):
            return tree.nodes.new(idname)
    raise Fail("unknown node type '%s'%s" % (kind, suggest(kind, classes)))


def find_socket(sockets, key, index, node, what):
    """By name or identifier; `[i]` is the position in the node's socket list."""
    if index is not None:
        if index < len(sockets) and (not key or norm(sockets[index].name) == norm(key)):
            return sockets[index]
        same = [s for s in sockets if s.enabled and norm(s.name) == norm(key)]
        if index < len(same):
            return same[index]
    live = [s for s in sockets if s.enabled]
    if not key:
        if live:
            return live[0]
        raise Fail("%s has no %s" % (node.name, what))
    for match in (
        lambda s: s.name == key,
        lambda s: norm(s.name) == norm(key),
        lambda s: norm(s.identifier) == norm(key),
    ):
        hits = [s for s in live if match(s)]
        if hits:
            return hits[0]
    # `Factor` and `Fac` name the same socket in different Blender versions.
    if norm(key) in ("fac", "factor"):
        hits = [s for s in live if norm(s.name) in ("fac", "factor")]
        if hits:
            return hits[0]
    names = [s.name for s in live if s.name]
    raise Fail("%s has no %s '%s'%s" % (node.name, what, key, suggest(key, dict.fromkeys(names)) if names else ""))


def set_socket(sock, v):
    if not hasattr(sock, "default_value"):
        raise Fail("'%s' can only be linked, not set" % sock.name)
    x = plain(v)
    kind = sock.bl_rna.properties["default_value"]
    if kind.type == "POINTER":
        if kind.fixed_type.identifier == "Image":
            sock.default_value = load_image(x)
        else:
            sock.default_value = coerce(kind, v)
        return
    if kind.type == "ENUM":
        items = [e.identifier for e in kind.enum_items]
        for e in kind.enum_items:
            if norm(x) in (norm(e.identifier), norm(e.name)):
                sock.default_value = e.identifier
                return
        if items:
            raise Fail("'%s' has no option '%s'%s" % (sock.name, x, suggest(x, items)))
        sock.default_value = str(x)
        return
    if kind.type == "STRING":
        sock.default_value = str(x)
        return
    if isinstance(x, str):
        raise Fail("'%s' needs a number, not '%s'" % (sock.name, x))
    current = sock.default_value
    if hasattr(current, "__len__"):
        n = len(current)
        x = [x] * n if not isinstance(x, (list, tuple)) else list(x)
        if n == 4 and len(x) == 3:
            x.append(1.0)
        x = x[:3] if n == 3 and len(x) == 4 else x
        x += [0.0] * (n - len(x)) if kind.subtype != "COLOR" and len(x) == 2 else []
        if len(x) != n:
            raise Fail("'%s' needs %d numbers, not %d" % (sock.name, n, len(x)))
        sock.default_value = x
    elif isinstance(x, (list, tuple)):
        raise Fail("'%s' needs one number, not %d" % (sock.name, len(x)))
    else:
        sock.default_value = type(current)(x)


NODE_ALIASES = {"clamp": "use_clamp", "uv": "uv_map"}


def set_stops(ramp, stops):
    if len(stops) > 32:
        raise Fail("a color ramp has at most 32 stops")
    # Start from one stop: adding keeps them sorted, and a ramp can't be empty.
    while len(ramp.elements) > 1:
        ramp.elements.remove(ramp.elements[-1])
    for k, (at, color) in enumerate(stops):
        e = ramp.elements.new(at) if k else ramp.elements[0]
        e.position = at
        e.color = color


def node_settings(node, settings):
    """`(MULTIPLY clamp)`: each word is an option of the first setting that has it."""
    done = set()
    i = 0
    while i < len(settings):
        s = settings[i]
        i += 1
        if "stops" in s:
            if not hasattr(node, "color_ramp"):
                raise Fail("%s has no color stops" % node.name)
            set_stops(node.color_ramp, s["stops"])
            continue
        if "key" in s:
            done.add(set_prop(node, s["key"], s["value"], NODE_ALIASES))
            continue
        w = s["word"]
        if not is_word(w):
            # `Attribute("Col")`, `UVMap(uv "UVMap")`
            for name in ("attribute_name", "layer_name", "uv_map"):
                if hasattr(node, name):
                    setattr(node, name, str(plain(w)))
                    break
            else:
                raise Fail("%s: what is '%s'? Write setting=value" % (node.name, plain(w)))
            continue
        word = w["word"]
        ramp = getattr(node, "color_ramp", None)
        if ramp is not None:
            for name in ("interpolation", "color_mode"):
                options = [e.identifier for e in ramp.bl_rna.properties[name].enum_items]
                if word.upper() in options:
                    setattr(ramp, name, word.upper())
                    break
            else:
                raise Fail("%s has no option '%s'; use stops 0:#000 1:#fff, EASE, CONSTANT, ..." % (node.name, word))
            continue
        hits = []
        for p in props_of(node):
            if p.type == "ENUM" and p.identifier not in done:
                # Some nodes list options only for the current type.
                try:
                    items = {norm(e.identifier): e.identifier for e in p.enum_items_static or p.enum_items}
                except Exception:
                    items = {norm(e.identifier): e.identifier for e in p.enum_items}
                if norm(word) in items:
                    hits.append((p.identifier, items[norm(word)]))
        for name, e in hits:
            try:
                setattr(node, name, e)
            except TypeError:
                continue
            done.add(name)
            break
        else:
            nxt = settings[i]["word"] if i < len(settings) and "word" in settings[i] else None
            if word == "uv" and nxt is not None:
                continue
            if word == "clamp" and is_word(nxt) and nxt["word"] == "result":
                node.clamp_result = True
                i += 1
                continue
            p = find_prop(node, word, NODE_ALIASES)
            if p is None or p.type != "BOOLEAN":
                options = [e.identifier for q in props_of(node) if q.type == "ENUM" for e in q.enum_items]
                raise Fail("%s has no option '%s'%s" % (node.name, word, suggest(word, options) if options else ""))
            setattr(node, p.identifier, True)
            done.add(p.identifier)
    return done


# Nodes that work on one chosen type: the setting, and the inputs it is about
# (None: all except the one that picks). Left out, it follows what goes in.
TYPED = {
    "GeometryNodeSwitch": ("input_type", ("false", "true")),
    "GeometryNodeMenuSwitch": ("data_type", None),
    "GeometryNodeIndexSwitch": ("data_type", None),
    "GeometryNodeStoreNamedAttribute": ("data_type", ("value",)),
    "GeometryNodeSampleIndex": ("data_type", ("value",)),
    "GeometryNodeSampleNearestSurface": ("data_type", ("value",)),
    "GeometryNodeSampleCurve": ("data_type", ("value",)),
    "GeometryNodeAttributeStatistic": ("data_type", ("attribute",)),
    "GeometryNodeAccumulateField": ("data_type", ("value",)),
    "GeometryNodeFieldAtIndex": ("data_type", ("value",)),
    "GeometryNodeFieldOnDomain": ("data_type", ("value",)),
    "GeometryNodeBlurAttribute": ("data_type", ("value",)),
    "FunctionNodeRandomValue": ("data_type", ("min", "max")),
    "FunctionNodeCompare": ("data_type", ("a", "b")),
    "ShaderNodeMix": ("data_type", ("a", "b")),
    "ShaderNodeMapRange": ("data_type", ("vector",)),
}
TYPE_NAMES = {
    "VALUE": ["FLOAT"], "VECTOR": ["VECTOR", "FLOAT_VECTOR"], "RGBA": ["RGBA", "FLOAT_COLOR"],
    "ROTATION": ["ROTATION", "QUATERNION"], "MATRIX": ["MATRIX", "FLOAT4X4"],
}


def value_type(v):
    """The socket type a written value asks for; None for plain numbers."""
    if isinstance(v, dict) and "color" in v:
        return "RGBA"
    if isinstance(v, list) and len(v) == 3:
        return "VECTOR"
    if isinstance(v, bool):
        return "BOOLEAN"
    return "STRING" if isinstance(v, str) else None


def follow_types(node, spec, chosen, made):
    """Sets a node's type, and adds the sockets it lets you add, from its inputs."""

    def type_of(i):
        if "from" not in i:
            return value_type(i["value"])
        src = made.get(i["from"])
        return find_socket(src.outputs, i["socket"], i["socket_index"], src, "output").type if src else None

    if node.bl_idname in TYPED:
        prop, keys = TYPED[node.bl_idname]
        skip = ("menu", "index")
        about = [i for i in spec["inputs"] if (norm(i["key"]) in keys if keys else norm(i["key"]) not in skip)]
        # The type that can hold them all: a vector before a number, a number before a yes/no.
        rank = {"BOOLEAN": 1, "INT": 2, "VALUE": 3}
        types = sorted((t for t in map(type_of, about) if t), key=lambda t: -rank.get(t, 4))
        if not types and any("value" in i for i in about):
            types = ["VALUE"]
        if types and prop not in chosen:
            have = [e.identifier for e in node.bl_rna.properties[prop].enum_items]
            for t in TYPE_NAMES.get(types[0], [types[0]]):
                if t in have:
                    try:
                        setattr(node, prop, t)
                    except TypeError:
                        continue
                    break
    names = [i["key"] for i in spec["inputs"]]
    if hasattr(node, "pair_with_output") and node.paired_output is None:
        # Zones: `Repeat Input.001` belongs to `Repeat Output.001`, or else to the first free one.
        ends = [n for n in node.id_data.nodes if n.bl_idname == node.bl_idname.replace("Input", "Output")]
        taken = [n.paired_output for n in node.id_data.nodes if n.bl_idname == node.bl_idname and n.paired_output]
        ends = [n for n in ends if n not in taken]
        ends.sort(key=lambda n: norm(n.name) != norm(node.name.replace("Input", "Output")))
        if not ends:
            raise Fail("%s needs a matching output node" % node.name)
        node.pair_with_output(ends[0])
    zone = getattr(node, "paired_output", None) or node
    items = getattr(zone, "repeat_items", None) or getattr(zone, "state_items", None)
    if items is not None:
        own = ("iterations", "skip")
        for i in spec["inputs"]:
            if norm(i["key"]) not in own and i["key"] not in {x.name for x in items}:
                t = type_of(i) or "VALUE"
                items.new({"VALUE": "FLOAT"}.get(t, t), i["key"])
    if node.bl_idname == "GeometryNodeMenuSwitch":
        items = [n for n in names if norm(n) != "menu"] + [n for n in spec["used"] if norm(n) not in ("output", "")]
        if not set(items) <= {e.name for e in node.enum_items}:
            node.enum_items.clear()
            for n in dict.fromkeys(items):
                node.enum_items.new(n)
    elif node.bl_idname == "GeometryNodeIndexSwitch":
        top = max([int(n) for n in names if n.isdigit()] + [1])
        while len(node.index_switch_items) <= top:
            node.index_switch_items.new()
    elif node.bl_idname == "GeometryNodeCaptureAttribute":
        for i in spec["inputs"]:
            if norm(i["key"]) not in ("geometry", "selection"):
                t = type_of(i) or "VALUE"
                node.capture_items.new({"VALUE": "FLOAT"}.get(t, t), i["key"])
    for side, keys in (("inputs", names), ("outputs", spec["used"])):
        for key in filter(None, keys):
            reveal(node, side, key, chosen)


def reveal(node, side, key, chosen):
    """Some sockets only exist in one mode of a node (`Length` in Sample Curve):
    naming one is enough to pick the mode."""

    def live():
        n = norm(key)
        return any(s.enabled and n in (norm(s.name), norm(s.identifier)) for s in getattr(node, side))

    if node.bl_idname.endswith(("NodeGroup", "GroupInput", "GroupOutput")) or norm(key) in ("fac", "factor") or live():
        return
    for p in props_of(node):
        if p.type != "ENUM" or p.is_enum_flag or p.identifier in chosen:
            continue
        before = getattr(node, p.identifier)
        for e in p.enum_items:
            try:
                setattr(node, p.identifier, e.identifier)
            except TypeError:
                continue
            if live():
                return
        setattr(node, p.identifier, before)


def sources_first(specs):
    """Nodes in the order data flows, so types can follow links."""
    by_name = {s["name"]: s for s in specs}
    out, state = [], {}
    for root in specs:
        stack = [(root, False)]
        while stack:
            s, ready = stack.pop()
            if ready:
                out.append(s)
            elif s["name"] not in state:
                state[s["name"]] = True
                stack.append((s, True))
                stack += [(by_name[i["from"]], False) for i in s["inputs"] if i.get("from") in by_name]
    return out


def is_setting(node, key):
    """Whether `key` is an option of the node and not one of its sockets."""
    n = norm(key)
    if any(n in (norm(s.name), norm(s.identifier)) for s in node.inputs):
        return False
    return any(n in (norm(p.identifier), norm(p.name)) for p in props_of(node))


def fill_tree(tree, specs, output):
    """Adds the nodes of one tree. `output` is the node type everything ends in."""
    tree.nodes.clear()
    made, sources, chosen = {}, [], {}
    for s in specs:
        s["used"] = [i["socket"] for t in specs for i in t["inputs"] if i.get("from") == s["name"]]
    for s in specs:
        with at_line(s["line"]):
            node = new_node(tree, s["type"])
            node.name = s["name"]
            made[s["name"]] = node
            if s["label"]:
                node.label = s["label"]
            node.mute = s["muted"]
            if s["uses"] is not None:
                if hasattr(node, "node_tree"):
                    node.node_tree = bpy.data.node_groups.get(s["uses"])
                    if node.node_tree is None:
                        raise Fail("no node group named '%s'%s" % (s["uses"], suggest(s["uses"], [g.name for g in bpy.data.node_groups])))
                elif hasattr(node, "image"):
                    node.image = load_image(s["uses"])
                else:
                    raise Fail("%s can't use '%s'" % (s["type"], s["uses"]))
            # `VectorMath | operation=LENGTH` means the same as `VectorMath(LENGTH)`.
            moved = [i for i in s["inputs"] if "value" in i and is_setting(node, i["key"])]
            s["inputs"] = [i for i in s["inputs"] if i not in moved]
            chosen[s["name"]] = node_settings(node, s["settings"] + moved)
            if s["active"] and hasattr(node, "is_active_output"):
                node.is_active_output = True
    if any(i.get("from") == "Group Input" for s in specs for i in s["inputs"]) and "Group Input" not in made:
        made["Group Input"] = tree.nodes.new("NodeGroupInput")
    for s in sources_first(specs):
        node = made.get(s["name"])
        if node is None:
            continue
        with at_line(s["line"]):
            follow_types(node, s, chosen.get(s["name"], ()), made)
        for i in s["inputs"]:
            with at_line(s["line"]):
                sock = find_socket(node.inputs, i["key"], i["index"], node, "input")
                if "from" in i:
                    src = made.get(i["from"])
                    if src is None:
                        continue  # its own line already has an error
                    out = find_socket(src.outputs, i["socket"], i["socket_index"], src, "output")
                    link = tree.links.new(out, sock)
                    if not link.is_valid:
                        raise Fail("%s.%s can't go into %s.%s" % (src.name, out.name, node.name, sock.name))
                    link.is_muted = i["muted"]
                    sources.append(src)
                else:
                    set_socket(sock, i["value"])
    # The last node feeds the output when no output node is written.
    if output and not any(n.bl_idname == output for n in tree.nodes) and made:
        loose = [made[s["name"]] for s in specs if s["name"] in made and made[s["name"]] not in sources]
        want = "SHADER" if output != "NodeGroupOutput" else "GEOMETRY"
        for node in reversed(loose):
            outs = [o for o in node.outputs if o.enabled and o.type == want]
            if outs:
                end = tree.nodes.new(output)
                ins = [x for x in end.inputs if x.type == want]
                if ins:
                    tree.links.new(outs[0], ins[0])
                    made[end.name] = end
                break
        else:
            if not ERRORS:
                raise Fail("nothing feeds the output; end with a node that has a %s output" % want.lower())
    arrange(tree)


def arrange(tree):
    """Columns from right to left, so the graph is readable when opened."""
    depth = {n: 0 for n in tree.nodes}
    for _ in range(len(depth)):
        moved = False
        for l in tree.links:
            if l.is_valid and depth[l.from_node] < depth[l.to_node] + 1 <= len(depth):
                depth[l.from_node] = depth[l.to_node] + 1
                moved = True
        if not moved:
            break
    rows = {}
    for n, d in depth.items():
        y = rows.get(d, 0)
        n.location = (-240 * d, -y)
        rows[d] = y + 90 + 22 * (len(n.inputs) + len(n.outputs))


# ------------------------------------------------------------ materials and world

MATERIAL_ALIASES = {
    "color": "Base Color", "rough": "Roughness", "metal": "Metallic", "emission": "Emission Color",
    "transmission": "Transmission Weight", "coat": "Coat Weight", "sheen": "Sheen Weight",
    "subsurface": "Subsurface Weight", "specular": "Specular IOR Level",
}


def ensure_nodes(owner):
    if not owner.node_tree:
        owner.use_nodes = True


GLOWING = set()  # materials written as `emission #fff 5`


def make_material(spec):
    mat = bpy.data.materials.new(spec["name"])
    ensure_nodes(mat)
    tree = mat.node_tree
    if spec["nodes"]:
        if spec["inputs"]:
            raise Fail("give a material either settings or nodes, not both")
        fill_tree(tree, spec["nodes"], "ShaderNodeOutputMaterial")
        return
    bsdf = next(n for n in tree.nodes if n.bl_idname == "ShaderNodeBsdfPrincipled")
    for key, vals in spec["inputs"]:
        if norm(key) in ("image", "texture"):
            tex = tree.nodes.new("ShaderNodeTexImage")
            tex.image = load_image(plain(vals[0]))
            tex.location = (-300, 200)
            tree.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
            continue
        if not vals:
            raise Fail("'%s' needs a value" % key)
        sock = find_socket(bsdf.inputs, MATERIAL_ALIASES.get(norm(key), key), None, bsdf, "input")
        set_socket(sock, vals[0])
        if sock.name == "Emission Color":  # `emission #fff 5`
            bsdf.inputs["Emission Strength"].default_value = plain(vals[1]) if len(vals) > 1 else 1.0
            GLOWING.add(mat.name)
        if sock.name == "Base Color":
            mat.diffuse_color = list(sock.default_value)
        if sock.name in ("Metallic", "Roughness"):
            setattr(mat, sock.name.lower(), sock.default_value)


def quick_material(name, color):
    mat = bpy.data.materials.get(name)
    if mat is None:
        make_material({"name": name, "nodes": None, "inputs": [["color", [{"color": color}]]]})
        mat = bpy.data.materials[name]
    return mat


def make_world(scene, spec):
    world = bpy.data.worlds.new(spec["name"])
    scene.world = world
    ensure_nodes(world)
    if spec["nodes"]:
        fill_tree(world.node_tree, spec["nodes"], "ShaderNodeOutputWorld")
        return
    bg = next(n for n in world.node_tree.nodes if n.bl_idname == "ShaderNodeBackground")
    for key, vals in spec["inputs"]:
        if not vals:
            raise Fail("'%s' needs a value" % key)
        k = norm(key)
        if k == "color":
            set_socket(bg.inputs["Color"], vals[0])
            world.color = list(bg.inputs["Color"].default_value)[:3]
        elif k == "strength":
            set_socket(bg.inputs["Strength"], vals[0])
        elif k in ("image", "environmentimage", "hdri"):
            env = world.node_tree.nodes.new("ShaderNodeTexEnvironment")
            env.image = load_image(plain(vals[0]))
            env.location = (-300, 0)
            world.node_tree.links.new(env.outputs["Color"], bg.inputs["Color"])
        else:
            raise Fail("the world has no setting '%s'; use color, strength, image or nodes" % key)


MENU_DEFAULTS = []


def make_interface(tree, items, in_out, parent=None):
    for it in items:
        if "panel" in it:
            panel = tree.interface.new_panel(it["panel"])
            make_interface(tree, it["items"], in_out, panel)
            continue
        # `VectorTranslation` is a Vector with a subtype.
        kind = {"boolean": "Bool", "integer": "Int", "value": "Float"}.get(it["type"].lower(), it["type"])
        known = ["Geometry", "Float", "Int", "Bool", "Vector", "Color", "String", "Material", "Object", "Collection",
                 "Image", "Rotation", "Matrix", "Menu", "Shader", "Texture", "Bundle", "Closure", "Font"]
        base = next((k for k in known if kind.lower().startswith(k.lower())), None)
        if base is None:
            raise Fail("unknown socket type '%s'%s" % (it["type"], suggest(it["type"], known)))
        # `Merge{toggle:Bool=true, ...}`: the switch in the panel's header, named like the panel.
        toggle = parent is not None and it["name"] == "toggle" and base == "Bool"
        name = parent.name if toggle else it["name"]
        sock = tree.interface.new_socket(name, in_out=in_out, socket_type="NodeSocket" + base, parent=parent)
        if toggle and hasattr(sock, "is_panel_toggle"):
            sock.is_panel_toggle = True
        sub = kind[len(base):]
        if sub[-2:] in ("2D", "4D") and hasattr(sock, "dimensions"):
            sock.dimensions = int(sub[-2])
            sub = sub[:-2]
        if sub and hasattr(sock, "subtype"):
            try:
                sock.subtype = sub if sub.isupper() else re.sub(r"(?<!^)(?=[A-Z])", "_", sub).upper()
            except TypeError:
                pass  # a subtype this Blender doesn't have; the base type still works
        if it["default"] is not None and base == "Menu":
            MENU_DEFAULTS.append((sock, it["default"]))  # its options come from a node
        elif it["default"] is not None and hasattr(sock, "default_value"):
            set_socket(sock, it["default"])


# ------------------------------------------------------------ geometry


def box_fit(me, size, flat=()):
    """Scales the mesh itself to the given size, so the object's scale stays 1."""
    if not size or not me.vertices:
        return
    lo = [min(v.co[i] for v in me.vertices) for i in range(3)]
    hi = [max(v.co[i] for v in me.vertices) for i in range(3)]
    dims = [h - l for l, h in zip(lo, hi)]
    if len(size) == 1:
        k = size[0] / (max(dims) or 1)
        factor = [k, k, k]
    else:
        size = list(size) + [0] * (3 - len(size))
        factor = [s / d if d > 1e-9 else 1 for s, d in zip(size, dims)]
    for v in me.vertices:
        v.co = [c * f for c, f in zip(v.co, factor)]


def revolve(points, sides):
    """(r, z) profile around Z. Radius 0 closes into a single vertex."""
    verts, faces, rings = [], [], []
    for r, z in points:
        if abs(r) < 1e-9:
            rings.append([len(verts)] * sides)
            verts.append((0, 0, z))
            continue
        rings.append(list(range(len(verts), len(verts) + sides)))
        for i in range(sides):
            a = math.tau * i / sides
            verts.append((r * math.cos(a), r * math.sin(a), z))
    for a, b in zip(rings, rings[1:]):
        for i in range(sides):
            j = (i + 1) % sides
            f = list(dict.fromkeys([a[i], a[j], b[j], b[i]]))
            if len(f) > 2:
                faces.append(f)
    return verts, faces


def torus(major, minor, sides, around):
    verts, faces = [], []
    for i in range(sides):
        a = math.tau * i / sides
        for j in range(around):
            b = math.tau * j / around
            r = major + minor * math.cos(b)
            verts.append((r * math.cos(a), r * math.sin(a), minor * math.sin(b)))
            faces.append([i * around + j, ((i + 1) % sides) * around + j,
                          ((i + 1) % sides) * around + (j + 1) % around, i * around + (j + 1) % around])
    return verts, faces


def prism(points, height, axis):
    """A flat outline pushed along an axis, centered on it."""
    n, h = len(points), height / 2
    place = {"z": lambda a, b, c: (a, b, c), "y": lambda a, b, c: (a, c, b), "x": lambda a, b, c: (c, a, b)}[axis]
    verts = [place(a, b, c) for c in (-h, h) for a, b in points]
    faces = [list(range(n)), list(range(n, 2 * n))] + [[i, (i + 1) % n, n + (i + 1) % n, n + i] for i in range(n)]
    return verts, faces


def make_mesh(spec):
    kind, d = spec["kind"], spec["data"]
    sides = [int(s) for s in d.get("sides", [])]
    side = sides[0] if sides else 32
    me = bpy.data.meshes.new(spec["name"])
    bm = bmesh.new()
    bm.loops.layers.uv.new("UVMap")
    identity = Matrix()
    raw = None
    if kind == "cube":
        bmesh.ops.create_cube(bm, size=2, matrix=identity, calc_uvs=True)
    elif kind in ("plane", "grid"):
        x, y = (sides + sides)[:2] if sides else (1, 1) if kind == "plane" else (10, 10)
        bmesh.ops.create_grid(bm, x_segments=x, y_segments=y, size=1, matrix=identity, calc_uvs=True)
    elif kind == "circle":
        bmesh.ops.create_circle(bm, cap_ends=True, segments=max(side, 3), radius=1, matrix=identity, calc_uvs=True)
    elif kind == "sphere":
        rings = sides[1] if len(sides) > 1 else max(side // 2, 3)
        bmesh.ops.create_uvsphere(bm, u_segments=max(side, 3), v_segments=rings, radius=1, matrix=identity, calc_uvs=True)
    elif kind == "icosphere":
        if sides and side > 6:
            raise Fail("icosphere sides is the subdivision level, 1 to 6")
        bmesh.ops.create_icosphere(bm, subdivisions=sides[0] if sides else 2, radius=1, matrix=identity, calc_uvs=True)
    elif kind in ("cylinder", "cone"):
        top = d.get("top", 1 if kind == "cylinder" else 0)
        bmesh.ops.create_cone(bm, cap_ends=True, segments=max(side, 3), radius1=1, radius2=top, depth=2, matrix=identity, calc_uvs=True)
    elif kind == "monkey":
        bmesh.ops.create_monkey(bm, matrix=identity, calc_uvs=True)
    elif kind == "torus":
        # `hole` is the hole's width as a share of the whole.
        hole = min(max(d.get("hole", 0.6), 0), 0.99)
        minor = (1 - hole) / 2
        raw = torus(1 - minor, minor, max(side, 3), sides[1] if len(sides) > 1 else max(side // 2, 3))
    elif kind == "lathe":
        raw = revolve(d["points"], max(side, 3))
    elif kind == "prism":
        if len(d["points"]) < 3:
            raise Fail("prism needs at least 3 points")
        raw = prism(d["points"], d.get("height", 1), d.get("axis", "z"))
    elif kind == "mesh":
        if "verts" not in d:
            raise Fail("mesh needs verts [(x, y, z), ...] and faces [(0, 1, 2), ...]")
        raw = d["verts"], d.get("faces", [])
    if raw:
        vs = [bm.verts.new(v) for v in raw[0]]
        for f in raw[1]:
            try:
                bm.faces.new([vs[i] for i in f])
            except ValueError:
                raise Fail("face %s is used twice or repeats a vertex" % (tuple(f),))
        if kind != "mesh" or len(raw[1]) > 1:
            bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
        box_uv(bm)
    bm.to_mesh(me)
    bm.free()
    size = d.get("size")
    if size and kind == "torus" and len(size) == 2:
        size = [size[0], size[0], size[1]]
    if size and kind in ("cylinder", "cone") and len(size) == 2:
        size = [size[0], size[0], size[1]]  # width x height
    box_fit(me, size)
    if kind == "torus" and size and len(size) == 3:
        me.update()
    return me


def box_uv(bm):
    """Simple UVs for shapes Blender has none for: projected along each face's main axis."""
    uv = bm.loops.layers.uv.verify()
    bm.normal_update()
    for f in bm.faces:
        n = [abs(c) for c in f.normal]
        a, b = {0: (1, 2), 1: (0, 2), 2: (0, 1)}[n.index(max(n))]
        for l in f.loops:
            l[uv].uv = (l.vert.co[a], l.vert.co[b])


def make_data(spec):
    """The datablock of an object and its type-specific settings."""
    kind, d, name = spec["kind"], spec["data"], spec["name"]
    size = d.get("size")
    if kind == "empty":
        return None
    if kind == "camera":
        cam = bpy.data.cameras.new(name)
        cam.lens = d.get("lens", 50)
        if "ortho" in d:
            cam.type, cam.ortho_scale = "ORTHO", d["ortho"]
        if "clip" in d:
            cam.clip_start, cam.clip_end = d["clip"]
        return cam
    if kind == "light":
        light = bpy.data.lights.new(name, d["light"].upper())
        light.energy = d.get("strength", 3 if d["light"] == "sun" else 100)
        light.color = d.get("color", [1, 1, 1])[:3]
        if "cone" in d or "blend" in d:
            if d["light"] != "spot":
                raise Fail("only a spot light has cone and blend")
            light.spot_size = math.radians(d.get("cone", 45))
            light.spot_blend = d.get("blend", light.spot_blend)
        if size:
            if d["light"] == "area":
                light.size = size[0]
                if len(size) > 1:
                    light.shape, light.size_y = "RECTANGLE", size[1]
            elif d["light"] == "sun":
                light.angle = math.radians(size[0])
            else:
                light.shadow_soft_size = size[0]
        return light
    if kind == "text":
        txt = bpy.data.curves.new(name, "FONT")
        txt.body = d["body"]
        txt.size = size[0] if size else 1
        txt.extrude = d.get("extrude", 0)
        txt.bevel_depth = d.get("bevel", 0)
        txt.align_x = find_enum(txt.bl_rna.properties["align_x"], d.get("align", "CENTER")) or "CENTER"
        txt.align_y = "CENTER"
        if "font" in d:
            path = os.path.join(BASE, d["font"])
            if not os.path.isfile(path):
                raise Fail("font file not found: %s" % path)
            txt.font = bpy.data.fonts.load(path)
        return txt
    if kind == "tube":
        cu = bpy.data.curves.new(name, "CURVE")
        cu.dimensions = "3D"
        cu.bevel_depth = d.get("radius", 0.05)
        cu.use_fill_caps = True
        pts = d["points"]
        if len(pts) < 2:
            raise Fail("tube needs at least 2 points")
        if "sides" in d:
            cu.bevel_resolution = max(int(d["sides"][0]) // 4 - 1, 0)
        sp = cu.splines.new("BEZIER")
        sp.bezier_points.add(len(pts) - 1)
        for p, co in zip(sp.bezier_points, pts):
            p.co = co
            p.handle_left_type = p.handle_right_type = "AUTO" if spec.get("smooth") else "VECTOR"
        sp.use_cyclic_u = d.get("closed", False)
        return cu
    me = make_mesh(spec)
    if "smooth" in spec:
        me.shade_smooth()
        if spec["smooth"] < 180:
            me.set_sharp_from_angle(angle=math.radians(spec["smooth"]))
    return me


# ------------------------------------------------------------ objects


def set_transform(ob, c):
    ob.location = c["at"]
    ob.rotation_euler = [math.radians(a) for a in c["rot"]]
    ob.scale = c["scale"]


def world_bottom(ob, deps):
    ev = ob.evaluated_get(deps)
    if ob.type in ("EMPTY", "CAMERA", "LIGHT"):
        return ob.matrix_world.translation.z
    if ob.type == "MESH" and len(ev.data.vertices):
        # The real lowest point: a rotated bounding box reaches lower than what is in it.
        co = numpy.empty(len(ev.data.vertices) * 3, dtype=numpy.float32)
        ev.data.vertices.foreach_get("co", co)
        x, y, z, w = ob.matrix_world[2]
        return float((co.reshape(-1, 3) @ numpy.array((x, y, z))).min() + w)
    return min((ob.matrix_world @ Vector(c)).z for c in ev.bound_box)


def drop_on(ob, target, deps):
    """Moves an object up or down so it rests on a height or on another object."""
    if isinstance(target, (int, float)):
        top = target
    else:
        t = bpy.data.objects[target]
        ev = t.evaluated_get(deps)
        box = [t.matrix_world @ Vector(c) for c in ev.bound_box]
        top = max(v.z for v in box)
        if t.type == "MESH":
            # Straight down onto the surface, so it works on terrain too.
            inv = t.matrix_world.inverted()
            start = Vector((ob.matrix_world.translation.x, ob.matrix_world.translation.y, top + 1))
            hit, co, _, _ = ev.ray_cast(inv @ start, (inv.to_3x3() @ Vector((0, 0, -1))).normalized())
            if hit:
                top = (t.matrix_world @ co).z
    # `at` z on top of that is extra height.
    ob.location.z += top + ob.location.z - world_bottom(ob, deps)


def aim_at(ob, target):
    if isinstance(target, str):
        target = bpy.data.objects[target].matrix_world.translation
    direction = Vector(target) - ob.matrix_world.translation
    if direction.length < 1e-6:
        raise Fail("it is already at the point it aims at")
    rot = direction.to_track_quat("-Z", "Y")
    if ob.parent:
        rot = ob.parent.matrix_world.to_quaternion().inverted() @ rot
    ob.rotation_euler = rot.to_euler()


def fcurves_of(id_data):
    ad = id_data.animation_data
    act = ad.action
    if hasattr(act, "fcurves"):  # before Blender 5
        return act.fcurves
    return act.layers[0].strips[0].channelbag(ad.action_slot).fcurves


def animate(ob, channels):
    names = {"at": "location", "rot": "rotation_euler", "scale": "scale"}
    for ch in channels:
        path = names.get(ch["path"], ch["path"])
        head, _, last = path.rpartition(".")
        owner = ob.path_resolve(head) if head else ob
        prop = owner.bl_rna.properties.get(last)
        if prop is None:
            raise Fail("no property '%s' to animate" % ch["path"])
        root = owner.id_data
        where = owner.path_from_id(last) if owner != root else last
        for frame, v in ch["keys"]:
            setattr(owner, last, coerce(prop, v))
            owner.keyframe_insert(last, frame=frame)
        for fc in fcurves_of(root):
            if fc.data_path != where:
                continue
            if ch["interp"]:
                for k in fc.keyframe_points:
                    k.interpolation = ch["interp"]
            if ch["loop"]:
                fc.modifiers.new("CYCLES")
            fc.update()


def build_objects(scene, specs, colls):
    made = []
    datas = {}

    def add(spec, get_data):
        coll = colls[spec["collection"]] if spec["collection"] is not None else scene.collection
        data = get_data()
        for c in spec["copies"]:
            ob = bpy.data.objects.new(c["name"], data)
            coll.objects.link(ob)
            set_transform(ob, c)
            made.append((spec, c, ob))

    for spec in (s for s in specs if s["kind"] != "copy"):
        with at_line(spec["line"]):
            add(spec, lambda: make_data(spec))
    for spec in (s for s in specs if s["kind"] == "copy"):
        with at_line(spec["line"]):
            src = bpy.data.objects.get(spec["data"]["of"])
            if src is None:
                raise Fail("can't copy '%s'; it is a copy itself or failed to build" % spec["data"]["of"])
            add(spec, lambda: src.data)

    first = {}
    for spec, c, ob in made:
        first.setdefault(spec["name"], (spec, ob))
        if c["parent"]:
            ob.parent = bpy.data.objects.get(c["parent"])
    for spec, c, ob in made:
        with at_line(spec["line"]):
            d = spec["data"]
            if spec["kind"] == "empty":
                ob.empty_display_size = d.get("size", [1])[0]
                if "display" in d:
                    ob.empty_display_type = d["display"].upper()
                if "instancing" in d:
                    ob.instance_type = "COLLECTION"
                    ob.instance_collection = bpy.data.collections[d["instancing"]]
            if "dof" in d:
                ob.data.dof.use_dof = True
                ob.data.dof.focus_object = bpy.data.objects[d["dof"][0]]
                ob.data.dof.aperture_fstop = d["dof"][1]
            src = first.get(d["of"], (spec,))[0] if spec["kind"] == "copy" else spec
            if ob.data is not None and hasattr(ob.data, "materials") and spec["kind"] != "copy" and not datas.get(ob.data.name_full):
                datas[ob.data.name_full] = True
                for m in spec.get("mats", []):
                    mat = quick_material(m["name"], m["color"]) if "color" in m else bpy.data.materials.get(m["name"])
                    ob.data.materials.append(mat)
            elif spec["kind"] == "copy" and "mats" in spec:
                # A copy shares its mesh, so its own materials go on the object.
                for i, m in enumerate(spec["mats"][: len(ob.material_slots)]):
                    ob.material_slots[i].link = "OBJECT"
                    ob.material_slots[i].material = (
                        quick_material(m["name"], m["color"]) if "color" in m else bpy.data.materials.get(m["name"]))
                if len(spec["mats"]) > len(ob.material_slots):
                    raise Fail("'%s' has %d material slots, so a copy can't have more" % (d["of"], len(ob.material_slots)))
            # Flames and lamps usually have a light inside, which their own surface would block.
            slots = getattr(ob, "material_slots", ())
            if len(slots) and all(s.material and s.material.name in GLOWING for s in slots):
                ob.visible_shadow = False
            # A copy looks like the original, modifiers included.
            for m in src.get("mods", []) + (spec.get("mods", []) if src is not spec else []):
                add_modifier(ob, m)
            for m in spec.get("constraints", []):
                add_constraint(ob, m)
            for k, v in spec.get("props", {}).items():
                x = plain(v)
                if isinstance(x, float) and x.is_integer():
                    x = int(x)
                ob[k] = list(x) if isinstance(x, tuple) else x
            for k, v in spec.get("set", {}).items():
                set_path(ob, k, v)
    return made


def settle(made):
    """Placement that depends on other objects: `on`, then `aim`."""
    layer = bpy.context.view_layer
    layer.update()
    todo = [(s, ob) for s, _, ob in made if "on" in s]
    waiting = {s["name"] for s, _ in todo}
    while todo:
        ready = [(s, ob) for s, ob in todo if s["on"] not in waiting]
        if not ready:
            ERRORS.append({"line": todo[0][0]["line"], "msg": "'on' goes in a circle"})
            return
        deps = bpy.context.evaluated_depsgraph_get()
        for s, ob in ready:
            with at_line(s["line"]):
                drop_on(ob, s["on"], deps)
        layer.update()
        todo = [t for t in todo if t not in ready]
        waiting = {s["name"] for s, _ in todo}
    for s, _, ob in made:
        if "aim" in s:
            with at_line(s["line"]):
                aim_at(ob, s["aim"])
    layer.update()


def set_flags(made):
    for s, _, ob in made:
        with at_line(s["line"]):
            if s.get("hide_render"):
                ob.hide_render = True
            if s.get("hide_viewport"):
                ob.hide_viewport = True
            if s.get("hide_select"):
                ob.hide_select = True
            if s.get("hidden"):
                ob.hide_render = True
                ob.hide_set(True)


def layer_collection(root, name):
    for c in root.children:
        hit = c if c.collection.name == name else layer_collection(c, name)
        if hit:
            return hit
    return None


def make_scene(scene, spec, made):
    spec = spec or {}
    if "name" in spec:
        scene.name = spec["name"]
    if "frames" in spec:
        scene.frame_start, scene.frame_end = spec["frames"]
    else:
        last = [k[0] for s, _, _ in made for ch in s.get("keys", []) for k in ch["keys"]]
        if last:
            scene.frame_start, scene.frame_end = 1, int(max(last))
    r = scene.render
    if "fps" in spec:
        fps = spec["fps"]
        r.fps = max(int(round(fps)), 1)
        r.fps_base = r.fps / fps if fps else 1
    if "resolution" in spec:
        r.resolution_x, r.resolution_y = (int(x) for x in spec["resolution"])
    if "engine" in spec:
        engines = [e.identifier for e in bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items]
        eevee = "BLENDER_EEVEE_NEXT" if "BLENDER_EEVEE_NEXT" in engines else "BLENDER_EEVEE"
        r.engine = {"EEVEE": eevee, "Cycles": "CYCLES", "Workbench": "BLENDER_WORKBENCH"}[spec["engine"]]
    if "samples" in spec:
        if r.engine == "CYCLES":
            scene.cycles.samples = int(spec["samples"])
        else:
            scene.eevee.taa_render_samples = int(spec["samples"])
    if "exposure" in spec:
        scene.view_settings.exposure = spec["exposure"]
    for key, attr in (("view", "view_transform"), ("look", "look")):
        if key in spec:
            setattr(scene.view_settings, attr, spec[key])
    if spec.get("transparent"):
        r.film_transparent = True
    if "units" in spec:
        scene.unit_settings.system = spec["units"].upper()
    if "unit_scale" in spec:
        scene.unit_settings.scale_length = spec["unit_scale"]
    cams = [ob for _, _, ob in made if ob.type == "CAMERA"]
    if "camera" in spec:
        scene.camera = bpy.data.objects.get(spec["camera"])
    elif cams:
        scene.camera = cams[0]


def build(plan, scene):
    for spec in plan["node_groups"]:
        with at_line(spec["line"]):
            tree = bpy.data.node_groups.new(spec["name"], "ShaderNodeTree" if spec["kind"] == "shader" else "GeometryNodeTree")
            make_interface(tree, spec.get("in", []), "INPUT")
            make_interface(tree, spec.get("out", []), "OUTPUT")
            if spec["kind"] != "shader":
                tree.is_modifier = True
    for spec in plan["materials"]:
        with at_line(spec["line"]):
            make_material(spec)
    for spec in plan["node_groups"]:
        with at_line(spec["line"]):
            fill_tree(bpy.data.node_groups[spec["name"]], spec["nodes"], "NodeGroupOutput")
    for sock, v in MENU_DEFAULTS:
        try:
            sock.default_value = str(plain(v))
        except TypeError:
            pass  # an option the nodes don't have
    if plan["world"]:
        with at_line(plan["world"]["line"]):
            make_world(scene, plan["world"])
    colls = []
    for spec in plan["collections"]:
        c = bpy.data.collections.new(spec["name"])
        (colls[spec["parent"]] if spec["parent"] is not None else scene.collection).children.link(c)
        colls.append(c)
    made = build_objects(scene, plan["objects"], colls)
    if not ERRORS:
        settle(made)
    for s, _, ob in made:
        if "keys" in s:
            with at_line(s["line"]):
                animate(ob, s["keys"])
    with at_line((plan["scene"] or {}).get("line", 1)):
        make_scene(scene, plan["scene"], made)
    scene.frame_set(scene.frame_start)
    set_flags(made)
    for spec, c in zip(plan["collections"], colls):
        lc = layer_collection(bpy.context.view_layer.layer_collection, c.name)
        for f in spec["flags"]:
            if f == "exclude":
                lc.exclude = True
            elif f == "hidden":
                lc.hide_viewport = True
            else:
                setattr(c, f, True)
    # Blender doesn't save what nothing uses; what was written down is wanted.
    for data in [*bpy.data.materials, *bpy.data.node_groups]:
        if data.users == 0:
            data.use_fake_user = True
    return made


def preview(scene, path, size, frame=None, camera=None):
    """Renders a still. Frames everything and adds a sun if the scene has no camera or light."""
    extra = []
    meshes = [o for o in scene.objects if o.type in ("MESH", "CURVE", "FONT") and not o.hide_render]
    if scene.camera is None and meshes:
        pts = [o.matrix_world @ Vector(c) for o in meshes for c in o.evaluated_get(bpy.context.evaluated_depsgraph_get()).bound_box]
        cam = bpy.data.objects.new("preview", bpy.data.cameras.new("preview"))
        scene.collection.objects.link(cam)
        extra.append(cam)
        cam.rotation_euler = Euler((math.radians(62), 0, math.radians(35)))
        scene.camera = cam
        bpy.context.view_layer.update()
        co, _ = cam.camera_fit_coords(bpy.context.evaluated_depsgraph_get(), [x for p in pts for x in p])
        cam.location = co + cam.matrix_world.to_3x3() @ Vector((0, 0, 1)) * 0.5
        cam.data.clip_end = 10000
    if not any(o.type == "LIGHT" for o in scene.objects) and scene.world is None:
        sun = bpy.data.objects.new("preview sun", bpy.data.lights.new("preview sun", "SUN"))
        sun.data.energy = 4
        sun.rotation_euler = Euler((math.radians(45), math.radians(15), math.radians(10)))
        scene.collection.objects.link(sun)
        extra.append(sun)
        world = bpy.data.worlds.new("preview")
        ensure_nodes(world)
        world.node_tree.nodes["Background"].inputs[0].default_value = (0.5, 0.55, 0.6, 1)
        scene.world = world
    if camera:
        scene.camera = bpy.data.objects[camera]
    if frame is not None:
        scene.frame_set(frame)
    r = scene.render
    if size:
        r.resolution_x, r.resolution_y = size
    r.resolution_percentage = 100
    # Blender writes the full path of the .blend, user name included, into every picture.
    r.use_stamp_filename = False
    r.image_settings.file_format = "PNG"
    r.filepath = path
    bpy.ops.render.render(write_still=True)


def run(job):
    """Background mode: start empty, build, save. Writes nothing if there is any problem."""
    global BASE
    BASE = job["base"]
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    made = build(job["plan"], scene)
    if ERRORS:
        return {"errors": ERRORS}
    files = [f for f in [*bpy.data.images, *bpy.data.fonts] if os.path.isabs(f.filepath)]
    full = {f: f.filepath for f in files}
    for out in job["outputs"]:
        if out.lower().endswith(".blend"):
            # Image and font paths relative to the file, so the folder can be moved.
            # Set before saving: saving twice would put the new file in the .blend1 backup.
            for f in files:
                try:
                    f.filepath = bpy.path.relpath(full[f], start=os.path.dirname(out))
                except ValueError:
                    f.filepath = full[f]  # on another drive
            bpy.ops.wm.save_as_mainfile(filepath=out, compress=job["compress"], relative_remap=False)
        else:
            kind = "GLB" if out.lower().endswith(".glb") else "GLTF_SEPARATE"
            bpy.ops.export_scene.gltf(filepath=out, export_format=kind, export_apply=True, use_renderable=True)
    if job["render"]:
        preview(scene, job["render"], job["render_size"], job["render_frame"], job["render_camera"])
    return {"errors": [], "objects": len(made)}


def run_in_open_blender(plan, base):
    """For `--script`: adds to the open scene and saves nothing."""
    global BASE
    BASE = base
    ERRORS.clear()
    kinds = ("objects", "collections", "materials", "node_groups", "worlds", "meshes", "curves", "lights", "cameras", "images", "actions")
    # Names are how the parts refer to each other, so they have to be free.
    names = [("objects", s["line"], c["name"]) for s in plan["objects"] for c in s["copies"]]
    names += [(k, s["line"], s["name"]) for k in kinds[1:4] for s in plan[k]]
    for kind, line, name in names:
        if name in getattr(bpy.data, kind):
            ERRORS.append({"line": line, "msg": "this file already has '%s' in %s" % (name, kind)})
    before = {k: set(getattr(bpy.data, k)) for k in kinds}
    made = [] if ERRORS else build(plan, bpy.context.scene)
    if ERRORS:
        bpy.data.batch_remove([d for k in kinds for d in set(getattr(bpy.data, k)) - before[k]])
        for e in ERRORS:
            print("line %d: %s" % (e["line"], e["msg"]))
        print("nothing was added")
    else:
        print("added %d object%s" % (len(made), "" if len(made) == 1 else "s"))
