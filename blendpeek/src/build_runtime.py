# Builds a scene from a blendpeek plan (JSON) inside Blender.
# The plan is plain data: nothing in it is ever executed. Only `blendpeek run` brings code, next to the plan.
import contextlib
import copy
import difflib
import io
import json
import math
import os
import pathlib
import random
import re
import traceback
from collections import Counter

import bmesh
import bpy
import numpy
import mathutils.geometry
from mathutils import Euler, Matrix, Vector, noise
from mathutils.bvhtree import BVHTree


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
    data = getattr(ob, "data", None)
    target = data if data and first not in ob.bl_rna.properties and first in data.bl_rna.properties else ob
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


def set_ref(owner, arg, full=False):
    """`-> Name`: fills the first empty reference that can hold it, or else replaces one."""
    for p in props_of(owner):
        if p.type != "POINTER" or getattr(owner, p.identifier) is not None and not full:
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
    if not full:
        return set_ref(owner, arg, True)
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


def group_input(mod, name):
    for item in mod.node_group.interface.items_tree if mod.node_group else ():
        if item.item_type == "SOCKET" and item.in_out == "INPUT" and item.name == name:
            if hasattr(mod, "properties") and hasattr(mod.properties, "inputs"):
                return getattr(mod.properties.inputs, item.identifier).value
            return mod.get(item.identifier)
    return None


def one_of(things, name, kind):
    """What a line about an object in the file means: the thing with that name, or the only one of its kind."""
    if name in things and kind in (None, things[name].type):
        return things[name]
    same = [m for m in things if kind is not None and m.type == kind]
    if len(same) > 1:
        names = ", ".join(m.name for m in same)
        raise Fail("there are %d of them: %s; give the name, %s(%s, ...), or start with -%s to replace them all" % (len(same), names, same[1].name, name, name))
    return same[0] if same else None


def take_off(things, names, cls, aliases, what, by_pattern):
    """`mods -Bevel`, `mods none`."""
    for name in names:
        kind = enum_type(cls, aliases, name)
        hit = [m for m in things if name == "*" or m.name == name or m.type == kind]
        if not hit and name != "*" and not by_pattern:
            raise Fail("it has no %s '%s'%s" % (what, name, suggest(name, [m.name for m in things]) if len(things) else ""))
        for m in hit:
            if what == "modifier" and m.name.startswith(ROOM):
                m.id_data["ice"] = "left as it is"  # or it would come back at once
            things.remove(m)


def add_modifier(ob, spec, old=False):
    """Adds a modifier. With `old`, sets the one that is there, if there is one."""
    kind, args, name = enum_type(bpy.types.Modifier, MOD_TYPES, spec["type"]), list(spec["args"]), None
    mod = None
    if old and kind is None and spec["type"] in ob.modifiers:
        mod = ob.modifiers[spec["type"]]
        kind = mod.type
    if kind is None and args and len(args[0].get("words", [])) == 1 and is_word(args[0]["words"][0]):
        # `MyBevel(Bevel, width 0.1)`: the summary's way to show a custom name.
        kind, name = enum_type(bpy.types.Modifier, MOD_TYPES, args[0]["words"][0]["word"]), spec["type"]
        args = args[1:]
    if kind is None:
        options = [e.name for e in bpy.types.Modifier.bl_rna.properties["type"].enum_items if not e.identifier.startswith("GREASE")]
        raise Fail("unknown modifier '%s'%s" % (spec["type"], suggest(spec["type"], options)))
    if old and mod is None:
        mod = one_of(ob.modifiers, name or spec["type"], kind)
    there = mod is not None
    if not there:
        try:
            mod = ob.modifiers.new(name or spec["type"], kind)
        except RuntimeError:
            mod = None
    if mod is None:
        raise Fail("%s can't have a %s modifier" % (a_kind(ob), spec["type"]))
    if kind == "NODES" and args and "words" in args[0]:
        # `GeometryNodes(Scatter, Density=20)`
        name = " ".join(str(plain(w)) for w in args[0]["words"])
        if name in bpy.data.node_groups:
            mod.node_group = bpy.data.node_groups[name]
            args = args[1:]
        elif mod.node_group is None and not any("ref" in a for a in args):
            raise Fail("no node group named '%s'%s" % (name, suggest(name, [g.name for g in bpy.data.node_groups])))
    done = apply_args(mod, args, MOD_ALIASES.get(kind, {}))
    if kind == "SUBSURF" and "render_levels" not in done:
        mod.render_levels = max(mod.levels, mod.render_levels) if there else mod.levels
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


def add_constraint(ob, spec, old=False):
    kind = enum_type(bpy.types.Constraint, CON_TYPES, spec["type"])
    if kind is None:
        options = [e.name for e in bpy.types.Constraint.bl_rna.properties["type"].enum_items]
        raise Fail("unknown constraint '%s'%s" % (spec["type"], suggest(spec["type"], options)))
    con = one_of(ob.constraints, spec["type"], kind) if old else None
    apply_args(con or ob.constraints.new(kind), spec["args"], {})


# ------------------------------------------------------------ images and nodes


def load_image(name):
    name = str(name)
    im = bpy.data.images.get(name) or bpy.data.images.get(os.path.basename(name))
    if im is not None:
        return im
    path = name[2:] if name.startswith("//") else name
    path = os.path.normpath(os.path.join(BASE, os.path.expanduser(path)))
    if not os.path.isfile(path):
        # Blender's own light images: `world image sunset`.
        own = bpy.utils.system_resource("DATAFILES", path="studiolights/world")
        lights = sorted(f[:-4] for f in os.listdir(own) if f.endswith(".exr")) if os.path.isdir(own) else []
        light = name.removesuffix(".exr")
        if light not in lights:
            raise Fail("image file not found: %s%s" % (path, "" if os.path.dirname(name) else "; Blender's own are " + ", ".join(lights)))
        # Put into the file: Blender's folder is somewhere else on the next computer.
        im = bpy.data.images.get(light + ".exr")
        if im is None:
            im = bpy.data.images.load(os.path.join(own, light + ".exr"))
            im.pack()
            im.filepath_raw = "//" + light + ".exr"
        return im
    return bpy.data.images.load(path, check_existing=True)


NODE_PREFIXES = {
    "ShaderNodeTree": ["ShaderNode", "Node"],
    "GeometryNodeTree": ["GeometryNode", "FunctionNode", "ShaderNode", "Node"],
    "CompositorNodeTree": ["CompositorNode", "FunctionNode", "ShaderNode", "Node"],
}


NODE_CLASSES = {}


def node_classes(tree):
    out = NODE_CLASSES.setdefault(tree.bl_idname, {})
    for name in () if out else dir(bpy.types):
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
        if word == "image" and hasattr(node, "image") and i < len(settings) and "word" in settings[i]:
            # `TexEnvironment(image forest)`, `TexImage(image "oak.png")`
            named = settings[i]["word"]
            node.image = load_image(named["word"] if is_word(named) else str(plain(named)))
            i += 1
            continue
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
            if p is not None and p.type not in ("BOOLEAN", "COLLECTION") and nxt is not None:
                # `Attribute(attribute_name "Col")`: the same without the =.
                done.add(set_prop(node, word, nxt, NODE_ALIASES))
                i += 1
                continue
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


def used_nodes(tree):
    """The nodes that the ends of a tree use, and these."""
    found = {n for n in tree.nodes if not n.outputs}
    while True:
        more = {l.from_node for l in tree.links if l.to_node in found} - found
        if not more:
            return found
        found |= more


def same_or_new(tree, old, kind):
    """The node `old`, or one of another type in its place."""
    if not kind:
        return old
    node = new_node(tree, kind)
    if node.bl_idname == old.bl_idname:
        tree.nodes.remove(node)
        return old
    for sock in old.outputs:
        for end in [l.to_socket for l in sock.links]:
            fits = [o for o in node.outputs if o.enabled and (o.name == sock.name or o.type == sock.type)]
            if fits:
                tree.links.new(fits[0], end)
    node.location = old.location
    tree.nodes.remove(old)
    return node


def source_of(text, made):
    """`Math.001.Value`: the node with the longest name that fits, and the socket."""
    name = max((n for n in made if text == n or text.startswith(n + ".")), key=len, default=None)
    if name is None:
        guess = text.rpartition(".")[0] or text
        raise Fail("no node '%s' in this tree%s" % (guess, suggest(guess, made)))
    key, _, at = text[len(name) + 1:].partition("[")
    return name, key, int(at[:-1]) if at[:-1].isdigit() else None


def fill_tree(tree, specs, output, keep=False):
    """Adds the nodes of one tree. `output` is the node type everything ends in. With `keep` the tree is one of the
    file: a line about a node it has changes that node, and the others stay."""
    there = {n.name: n for n in tree.nodes} if keep else {}
    used = used_nodes(tree) if keep else set()
    if not keep:
        tree.nodes.clear()
    made, sources, chosen = {}, [], {}
    for s in specs:
        s["used"] = [i["socket"] for t in specs for i in t["inputs"] if i.get("from") == s["name"]]
    for s in specs:
        with at_line(s["line"]):
            old = there.get(s["name"])
            if old is None and not s["type"]:
                raise Fail("no node '%s' in this tree, and a new one needs a type%s" % (s["name"], suggest(s["name"], there)))
            node = new_node(tree, s["type"]) if old is None else same_or_new(tree, old, s["type"])
            if node != old:
                used.discard(there.pop(s["name"], None))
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
        made["Group Input"] = there.get("Group Input") or tree.nodes.new("NodeGroupInput")
    made = {**there, **made}
    for s in specs:
        for i in s["inputs"]:
            if "find" in i:
                with at_line(s["line"]):
                    i["from"], i["socket"], i["socket_index"] = source_of(i.pop("find"), made)
    for s in sources_first(specs):
        node = made.get(s["name"])
        if node is None:
            continue
        with at_line(s["line"]):
            if s["name"] not in there:
                follow_types(node, s, chosen.get(s["name"], ()), made)
        # `Shader[0]`, `Shader[1]` of a node whose first input is another one count only those called Shader.
        own = {norm(i["key"]) for i in s["inputs"] if i["index"] == 0 and i["key"] and len(node.inputs) and norm(node.inputs[0].name) != norm(i["key"])}
        for i in s["inputs"]:
            with at_line(s["line"]):
                among = [k for k in node.inputs if k.enabled and norm(k.name) == norm(i["key"])] if norm(i["key"] or "") in own else node.inputs
                sock = find_socket(among or node.inputs, i["key"], i["index"], node, "input")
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
                elif "value" in i:
                    unplug(tree, sock)
                    set_socket(sock, i["value"])
    # The last node feeds the output when no output node is written.
    ends = sorted((n for n in tree.nodes if n.bl_idname == output), key=lambda n: not getattr(n, "is_active_output", True))
    if output and made and (not ends or keep and ends[0].name not in [s["name"] for s in specs]):
        loose = [made[s["name"]] for s in specs if s["name"] in made and s["name"] not in there and made[s["name"]] not in sources]
        want = "SHADER" if output != "NodeGroupOutput" else "GEOMETRY"
        for node in reversed(loose):
            outs = [o for o in node.outputs if o.enabled and o.type == want and not o.is_linked]
            if outs:
                end = ends[0] if ends else tree.nodes.new(output)
                ins = [x for x in end.inputs if x.type == want and (x.name == "Volume") == ("Volume" in node.bl_idname)]
                if ins:
                    tree.links.new(outs[0], ins[0])
                    made[end.name] = end
                break
        else:
            if not ERRORS and not keep:
                raise Fail("nothing feeds the output; end with a node that has a %s output" % want.lower())
    if not keep:
        return arrange(tree)
    # What only led to something that is gone goes too. The others stay where they are.
    for n in used - used_nodes(tree) - {made.get(s["name"]) for s in specs}:
        tree.nodes.remove(n)
    for s in reversed(specs):
        node = made.get(s["name"])
        if node is not None and s["name"] not in there:
            to = [l.to_node for o in node.outputs for l in o.links]
            x, y = to[0].location if to else (min((n.location.x for n in tree.nodes), default=0), 0)
            node.location = (x - 240, y - 60 * [l.from_node for k in (to[0].inputs if to else ()) for l in k.links].index(node) if to else y)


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
    "subsurface": "Subsurface Weight", "specular": "Specular IOR Level", "glow": "Emission Color",
    "emissive": "Emission Color", "strength": "Emission Strength", "opacity": "Alpha",
}


def ensure_nodes(owner):
    if not owner.node_tree:
        owner.use_nodes = True


GLOWING = set()  # materials written as `emission #fff 5`
FITTING = set()  # those of wood and leather, with no size in the text
COLORED = set()  # glass and drinks, whose color may be one in depth


def a_kind(ob):
    """`a camera`, `an empty`."""
    kind = ob.type.lower().replace("_", " ")
    return ("an " if kind[0] in "aeiou" else "a ") + kind


def unplug(tree, sock):
    """A value that is written down has to show, also if something was connected there."""
    for link in list(sock.links):
        tree.links.remove(link)


def make_material(spec):
    """Makes a material, or changes the one the file has."""
    mat = bpy.data.materials.get(spec["name"])
    new = mat is None
    mat = mat or bpy.data.materials.new(spec["name"])
    ensure_nodes(mat)
    tree = mat.node_tree
    look = spec.get("plain")  # the color and roughness of a ready-made one
    if spec["nodes"]:
        if spec["inputs"] and not look:
            raise Fail("give a material either settings or nodes, not both")
        fill_tree(tree, spec["nodes"], "ShaderNodeOutputMaterial", not new and not look)
        if not look:
            return
        mat.diffuse_color, mat.roughness = look["color"]["color"], look["rough"]
        (FITTING.add if look.get("fits") else FITTING.discard)(mat.name)
    bsdf = next((n for n in tree.nodes if n.bl_idname == "ShaderNodeBsdfPrincipled"), None)
    if bsdf is None and look and not spec["inputs"]:
        return  # mist has no surface
    if bsdf is None:
        raise Fail("'%s' has no Principled BSDF to set; write its nodes instead" % spec["name"])
    glow, keys = None, {norm(key) for key, _ in spec["inputs"]}
    if new and "transmission" in keys and not keys & {"color", "basecolor", "image", "texture"}:
        bsdf.inputs["Base Color"].default_value = (1, 1, 1, 1)  # clear glass
    for key, vals in spec["inputs"]:
        if norm(key) in ("image", "texture"):
            tex = tree.nodes.new("ShaderNodeTexImage")
            tex.image = load_image(plain(vals[0]))
            tex.location = (bsdf.location.x - 310, bsdf.location.y - 100)
            unplug(tree, bsdf.inputs["Base Color"])
            tree.links.new(tex.outputs["Color"], bsdf.inputs["Base Color"])
            continue
        if not vals:
            raise Fail("'%s' needs a value" % key)
        if norm(key) == "depth":  # the color is what is left after so many meters
            mat["depth"] = float(vals[0])
            continue
        sock = find_socket(bsdf.inputs, MATERIAL_ALIASES.get(norm(key), key), None, bsdf, "input")
        if sock.name == "Emission Color":  # `emission #fff 5`, or `glow 5` in the material's own color
            numbers = [v for v in vals if isinstance(v, (int, float)) or isinstance(v, dict) and "range" in v]
            colors = [v for v in vals if v not in numbers]
            power = bsdf.inputs["Emission Strength"]
            unplug(tree, power)
            if numbers and isinstance(numbers[0], dict):
                each, strength = (tree.nodes.new("ShaderNode" + n) for n in ("ObjectInfo", "MapRange"))
                strength.inputs["To Min"].default_value, strength.inputs["To Max"].default_value = numbers[0]["range"]
                tree.links.new(each.outputs["Random"], strength.inputs["Value"])
                tree.links.new(strength.outputs[0], power)
                power.default_value = sum(numbers[0]["range"]) / 2
                arrange(tree)
            else:
                power.default_value = numbers[0] if numbers else 1.0
            GLOWING.add(mat.name)
            glow = sock if not colors else glow
            if not colors:
                continue
            vals = colors
        elif len(vals) > 1:
            raise Fail("'%s' takes one value" % key)
        paint = tree.nodes.get("Paint") if sock.name == "Base Color" and sock.is_linked and tree.nodes.get("Along") else None
        if paint:  # a ready-made material keeps its texture
            set_socket(paint.inputs["Color"], vals[0])
            mat.diffuse_color = list(paint.inputs["Color"].default_value)
            continue
        unplug(tree, sock)
        set_socket(sock, vals[0])
        if sock.name == "Base Color":
            mat.diffuse_color = list(sock.default_value)
            through = tree.nodes.get("Light through")
            if through:
                through.inputs["Color"].default_value = [math.sqrt(v) for v in sock.default_value]
            if tree.nodes.get("Depth"):
                tree.nodes.remove(tree.nodes["Depth"])
                COLORED.add(mat.name)
        if sock.name in ("Metallic", "Roughness"):
            setattr(mat, sock.name.lower(), sock.default_value)
    if glow is not None:
        glow.default_value = bsdf.inputs["Base Color"].default_value
    if new and "transmission" in keys and bsdf.outputs[0].links:
        let_through(tree, bsdf)
        COLORED.add(mat.name)


def let_through(tree, bsdf):
    """Glass that light falls through, like that of a window: for Cycles it is as dark as a wall."""
    end = bsdf.outputs[0].links[0].to_socket
    way, clear, mix = (tree.nodes.new("ShaderNode" + n) for n in ("LightPath", "BsdfTransparent", "MixShader"))
    clear.name = "Light through"
    clear.inputs["Color"].default_value = [math.sqrt(v) for v in bsdf.inputs["Base Color"].default_value]
    tree.links.new(way.outputs["Is Shadow Ray"], mix.inputs[0])
    tree.links.new(bsdf.outputs[0], mix.inputs[1])
    tree.links.new(clear.outputs[0], mix.inputs[2])
    tree.links.new(mix.outputs[0], end)
    arrange(tree)


def thickness(me, scale):
    """How thick a closed shape is: its width for a ball or a cube, a little more than its wall for a bottle."""
    if not is_closed(me):
        return 0
    me.calc_loop_triangles()
    tris = numpy.empty(len(me.loop_triangles) * 3, dtype=numpy.int32)
    me.loop_triangles.foreach_get("vertices", tris)
    a, b, c = (coords(me) * numpy.abs(scale))[tris.reshape(-1, 3)].transpose(1, 0, 2)
    area = numpy.linalg.norm(numpy.cross(b - a, c - a), axis=1).sum() / 2
    return float(abs((a * numpy.cross(b, c)).sum())) / max(area, 1e-20)


def clear_through(mat):
    """Whether light passes through a material, like glass, ice or water."""
    skin = next((n for n in mat.node_tree.nodes if n.bl_idname == "ShaderNodeBsdfPrincipled"), None) if mat and mat.node_tree else None
    return skin is not None and "Transmission Weight" in skin.inputs and skin.inputs["Transmission Weight"].default_value > 0.5


ROOM = "Room for "


def room_nodes():
    """Cuts the shape of the ice out of a drink, but a hair's breadth smaller: where both surfaces are one, light would
    bend and mirror as if there were air between them."""
    tree = bpy.data.node_groups.get("Room in a drink")
    if tree is None:
        tree = bpy.data.node_groups.new("Room in a drink", "GeometryNodeTree")
        for name, way, kind in (("Geometry", "INPUT", "Geometry"), ("Ice", "INPUT", "Object"), ("Drink", "INPUT", "Material"),
                                ("Inside", "INPUT", "Float"), ("Geometry", "OUTPUT", "Geometry")):
            tree.interface.new_socket(name, in_out=way, socket_type="NodeSocket" + kind)
        given, ice, normal, inward, smaller, skin, cut, end = (tree.nodes.new(n) for n in (
            "NodeGroupInput", "GeometryNodeObjectInfo", "GeometryNodeInputNormal", "ShaderNodeVectorMath", "GeometryNodeSetPosition",
            "GeometryNodeSetMaterial", "GeometryNodeMeshBoolean", "NodeGroupOutput"))
        ice.transform_space, inward.operation, cut.operation = "RELATIVE", "SCALE", "DIFFERENCE"
        if hasattr(cut, "solver") and "MANIFOLD" in [e.identifier for e in cut.bl_rna.properties["solver"].enum_items]:
            cut.solver = "MANIFOLD"
        for a, b in ((given.outputs["Ice"], ice.inputs["Object"]), (ice.outputs["Geometry"], smaller.inputs["Geometry"]),
                     (normal.outputs[0], inward.inputs[0]), (given.outputs["Inside"], inward.inputs["Scale"]),
                     (inward.outputs[0], smaller.inputs["Offset"]), (smaller.outputs[0], skin.inputs["Geometry"]),
                     (given.outputs["Drink"], skin.inputs["Material"]), (given.outputs["Geometry"], cut.inputs[0]),
                     (skin.outputs[0], cut.inputs[1]), (cut.outputs[0], end.inputs[0])):
            tree.links.new(a, b)
        arrange(tree)
    return tree


def make_room(scene):
    """Ice in a drink takes the place of the drink, or light would bend at it as if it were in air."""
    there = []
    for ob in scene.objects:
        for mod in [m for m in ob.modifiers if m.type == "NODES" and m.name.startswith(ROOM) and group_input(m, "Ice") is None]:
            ob.modifiers.remove(mod)  # an edit took the ice out
        if ob.type == "MESH" and not ob.hide_render and len(ob.material_slots) and all(clear_through(s.material) for s in ob.material_slots):
            co = numpy.array([ob.matrix_world @ v.co for v in ob.data.vertices])
            if len(co) and is_closed(ob.data):
                there.append((ob, co, box(co)))
    for drink, _, around in there:
        for ice, co, b in there:
            # What holds the drink reaches around it.
            if ice is drink or ice.data.materials[:] == drink.data.materials[:] or apart(around, b) or (b[0] < around[0] + 1e-5)[:2].all() and (b[1] > around[1] - 1e-5)[:2].all():
                continue
            if "ice" in drink or any(m.type == "BOOLEAN" and m.object in (ice, drink) or m.type == "NODES" and m.name.startswith(ROOM)
                                     and group_input(m, "Ice") in (ice, drink) for m in [*drink.modifiers, *ice.modifiers]):
                continue
            to = drink.matrix_world.inverted()
            some = [to @ Vector(p) for p in co[:: max(len(co) // 300, 1)]]
            tree = BVHTree.FromPolygons(coords(drink.data).tolist(), [list(p.vertices) for p in drink.data.polygons])
            # A drink also goes a hair's breadth into the glass it is in.
            deep = 0.02 * float((b[1] - b[0]).max()) / max(abs(v) for v in drink.matrix_world.to_scale())
            if sum(tree.find_nearest(p)[3] > deep and within(tree, p) for p in some) < 0.08 * len(some):
                continue
            mod = drink.modifiers.new(ROOM + ice.name, "NODES")
            mod.node_group = room_nodes()
            set_group_input(mod, "Ice", ice.name)
            set_group_input(mod, "Drink", drink.material_slots[0].material.name)
            set_group_input(mod, "Inside", -0.2 * deep)


def within(tree, p):
    """Whether a point is inside of a closed shape: a ray from it crosses the surface an odd number of times."""
    count, way = 0, Vector((0.123, 0.456, 0.881))
    while count < 50:
        hit = tree.ray_cast(p, way)[0]
        if hit is None:
            break
        count += 1
        p = hit + way * 1e-6
    return count % 2 == 1


def deepen():
    """For Cycles, colored glass and drinks color the light on its way through, the more the longer that is. The color
    that was given is what is left on the other side, or after `depth` meters."""
    deps = bpy.context.evaluated_depsgraph_get() if COLORED else None
    for mat in filter(None, map(bpy.data.materials.get, sorted(COLORED))):
        nodes = mat.node_tree.nodes
        base = next(n for n in nodes if n.bl_idname == "ShaderNodeBsdfPrincipled").inputs["Base Color"]
        end = next(n for n in nodes if n.bl_idname == "ShaderNodeOutputMaterial").inputs["Volume"]
        color = list(base.default_value)[:3]
        if base.is_linked or end.is_linked or min(color) > 0.97:
            continue
        wide, seen = [], set()
        for ob in bpy.data.objects:
            if ob.type != "MESH" or ob.data in seen or len(seen) > 9 or mat not in [s.material for s in ob.material_slots]:
                continue
            seen.add(ob.data)
            now = ob.evaluated_get(deps)
            wide.append(thickness(now.to_mesh(), ob.matrix_world.to_scale()))
            now.to_mesh_clear()
        wide = sorted(w for w in wide if w > 0)
        if not wide:
            continue
        loss = [-math.log(max(v, 0.002)) / (mat.get("depth") or wide[len(wide) // 2]) for v in color]
        deep = nodes.new("ShaderNodeVolumeAbsorption")
        deep.name = "Depth"
        deep.inputs["Density"].default_value = max(loss)
        deep.inputs["Color"].default_value = [1 - v / max(loss) for v in loss] + [1]
        mat.node_tree.links.new(deep.outputs[0], end)
        base.default_value = (1, 1, 1, 1)
        if nodes.get("Light through"):
            nodes["Light through"].inputs["Color"].default_value = (1, 1, 1, 1)
        arrange(mat.node_tree)


def material(m):
    """A material of the text by name, or one made from a color. None is an empty slot."""
    if m is None:
        return None
    mat = bpy.data.materials.get(m["name"])
    if mat is None and "color" in m:
        inputs = m.get("looks", [])
        if not m.get("plain"):
            inputs = [["color", [{"color": m["color"]}]], *inputs]
        make_material({"name": m["name"], "nodes": m.get("nodes"), "plain": m.get("plain"), "inputs": inputs})
        mat = bpy.data.materials[m["name"]]
    return mat


def fit_grain():
    """The grain of wood is as wide as that of boards, and leather is as coarse as on a sofa. On a small thing it is finer."""
    largest = {}
    for ob in bpy.data.objects if FITTING else ():
        for name in {s.material.name for s in ob.material_slots if s.material} & FITTING:
            largest[name] = max(largest.get(name, 0), *ob.dimensions)
    for name, size in largest.items():
        fine, nodes = round(max((size / 0.36) ** 1.25, 0.13), 2), bpy.data.materials[name].node_tree.nodes
        if 0 < size and fine < 1 and nodes.get("Size"):
            nodes["Size"].inputs["Scale"].default_value = 1 / fine
            for n in nodes:
                if n.type == "BUMP":
                    n.inputs["Distance"].default_value *= fine
            if nodes.get("Force"):  # the wood of small things, as boxwood, also has a calmer grain
                for key in ("To Min", "To Max"):
                    nodes["Force"].inputs[key].default_value *= 0.8 + 0.2 * fine


def fit_wear():
    """What use leaves on a table, as wide scratches and as much dirt in a corner, would be too coarse on a camera."""
    largest = {}
    for ob in bpy.data.objects:
        for mat in {s.material for s in ob.material_slots if s.material}:
            if mat.node_tree and mat.node_tree.nodes.get("Grip") and mat.node_tree.nodes.get("Handled"):
                largest[mat] = max(largest.get(mat, 0), *ob.dimensions)
    for mat, size in largest.items():
        nodes, fine = mat.node_tree.nodes, min(max(0.5 / max(size, 1e-6), 1), 10)
        nodes["Grip"].inputs["Scale"].default_value = fine
        for name, key, usual in (("Nook", "Distance", 0.005), ("Brink", "Distance", 0.004), ("Notched", "Distance", 0.0003)):
            if nodes.get(name):
                nodes[name].inputs[key].default_value = usual / fine


def loosen_mist(ob):
    """Mist that ends exactly where the ground or a wall is: a ray could not tell which it meets first, and in the sun that
    shows as stripes. So it goes a bit into them."""
    if ob.type != "MESH" or not airy(ob) or ob.data.attributes.get(".loose"):
        return
    co = coords(ob.data)
    low, high = box(co)
    size = numpy.maximum(high - low, 1e-6)
    more = 1 + 2 * max(0.002 * float(size.min()), 0.001) / size
    ob.data.vertices.foreach_set("co", ((co - (low + high) / 2) * more + (low + high) / 2).astype(numpy.float32).ravel())
    ob.data.attributes.new(".loose", "BOOLEAN", "POINT")
    ob.data.update()


def lay_grain():
    """What the ready-made materials read: the place of each point in meters, with the longest side of the part along X."""
    mats, mats_round, mats_thin, mats_wall, mats_frame = (
        {m for m in bpy.data.materials if m.node_tree and any(getattr(n, "attribute_name", "") == a for n in m.node_tree.nodes)}
        for a in (".grain", ".round", ".thin", ".wall", ".frame"))
    done = set()
    for ob in bpy.data.objects if mats else []:
        me = ob.data
        if ob.type != "MESH" or me in done or me.library or not len(me.vertices) or not mats & {s.material for s in ob.material_slots}:
            continue
        done.add(me)
        co = coords(me) * numpy.abs(ob.matrix_world.to_scale())
        size = piece_size(me, co)
        co = numpy.roll(co, -int((size > 0.999 * size.max()).argmax()), axis=1)
        grain = me.attributes.get(".grain")
        if grain is not None and (grain.data_type, grain.domain) != ("FLOAT_VECTOR", "POINT"):
            me.attributes.remove(grain)
            grain = None
        grain = grain or me.attributes.new(".grain", "FLOAT_VECTOR", "POINT")
        grain.data.foreach_set("vector", co.astype(numpy.float32).ravel())
        scale = numpy.abs(ob.matrix_world.to_scale())
        if mats_round & {s.material for s in ob.material_slots}:
            lay(me, ".round", "FLOAT_VECTOR", "vector", round_about(coords(me) * scale))
        if mats_thin & {s.material for s in ob.material_slots}:
            # A cushion of linen doesn't let light through, as a lampshade does.
            lay(me, ".thin", "FLOAT", "value", numpy.ones(len(me.vertices)) if thickness(me, scale) < 0.036 else None)
        if mats_wall & {s.material for s in ob.material_slots}:
            lay(me, ".wall", "FLOAT_VECTOR", "vector", upright(me, coords(me) * scale), "CORNER")
        if mats_frame & {s.material for s in ob.material_slots}:
            lay(me, ".frame", "FLOAT_VECTOR", "vector", framed(me, coords(me) * scale), "CORNER")


def lay(me, name, kind, key, data, domain="POINT"):
    """Writes an attribute of the points or of the corners, or takes it off."""
    old = me.attributes.get(name)
    if old is not None:
        me.attributes.remove(old)
    if data is not None:
        me.attributes.new(name, kind, domain).data.foreach_set(key, data.astype(numpy.float32).ravel())


def framed(me, co):
    """For a painting: how far across it and how high each corner of a face is, from 0 to 1, and its width for its height."""
    uv, of, start, size = on_faces(me, co)
    axis = numpy.repeat(abs(normals(me)).argmax(axis=1), size)
    low, wide = co.min(axis=0), numpy.maximum(numpy.ptp(co, axis=0), 1e-9)
    a, b = numpy.where(axis == 0, 1, 0), numpy.where(axis == 2, 1, 2)
    return numpy.stack([(uv[:, 0] - low[a]) / wide[a], (uv[:, 1] - low[b]) / wide[b], wide[a] / wide[b]], axis=1)


def upright(me, co):
    """For rows of bricks: how far along its wall each corner of a face is and how high, or where on a floor."""
    uv, of, start, size = on_faces(me, co)
    way = normals(me).astype(numpy.float64)
    if len(numpy.unique(way.round(2), axis=0)) <= 64:
        # A roof has its rows along it, as far apart as they are.
        flat = numpy.hypot(way[:, 0], way[:, 1])
        slope = (flat > 0.02) & (flat < 0.999)
        along = numpy.stack([-way[:, 1], way[:, 0], flat * 0], axis=1) / numpy.maximum(flat, 1e-9)[:, None]
        up = numpy.cross(way, along)
        slope, along, up = (numpy.repeat(v, size, axis=0) for v in (slope, along, up))
        uv[slope] = numpy.stack([(co[of] * along).sum(axis=1), (co[of] * up).sum(axis=1)], axis=1)[slope]
    p = round_about(co)
    if p is not None and numpy.allclose(numpy.diff(p[:, 0]), numpy.diff(co[:, 2]), atol=1e-5):
        # Around a tower or a chimney.
        far, turned = numpy.hypot(p[:, 1], p[:, 2]), numpy.arctan2(p[:, 2], p[:, 1])
        mid = co[of] - (co.min(axis=0) + co.max(axis=0)) / 2
        middle = numpy.arctan2(numpy.add.reduceat(mid[:, 1], start), numpy.add.reduceat(mid[:, 0], start))
        middle = numpy.repeat(middle, size)
        own = numpy.arctan2(mid[:, 1], mid[:, 0]) - middle
        around = (middle + (own + math.pi) % math.tau - math.pi) * far.max()
        side = numpy.repeat(abs(normals(me)[:, 2]) < 0.7, size)
        uv[side, 0] = around[side]
    return numpy.column_stack([uv, numpy.zeros(len(uv))])


def normals(me):
    n = numpy.empty(len(me.polygons) * 3, dtype=numpy.float32)
    me.polygons.foreach_get("normal", n)
    return n.reshape(-1, 3)


def piece_size(me, co):
    """How large a part is, or on average one board of it."""
    piece = me.attributes.get(".piece")
    if piece is None or piece.data_type != "FLOAT" or piece.domain != "POINT":
        return numpy.ptp(co, axis=0)
    of = numpy.empty(len(me.vertices), dtype=numpy.float32)
    piece.data.foreach_get("value", of)
    order = numpy.argsort(of, kind="stable")
    starts = numpy.flatnonzero(numpy.r_[True, numpy.diff(of[order]) != 0])
    return (numpy.maximum.reduceat(co[order], starts) - numpy.minimum.reduceat(co[order], starts)).mean(axis=0)


def round_about(co):
    """The points of a shape that was turned, like a cylinder, around X; None if it wasn't."""
    low, high = co.min(axis=0), co.max(axis=0)
    size = float((high - low).max())
    for axis in range(3):
        p = numpy.roll(co - (low + high) / 2, -axis, axis=1)
        far = numpy.hypot(p[:, 1], p[:, 2])
        places, counts = numpy.unique(numpy.round(numpy.stack([p[:, 0], far], axis=1) / size, 4)[far > 0.01 * size], axis=0, return_counts=True)
        if len(places) and counts[counts >= 16].sum() > 0.7 * counts.sum():
            return p
    return None


def show_plain():
    """glTF has no textures made of nodes: the ready-made materials get their plain color. Gives what undoes it."""

    def put(sock, value):
        undo.append(lambda old=tuple(sock.default_value): setattr(sock, "default_value", old))
        sock.default_value = value

    undo = []
    for mat in bpy.data.materials:
        nodes = mat.node_tree.nodes if mat.node_tree else {}
        ready = all(nodes.get(n) for n in ("Along", "Paint", "Skin")) and nodes["Skin"].inputs["Base Color"].is_linked
        skin = nodes["Skin"] if ready else next((n for n in nodes if n.bl_idname == "ShaderNodeBsdfPrincipled"), None)
        out = next((n for n in nodes if n.bl_idname == "ShaderNodeOutputMaterial"), None)
        if not skin or not out or not ready and not nodes.get("Light through"):
            continue
        links = mat.node_tree.links
        for sock in (*(skin.inputs if ready else ()), out.inputs["Surface"], out.inputs["Volume"]):
            for link in list(sock.links):
                undo.append(lambda links=links, a=link.from_socket, b=sock: links.new(a, b))
                links.remove(link)
        links.new(skin.outputs[0], out.inputs["Surface"])
        if nodes.get("Depth"):
            put(skin.inputs["Base Color"], mat.diffuse_color)
        if ready:
            skin.inputs["Base Color"].default_value = nodes["Paint"].inputs["Color"].default_value
            skin.inputs["Roughness"].default_value = mat.roughness
    return undo


def feeding(sock, kind):
    """The node of this kind that is plugged into an input."""
    return next((l.from_node for l in sock.links if l.from_node.bl_idname == kind), None)


def seen_as(tree, bg, bright, mirrored=False):
    """How bright the world is where it is looked at, also through glass; its light stays as it is."""
    light = bg.inputs["Strength"].default_value
    unplug(tree, bg.inputs["Strength"])
    path, clear, eye, mix = (tree.nodes.new("ShaderNode" + n) for n in ("LightPath", "Math", "Math", "MapRange"))
    clear.operation, eye.operation = "GREATER_THAN", "MAXIMUM"  # seen through glass, not lit through it
    for a, b in ((path.outputs["Is Transmission Ray"], clear.inputs[0]), (path.outputs["Diffuse Depth"], clear.inputs[1]),
                 (path.outputs["Is Camera Ray"], eye.inputs[0]), (clear.outputs[0], eye.inputs[1]), (eye.outputs[0], mix.inputs["Value"]),
                 (mix.outputs[0], bg.inputs["Strength"])):
        tree.links.new(a, b)
    mix.inputs["To Min"].default_value, mix.inputs["To Max"].default_value = light, bright
    for k, n in enumerate((mix, eye, clear, path)):
        n.location = (bg.location.x - 200 * (k + 1), bg.location.y - 240)
    if mirrored:  # and in water
        both = tree.nodes.new("ShaderNodeMath")
        both.operation, both.location = "MAXIMUM", (path.location.x + 100, path.location.y - 180)
        for a, b in ((path.outputs["Is Transmission Ray"], both.inputs[0]), (path.outputs["Is Glossy Ray"], both.inputs[1]), (both.outputs[0], clear.inputs[0])):
            tree.links.new(a, b)
    return mix


def darken_dusk(world):
    """After sunset the sky is far brighter than the land below it, more than a picture holds. Photographers put a dark
    filter before it, so it shows itself darker than its light is."""
    nodes = world.node_tree.nodes
    sun, bg = next(iter(skies(world)), None), next((n for n in nodes if n.bl_idname == "ShaderNodeBackground"), None)
    if not sun or not bg:
        return
    part = float(numpy.interp(math.degrees(sun.sun_elevation), (-2, 2), (0.5, 1)))
    mix = nodes.get("Dark filter")
    if mix is None:
        if part == 1 or bg.inputs["Strength"].links:
            return
        mix = seen_as(world.node_tree, bg, 1, True)
        mix.name = mix.label = "Dark filter"
    light = bg.inputs["Strength"].default_value
    mix.inputs["To Min"].default_value, mix.inputs["To Max"].default_value = light, part * light


def make_world(scene, spec):
    old = bpy.data.worlds.get(spec["name"]) or (EDIT and scene.world) or None
    world = old or bpy.data.worlds.new(spec["name"])
    scene.world = world
    ensure_nodes(world)
    if spec["nodes"]:
        fill_tree(world.node_tree, spec["nodes"], "ShaderNodeOutputWorld", old is not None)
        return
    bg = next((n for n in world.node_tree.nodes if n.bl_idname == "ShaderNodeBackground"), None)
    if bg is None:
        raise Fail("the world has no Background to set; write its nodes instead")
    turn = seen = clouds = None
    for key, vals in spec["inputs"]:
        k = norm(key)
        if not vals and k != "sky":
            raise Fail("'%s' needs a value" % key)
        if k == "color":
            unplug(world.node_tree, bg.inputs["Color"])
            set_socket(bg.inputs["Color"], vals[0])
            world.color = list(bg.inputs["Color"].default_value)[:3]
            if len(vals) > 1:  # `world #334 .5`
                bg.inputs["Strength"].default_value = plain(vals[1])
        elif k == "strength":
            set_socket(bg.inputs["Strength"], vals[0])
        elif k in ("image", "environmentimage", "hdri"):
            env = feeding(bg.inputs["Color"], "ShaderNodeTexEnvironment")
            if env is None:
                env = world.node_tree.nodes.new("ShaderNodeTexEnvironment")
                env.location = (bg.location.x - 310, bg.location.y)
                unplug(world.node_tree, bg.inputs["Color"])
                world.node_tree.links.new(env.outputs["Color"], bg.inputs["Color"])
            env.image = load_image(plain(vals[0]))
            env.interpolation = "Cubic"  # a small one looks out of focus instead of like tiles
            if len(vals) > 1:  # `world image "sky.hdr" .5`
                bg.inputs["Strength"].default_value = plain(vals[1])
        elif k == "sky":  # `world sky 30 .04 rot 90`: how high the sun stands, and on which side
            if not skies(world):
                make_sky(world.node_tree, bg)
            for sky in skies(world) if vals else ():
                sky.sun_elevation = math.radians(plain(vals[0]))
            if len(vals) > 1:
                bg.inputs["Strength"].default_value = plain(vals[1])
        elif k == "haze":  # `world sky 24 haze 2`
            if not skies(world):
                raise Fail("haze goes with a sky, as in world sky 24 haze 2")
            for sky in skies(world):
                set_haze(sky, plain(vals[0]))
        elif k == "clouds":  # `world sky 24 clouds .4`: how much of the sky they cover; a second number gives others
            if not skies(world):
                raise Fail("clouds go with a sky, as in world sky 24 clouds .4")
            clouds = [plain(v) for v in vals]
        elif k == "seen":  # `world image forest .6 seen 2`: the view from a window is brighter than its light
            seen = plain(vals[0])
        elif k in ("rot", "rotation", "rotate"):  # around Z, or all three
            turn = [0, 0, *map(plain, vals)][-3:]
        else:
            raise Fail("the world has no setting '%s'; use color, strength, image, sky, haze, clouds, seen, rot or nodes" % key)
    if seen is not None:
        seen_as(world.node_tree, bg, seen)
    if turn and skies(world):
        for sky in skies(world):
            sky.sun_rotation = math.radians((90 - turn[2]) % 360)
        turn = None
    if clouds is not None:
        draw_clouds(world.node_tree, bg, *clouds)
    set_afterglow(world)
    light_clouds(world)
    if not turn:
        return
    env = feeding(bg.inputs["Color"], "ShaderNodeTexEnvironment")
    if env is None:
        raise Fail("only a world with an image or a sky can be turned")
    place = feeding(env.inputs["Vector"], "ShaderNodeMapping")
    if place is None:
        unplug(world.node_tree, env.inputs["Vector"])
        place, way = (world.node_tree.nodes.new("ShaderNode" + n) for n in ("Mapping", "TexCoord"))
        world.node_tree.links.new(way.outputs["Generated"], place.inputs["Vector"])
        world.node_tree.links.new(place.outputs["Vector"], env.inputs["Vector"])
        place.location = (env.location.x - 220, env.location.y)
        way.location = (env.location.x - 440, env.location.y)
    place.inputs["Rotation"].default_value = [math.radians(v) for v in turn]


def pictured(world):
    """Whether it is more than one color: a sky or an image."""
    return world is not None and world.node_tree is not None and any(n.bl_idname in ("ShaderNodeTexSky", "ShaderNodeTexEnvironment") for n in world.node_tree.nodes)


def skies(world):
    bg = next((n for n in world.node_tree.nodes if n.bl_idname == "ShaderNodeBackground"), None) if world and world.node_tree else None
    if bg is None or feeding(bg.inputs["Color"], "ShaderNodeTexEnvironment"):
        return []
    return [n for n in world.node_tree.nodes if n.bl_idname == "ShaderNodeTexSky"]


def set_haze(sky, much):
    """0 is the clear air of high mountains, 1 a fine summer day, 2 a sun that shines through thin haze, with softer shadows
    and a paler sky that lights more of them, 3 one that is almost hidden."""
    way = "air_density", "aerosol_density", "ozone_density", "sun_intensity", "sun_size"
    days = (1, 1, 1, 1, 0.545), (0.8, 4, 0.9, 0.8, 0.7), (0.5, 8, 1, 0.5, 1.2), (0.5, 10, 1, 0.25, 2.5)
    for k, key in enumerate(way):
        v = float(numpy.interp(much, range(4), [d[k] for d in days]))
        if hasattr(sky, key):
            setattr(sky, key, math.radians(v) if key == "sun_size" else v)


def make_sky(tree, bg):
    """Blender's sky. It is black below the horizon, where a ground that ends shows it: there the haze goes on."""
    node = {}
    for i, (name, kind) in enumerate((("Way", "TexCoord"), ("Apart", "SeparateXYZ"), ("Level", "Math"), ("Along", "CombineXYZ"),
                                      ("Haze", "TexSky"), ("Sky", "TexSky"), ("Below", "Math"), ("Both", "Mix"))):
        node[name] = n = tree.nodes.new("ShaderNode" + kind)
        n.name = n.label = name
        n.location = (bg.location.x - 180 * (8 - i), bg.location.y)
    node["Level"].operation, node["Below"].operation, node["Both"].data_type = "MAXIMUM", "LESS_THAN", "RGBA"
    node["Level"].inputs[1].default_value, node["Below"].inputs[1].default_value = 0.004, 0.004
    node["Haze"].sun_disc = False
    mix, (x, y, z) = node["Both"], node["Apart"].outputs
    unplug(tree, bg.inputs["Color"])
    for a, b in ((node["Way"].outputs["Generated"], node["Apart"].inputs[0]), (z, node["Level"].inputs[0]), (z, node["Below"].inputs[0]),
                 (x, node["Along"].inputs[0]), (y, node["Along"].inputs[1]), (node["Level"].outputs[0], node["Along"].inputs[2]),
                 (node["Along"].outputs[0], node["Haze"].inputs[0]), (node["Below"].outputs[0], mix.inputs[0]),
                 (node["Sky"].outputs[0], next(s for s in mix.inputs if s.identifier == "A_Color")),
                 (node["Haze"].outputs[0], next(s for s in mix.inputs if s.identifier == "B_Color")),
                 (afterglow(tree, bg, next(s for s in mix.outputs if s.identifier == "Result_Color"), node["Way"].outputs["Generated"], z), bg.inputs["Color"])):
        tree.links.new(a, b)
    for n in (node["Sky"], node["Haze"]):
        n.sun_elevation, n.sun_rotation = math.radians(30), math.radians(135)  # from the right, in front
        set_haze(n, 1)
    bg.inputs["Strength"].default_value = 0.04  # its real one would need a camera's exposure


def afterglow(tree, bg, sky, way, z):
    """The warm band at the horizon where the sun went down. Blender's sky is evenly gray or blue there."""
    node = {}
    for i, (name, kind) in enumerate((("Toward", "VectorMath"), ("Side", "MapRange"), ("Low", "MapRange"), ("Band", "Math"), ("Dusk", "Math"),
                                      ("Ember", "ValToRGB"), ("Gray", "RGBToBW"), ("Shine", "VectorMath"), ("Evening", "Mix"))):
        node[name] = n = tree.nodes.new("ShaderNode" + kind)
        n.name = n.label = name
        n.location = (bg.location.x - 180 * (9 - i), bg.location.y - 420)
    node["Toward"].operation, node["Shine"].operation, node["Evening"].data_type = "DOT_PRODUCT", "SCALE", "RGBA"
    node["Band"].operation = node["Dusk"].operation = "MULTIPLY"
    for name, values in (("Side", (-0.5, 1, 0.1, 1)), ("Low", (0, 0.34, 1, 0))):
        node[name].interpolation_type = "SMOOTHSTEP"
        for key, v in zip(("From Min", "From Max", "To Min", "To Max"), values):
            node[name].inputs[key].default_value = v
    ramp = node["Ember"].color_ramp.elements
    ramp[0].position, ramp[0].color, ramp[1].position, ramp[1].color = 0.0, (2.8, 1.0, 0.12, 1), 0.3, (1.6, 1.15, 0.55, 1)
    ramp.new(0.12).color = 2.7, 1.2, 0.2, 1
    mix = {s.identifier: s for s in (*node["Evening"].inputs, *node["Evening"].outputs)}
    for a, b in ((way, node["Toward"].inputs[0]), (node["Toward"].outputs["Value"], node["Side"].inputs["Value"]), (z, node["Low"].inputs["Value"]),
                 (node["Side"].outputs[0], node["Band"].inputs[0]), (node["Low"].outputs[0], node["Band"].inputs[1]),
                 (node["Band"].outputs[0], node["Dusk"].inputs[0]), (z, node["Ember"].inputs[0]), (sky, node["Gray"].inputs[0]),
                 (node["Ember"].outputs[0], node["Shine"].inputs[0]), (node["Gray"].outputs[0], node["Shine"].inputs["Scale"]),
                 (node["Dusk"].outputs[0], mix["Factor_Float"]), (sky, mix["A_Color"]), (node["Shine"].outputs[0], mix["B_Color"])):
        tree.links.new(a, b)
    return mix["Result_Color"]


def set_afterglow(world):
    """As strong as it is at that time, and where the sun is."""
    darken_dusk(world)
    sun, nodes = next(iter(skies(world)), None), world.node_tree.nodes
    if sun and nodes.get("Dusk") and nodes.get("Toward"):
        nodes["Dusk"].inputs[1].default_value = float(numpy.interp(math.degrees(sun.sun_elevation), (-10, -7, -5, -3, 0, 4, 9), (0, 0.4, 0.75, 0.9, 0.75, 0.3, 0)))
        nodes["Toward"].inputs[1].default_value = math.sin(sun.sun_rotation), math.cos(sun.sun_rotation), 0


def draw_clouds(tree, bg, much, other=0):
    """A layer of thin clouds, which seem narrower toward the horizon. They leave out the sun, so that it goes on shining."""
    nodes = tree.nodes
    if not nodes.get("Cover"):
        if not (nodes.get("Apart") and nodes.get("Side") and nodes.get("Gray") and bg.inputs["Color"].links):
            raise Fail("this world has a sky of its own; write world sky 24 clouds .4 in a new file, or clouds as its nodes")
        sky, node = bg.inputs["Color"].links[0].from_socket, {}
        for i, (name, kind) in enumerate((("Aloft", "Math"), ("Farther", "Math"), ("Ceiling", "VectorMath"), ("Wind", "Mapping"), ("Clouds", "TexNoise"),
                                          ("Sunward", "VectorMath"), ("Behind", "TexNoise"), ("Slope", "Math"), ("Sunlit", "MapRange"), ("Reach", "Math"),
                                          ("Lit", "Math"), ("Lining", "Mix"), ("Tinted", "VectorMath"), ("Cover", "MapRange"), ("Away", "VectorMath"),
                                          ("Gap", "MapRange"), ("Horizon", "MapRange"), ("Open", "Math"), ("Thick", "Math"), ("Sky with clouds", "Mix"))):
            node[name] = n = nodes.new("ShaderNode" + kind)
            n.name = n.label = name
            n.location = (bg.location.x - 180 * (10 - i % 10), bg.location.y - 840 - 380 * (i // 10))
        node["Aloft"].operation, node["Farther"].operation, node["Slope"].operation, node["Reach"].operation = "ADD", "DIVIDE", "SUBTRACT", "MULTIPLY_ADD"
        node["Aloft"].inputs[1].default_value, node["Farther"].inputs[0].default_value = 0.09, 1
        node["Ceiling"].operation, node["Sunward"].operation, node["Tinted"].operation, node["Away"].operation = "SCALE", "ADD", "SCALE", "DOT_PRODUCT"
        for name in ("Lit", "Open", "Thick"):
            node[name].operation = "MULTIPLY"
        for name in ("Lining", "Sky with clouds"):
            node[name].data_type = "RGBA"
        node["Wind"].inputs["Scale"].default_value = 0.42, 1, 0
        for name in ("Clouds", "Behind"):
            for key, v in (("Scale", 1.15), ("Detail", 9), ("Roughness", 0.56), ("Lacunarity", 2.1), ("Distortion", 0.35)):
                node[name].inputs[key].default_value = v
        for name, values in (("Sunlit", (-0.035, 0.05, 0, 1)), ("Gap", (0.985, 0.998, 1, 0)), ("Horizon", (0, 0.1, 0.25, 1))):
            for key, v in zip(("From Min", "From Max", "To Min", "To Max"), values):
                node[name].inputs[key].default_value = v
        for name in ("Cover", "Gap", "Horizon"):
            node[name].interpolation_type = "SMOOTHSTEP"
        way, z = nodes["Apart"].inputs[0].links[0].from_socket, nodes["Apart"].outputs[2]
        lining, final = ({s.identifier: s for s in (*node[n].inputs, *node[n].outputs)} for n in ("Lining", "Sky with clouds"))
        for a, b in ((z, node["Aloft"].inputs[0]), (node["Aloft"].outputs[0], node["Farther"].inputs[1]), (way, node["Ceiling"].inputs[0]),
                     (node["Farther"].outputs[0], node["Ceiling"].inputs["Scale"]), (node["Ceiling"].outputs[0], node["Wind"].inputs["Vector"]),
                     (node["Wind"].outputs[0], node["Clouds"].inputs["Vector"]), (node["Wind"].outputs[0], node["Sunward"].inputs[0]),
                     (node["Sunward"].outputs[0], node["Behind"].inputs["Vector"]), (node["Clouds"].outputs[0], node["Slope"].inputs[0]),
                     (node["Behind"].outputs[0], node["Slope"].inputs[1]), (node["Slope"].outputs[0], node["Sunlit"].inputs["Value"]),
                     (nodes["Side"].outputs[0], node["Reach"].inputs[0]), (node["Sunlit"].outputs[0], node["Lit"].inputs[0]),
                     (node["Reach"].outputs[0], node["Lit"].inputs[1]), (node["Lit"].outputs[0], lining["Factor_Float"]),
                     (lining["Result_Color"], node["Tinted"].inputs[0]), (nodes["Gray"].outputs[0], node["Tinted"].inputs["Scale"]),
                     (node["Clouds"].outputs[0], node["Cover"].inputs["Value"]), (way, node["Away"].inputs[0]),
                     (node["Away"].outputs["Value"], node["Gap"].inputs["Value"]), (z, node["Horizon"].inputs["Value"]),
                     (node["Gap"].outputs[0], node["Open"].inputs[0]), (node["Horizon"].outputs[0], node["Open"].inputs[1]),
                     (node["Cover"].outputs[0], node["Thick"].inputs[0]), (node["Open"].outputs[0], node["Thick"].inputs[1]),
                     (node["Thick"].outputs[0], final["Factor_Float"]), (sky, final["A_Color"]), (node["Tinted"].outputs[0], final["B_Color"]),
                     (final["Result_Color"], bg.inputs["Color"])):
            tree.links.new(a, b)
    much = min(max(much, 0), 1)
    begin = float(numpy.interp(much, (0, 0.05, 0.2, 0.4, 0.6, 0.8, 1), (1, 0.62, 0.55, 0.49, 0.44, 0.38, 0.2)))
    for key, v in zip(("From Min", "From Max", "To Min", "To Max"), (begin, begin + 0.2, 0, 0.92 if much else 0)):
        nodes["Cover"].inputs[key].default_value = v
    nodes["Wind"].inputs["Location"].default_value = 3.7 + 11.3 * other, 1.9 + 5.7 * other, 0
    nodes["Wind"].inputs["Rotation"].default_value = 0, 0, 0.35 + 0.9 * other


def light_clouds(world):
    """White by day, gold in the evening, and pink from below when the sun has gone down, but only on its side of the sky."""
    sun, nodes = next(iter(skies(world)), None), world.node_tree.nodes
    if not sun or not nodes.get("Cover"):
        return
    high, turn = math.degrees(sun.sun_elevation), sun.sun_rotation
    lit = [numpy.interp(high, (-8, -5, -3, -1, 2, 8, 20), v) for v in (
        (0.7, 1.15, 1.75, 2.3, 2.5, 2.5, 2.5), (0.68, 0.8, 0.95, 1.2, 1.55, 2.0, 2.4), (0.8, 0.85, 0.8, 0.75, 0.95, 1.6, 2.3))]
    dim = [numpy.interp(high, (-8, -3, 0, 8, 20), v) for v in ((0.55, 0.62, 0.8, 1.0, 1.3), (0.6, 0.6, 0.72, 0.98, 1.33), (0.75, 0.74, 0.8, 1.04, 1.4))]
    for s in nodes["Lining"].inputs:
        if s.identifier in ("A_Color", "B_Color"):
            s.default_value = [float(v) for v in (dim if s.identifier == "A_Color" else lit)] + [1]
    least = float(numpy.interp(high, (0, 8), (0.05, 1)))
    nodes["Reach"].inputs[1].default_value, nodes["Reach"].inputs[2].default_value = 1 - least, least
    level = math.cos(sun.sun_elevation)
    toward = math.sin(turn) * level, math.cos(turn) * level, math.sin(sun.sun_elevation)
    nodes["Away"].inputs[1].default_value = toward
    ahead = Vector((toward[0], toward[1], 0))
    ahead.rotate(Euler((0, 0, nodes["Wind"].inputs["Rotation"].default_value[2])))
    nodes["Sunward"].inputs[1].default_value = ahead.x * 0.07, ahead.y * 0.07, 0


MENU_DEFAULTS = []


def compose(scene, tree):
    """Makes a node group the one that every picture of the scene goes through."""
    if not hasattr(scene, "compositing_node_group"):
        raise Fail("compositor node groups need Blender 5 or newer")
    scene.compositing_node_group = tree


def lens(scene, much):
    """What a real lens and film do to a picture: lights glow a little, the corners are darker, and there is some grain."""
    old = bpy.data.node_groups.get("Lens")
    now = getattr(scene, "compositing_node_group", None)
    if now not in (None, old):
        raise Fail("the pictures of this scene already go through the node group '%s'" % now.name)
    if old is not None:
        bpy.data.node_groups.remove(old)
    if much <= 0:
        return
    tree = bpy.data.node_groups.new("Lens", "CompositorNodeTree")
    compose(scene, tree)
    tree.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    picture, glow, place, away, corners, film, grain, both, dim, end = (tree.nodes.new(n) for n in (
        "CompositorNodeRLayers", "CompositorNodeGlare", "CompositorNodeImageCoordinates", "ShaderNodeVectorMath", "ShaderNodeMath",
        "ShaderNodeTexWhiteNoise", "ShaderNodeMath", "ShaderNodeMath", "ShaderNodeVectorMath", "NodeGroupOutput"))
    for key, v in (("Type", "Bloom"), ("Quality", "High"), ("Smoothness", 0.5), ("Clamp", True), ("Strength", min(0.13 * much, 1)), ("Saturation", 0.3), ("Size", 0.55)):
        glow.inputs[key].default_value = v
    fit_glow(scene)
    away.operation, dim.operation, film.noise_dimensions = "DOT_PRODUCT", "SCALE", "2D"
    corners.operation = grain.operation = "MULTIPLY_ADD"
    both.operation = "MULTIPLY"
    corners.inputs[1].default_value, corners.inputs[2].default_value = -0.2 * min(much, 3), 1
    grain.inputs[1].default_value, grain.inputs[2].default_value = 0.05 * much, 1 - 0.025 * much
    for a, b in ((picture.outputs["Image"], glow.inputs["Image"]), (picture.outputs["Image"], place.inputs[0]),
                 (place.outputs["Uniform"], away.inputs[0]), (place.outputs["Uniform"], away.inputs[1]), (away.outputs["Value"], corners.inputs[0]),
                 (place.outputs["Pixel"], film.inputs["Vector"]), (film.outputs["Value"], grain.inputs[0]), (corners.outputs[0], both.inputs[0]),
                 (grain.outputs[0], both.inputs[1]), (glow.outputs["Image"], dim.inputs[0]), (both.outputs[0], dim.inputs["Scale"]),
                 (dim.outputs[0], end.inputs[0])):
        tree.links.new(a, b)
    arrange(tree)


def fit_glow(scene):
    """Only what is burnt out in the picture glows, and a bright sky in a window not more than a lamp: as haze it would
    lie over everything."""
    tree = bpy.data.node_groups.get("Lens")
    for n in tree.nodes if tree else ():
        if n.bl_idname == "CompositorNodeGlare" and "Maximum" in n.inputs:
            white = 2**-scene.view_settings.exposure
            n.inputs["Threshold"].default_value, n.inputs["Maximum"].default_value = 4 * white, 14 * white


def bunch_light(scene):
    """Light that glass and drinks bunch up behind them, as it really is. Through a pane it keeps falling the quick way."""
    panes = set()
    for ob in scene.objects:
        size = sorted(ob.dimensions)
        if ob.type == "MESH" and size[0] < 0.03 * size[1]:
            panes |= {s.material for s in ob.material_slots}
    for mat in bpy.data.materials:
        clear = mat.node_tree and mat.node_tree.nodes.get("Light through")
        if clear and mat not in panes and clear.outputs[0].links:
            tree, mix = mat.node_tree, clear.outputs[0].links[0].to_node
            glass, end = mix.inputs[1].links[0].from_socket, mix.outputs[0].links[0].to_socket
            way = mix.inputs[0].links[0].from_node
            for n in (mix, clear, way):
                tree.nodes.remove(n)
            tree.links.new(glass, end)
    c = scene.cycles
    c.caustics_refractive = c.caustics_reflective = True
    c.blur_glossy, c.sample_clamp_indirect = 0, 0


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
    """(r, z) profile around Z. Radius 0 closes into a single vertex, and a profile that ends where it began into a ring."""
    verts, faces, rings = [], [], []
    for k, (r, z) in enumerate(points):
        if 2 < k == len(points) - 1 and tuple(points[0]) == (r, z):
            rings.append(rings[0])
            continue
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


def tapered(bottom, top, height, sides):
    """A cylinder or cone around Z with a corner on +X. A radius of 0 makes a tip."""
    verts, faces, rings = [], [], []
    for r, z in ((bottom, -height / 2), (top, height / 2)):
        if r < 1e-9:
            rings.append([len(verts)] * sides)
            verts.append((0, 0, z))
            continue
        rings.append(list(range(len(verts), len(verts) + sides)))
        verts += [(r * math.cos(math.tau * i / sides), r * math.sin(math.tau * i / sides), z) for i in range(sides)]
        faces.append(rings[-1])
    a, b = rings
    for i in range(sides):
        j = (i + 1) % sides
        faces.append(list(dict.fromkeys([a[i], a[j], b[j], b[i]])))
    return verts, faces


def lying(d):
    """The matrix that lays a shape made along Z along another axis, or the other way round."""
    m = {"x": ((0, 0, 1), (1, 0, 0), (0, 1, 0)), "y": ((1, 0, 0), (0, 0, 1), (0, -1, 0)), "z": ((1, 0, 0), (0, 1, 0), (0, 0, 1))}
    m = Matrix(m[d.get("axis", "z")])
    return m @ Matrix(((-1, 0, 0), (0, 1, 0), (0, 0, -1))) if d.get("back") else m


def to_axis(bm, d):
    m = lying(d)
    for v in bm.verts:
        v.co = m @ v.co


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


def leaf(length, width):
    """A leaf from its stem at 0 0 0 along +X, folded along its middle and bent down to its tip."""
    rows, across = 14, numpy.linspace(-1, 1, 7)
    t = numpy.linspace(0, 1, rows + 1)
    wide = t**0.6 * (1 - t) ** 0.8
    wide *= width / 2 / wide.max()
    way = numpy.radians(14 - 60 * (t[1:] + t[:-1]) / 2)
    x = numpy.concatenate([[0], numpy.cos(way).cumsum()]) * length / rows
    z = numpy.concatenate([[0], numpy.sin(way).cumsum()]) * length / rows
    verts = [(0, 0, 0)]
    for i in range(1, rows):
        fold = 0.35 * (numpy.hypot(across, 0.2) - 0.2) * wide[i]
        verts += [(x[i], a * wide[i], z[i] + f) for a, f in zip(across, fold)]
    verts.append((x[-1], 0, z[-1]))
    n, last = len(across), len(verts) - 1
    faces = [(0, 1 + j, 2 + j) for j in range(n - 1)]
    faces += [(a, a + n, a + n + 1, a + 1) for i in range(rows - 2) for j in range(n - 1) for a in [1 + i * n + j]]
    faces += [(a, last, a + 1) for j in range(n - 1) for a in [1 + (rows - 2) * n + j]]
    return verts, faces


def prism(points, height, axis):
    """A flat outline pushed along an axis, centered on it."""
    n, h = len(points), height / 2
    place = {"z": lambda a, b, c: (a, b, c), "y": lambda a, b, c: (a, c, b), "x": lambda a, b, c: (c, a, b)}[axis]
    verts = [place(a, b, c) for c in (-h, h) for a, b in points]
    faces = [list(range(n)), list(range(n, 2 * n))] + [[i, (i + 1) % n, n + (i + 1) % n, n + i] for i in range(n)]
    return verts, faces


def round_sides(kind, d):
    """How many sides a round shape has if the text doesn't say: more for large ones, which are seen from closer."""
    if kind == "lathe":
        r = max(abs(p[0]) for p in d["points"])
    else:
        r = max(d["r"]) if d.get("r") else max(d["size"][:2]) / 2 if d.get("size") else 1
    return (32 if r <= 1 else 64 if r < 4 else 128) * (4 if FINE and kind != "sphere" else 2 if FINE else 1)


def make_mesh(spec, solid=False):
    """The mesh of a shape around its own origin; `solid` closes profiles that end away from the axis."""
    kind, d = spec["kind"], spec["data"]
    if kind in GROWN:
        return grown(kind, d, label(spec))
    if kind == "fill":
        return contents(spec)
    if kind == "leaf":
        parts = Parts()
        verts, faces, place = blade(*[*(d.get("size") or [0.2, 0.1]), 0.1][:2])
        parts.add(verts, faces, 0, 0.0, place)
        return parts.mesh(label(spec))
    radii = d.get("r")
    sides = [int(s) for s in d.get("sides", [])]
    side = sides[0] if sides else round_sides(kind, d)
    me = bpy.data.meshes.new(label(spec))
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
        r = radii[0] if radii else 1
        bmesh.ops.create_circle(bm, cap_ends=True, segments=max(side, 3), radius=r, matrix=identity, calc_uvs=True)
    elif kind == "sphere":
        rings = sides[1] if len(sides) > 1 else max(side // 2, 3)
        r = radii[0] if radii else 1
        if side > 128:
            # Blender's own leaves a seam open if there are many. And fewer rings do, as it is usually for grooves.
            rings = sides[1] if len(sides) > 1 else 64
            turn = [math.pi * i / rings for i in range(1, rings)]
            raw = revolve([(0, -r), *((r * math.sin(a), -r * math.cos(a)) for a in turn), (0, r)], side)
        else:
            bmesh.ops.create_uvsphere(bm, u_segments=max(side, 3), v_segments=rings, radius=r, matrix=identity, calc_uvs=True)
    elif kind == "icosphere":
        if sides and side > 6:
            raise Fail("icosphere sides is the subdivision level, 1 to 6")
        r = radii[0] if radii else 1
        bmesh.ops.create_icosphere(bm, subdivisions=sides[0] if sides else 2, radius=r, matrix=identity, calc_uvs=True)
    elif kind in ("cylinder", "cone") and radii:
        top = radii[1] if len(radii) > 1 else radii[0] if kind == "cylinder" else 0
        raw = tapered(radii[0], top, d["h"], max(side, 3))
    elif kind in ("cylinder", "cone"):
        top = d.get("top", 1 if kind == "cylinder" else 0)
        bmesh.ops.create_cone(bm, cap_ends=True, segments=max(side, 3), radius1=1, radius2=top, depth=2, matrix=identity, calc_uvs=True)
    elif kind == "monkey":
        bmesh.ops.create_monkey(bm, matrix=identity, calc_uvs=True)
    elif kind == "torus":
        # `hole` is the hole's width as a share of the whole.
        hole = min(max(d.get("hole", 0.6), 0), 0.99)
        minor = (1 - hole) / 2
        major, minor = radii or (1 - minor, minor)
        raw = torus(major, minor, max(side, 3), sides[1] if len(sides) > 1 else max(side // 2, 3) if sides else 16)
    elif kind == "lathe":
        points = d["points"]
        if d.get("closed", solid) and points[0] != points[-1]:
            points = [[0, points[0][1]], *points, [0, points[-1][1]]]
            points = [p for i, p in enumerate(points) if i == 0 or p != points[i - 1]]
        raw = revolve(points, max(side, 3))
    elif kind == "prism":
        if len(d["points"]) < 3:
            raise Fail("prism needs at least 3 points")
        raw = prism(d["points"], d.get("height", 1), d.get("axis", "z"))
    elif kind == "leaf":
        long, wide = [*(d.get("size") or [1]), 0][:2]
        raw = leaf(long, wide or long * 0.4)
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
        if kind != "leaf" and (kind != "mesh" or len(raw[1]) > 1):
            outward(bm)
        box_uv(bm)
    axis = d.get("axis", "z") if kind != "prism" else "z"
    if axis != "z" or d.get("back"):
        to_axis(bm, d)
    bm.to_mesh(me)
    bm.free()
    size = d.get("size") if kind != "leaf" else None
    if size and kind in ("cylinder", "cone", "torus") and len(size) == 2:
        size = {"x": [size[1], size[0], size[0]], "y": [size[0], size[1], size[0]], "z": [size[0], size[0], size[1]]}[axis]  # width x height
    if size and kind in ("plane", "circle") and len(size) == 2 and axis != "z":
        size = [0, *size] if axis == "x" else [size[0], 0, size[1]]
    box_fit(me, size)
    if kind == "torus" and size and len(size) == 3:
        me.update()
    return me


def is_liquid(spec):
    """Whether the first material is smooth like a drink, and not like soil."""
    first = next(iter(spec.get("mats") or [None]), None)
    mat = material(first)
    skin = next((n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None) if mat and mat.node_tree else None
    if skin is None:
        return False
    return (mat.roughness if skin.inputs["Roughness"].is_linked else skin.inputs["Roughness"].default_value) < 0.3


def contents(spec):
    """What is in a vessel: all of its inside up to that height, a hair's breadth into its wall, so that no air is between
    them. A liquid stands a bit higher at the wall."""
    deep, under = spec["data"]["depth"], spec["copies"][0]["parent"]
    holder = bpy.data.objects.get(under or "")
    if under and holder is None and ERRORS:
        return bpy.data.meshes.new(label(spec))  # what is wrong with the vessel is said already
    if holder is None or holder.type != "MESH":
        raise Fail("fill goes under what it is in, indented, or names it: fill Glass %s" % ("%g%%" % (100 * deep["full"]) if isinstance(deep, dict) else short(deep)))
    bm = bmesh.new()
    bm.from_mesh(holder.data)
    if spec.get("stretched"):
        bm.transform(Matrix.Diagonal((*holder.scale, 1)))
        if holder.matrix_basis.is_negative:
            bmesh.ops.reverse_faces(bm, faces=bm.faces)
    bm.normal_update()
    b = box(numpy.array([v.co[:] for v in bm.verts]))
    tree, size = BVHTree.FromBMesh(bm), float((b[1] - b[0]).max())
    bm.faces.ensure_lookup_table()
    # From above, where it goes the deepest: the middle of a mug is not the middle of it with its handle.
    floors = [tree.ray_cast(Vector((*(b[0] + (b[1] - b[0]) * (u, v, 1))[:2], b[1][2] + size)), Vector((0, 0, -1)))
              for u in (0.5, 0.35, 0.65) for v in (0.5, 0.35, 0.65)]
    floors = sorted((h for h in floors if h[0] is not None and b[0][2] + 1e-6 * size < h[0].z < b[1][2] - 1e-3 * size), key=lambda h: h[0].z)
    if not floors:
        bm.free()
        raise Fail("'%s' has no hollow that is open at the top" % holder.name)
    low, start = floors[0][0].z, bm.faces[floors[0][2]]

    def below(level):
        """The faces that a drink of this height touches, and whether it stays in."""
        seen, todo = {start}, [start]
        while todo:
            for e in todo.pop().edges:
                if min(v.co.z for v in e.verts) < level - 1e-7 * size:
                    new = [f for f in e.link_faces if f not in seen]
                    seen.update(new)
                    todo += new
        return seen, min(v.co.z for f in seen for v in f.verts)

    def most(more):
        """How deep it can be before it runs over, and no more than this."""
        less = 0.0
        for _ in range(24):
            mid = (less + more) / 2
            less, more = (mid, more) if inside(below(low + mid)[1]) else (less, mid)
        return less

    inside = lambda z: z > b[0][2] + 1e-6 * size
    full = deep["full"] if isinstance(deep, dict) else None
    if full:
        # That much of what it holds: a bottle that is two thirds full has little air under its shoulders.
        whole = most(b[1][2] - low)
        tris = numpy.array([[f.verts[0].co, *(v.co for v in f.verts[i : i + 2])] for f in below(low + whole)[0] for i in range(1, len(f.verts) - 1)])
        u, v = (tris[:, i, :2] - tris[:, 0, :2] for i in (1, 2))
        over, high = 0.5 * (u[:, 0] * v[:, 1] - u[:, 1] * v[:, 0]), numpy.sort(tris[:, :, 2], axis=1)

        def holds(level):
            """What is in it up to there: how much of the floor and the walls lies below, and how far."""
            a, c, e = (level - high).T
            some = a**3 / numpy.maximum(3 * (a - c) * (a - e), 1e-30)
            most_of = (a + c + e) / 3 + numpy.maximum(-e, 0) ** 3 / numpy.maximum(3 * (a - e) * (c - e), 1e-30)
            return float((over * numpy.select([a <= 0, e >= 0, c >= 0], [0 * a, (a + c + e) / 3, most_of], some)).sum())

        deep, more, much = 0.0, 0.97 * whole, min(full, 1) * holds(low + whole)
        for _ in range(30):
            mid = (deep + more) / 2
            deep, more = (mid, more) if holds(low + mid) < much else (deep, mid)
    wall, lowest = below(low + deep)
    if inside(lowest) and lowest < low - 1e-6 * size:
        low = lowest
        wall, lowest = below(low + deep)
    if not inside(lowest):
        deep = most(deep)
        bm.free()
        raise Fail("'%s' is only %s deep inside" % (holder.name, short(deep)))
    level = low + deep
    bmesh.ops.delete(bm, geom=[f for f in bm.faces if f not in wall], context="FACES")
    bmesh.ops.bisect_plane(bm, geom=[*bm.verts, *bm.edges, *bm.faces], dist=1e-7 * size, plane_co=(0, 0, level), plane_no=(0, 0, 1), clear_outer=True)
    bm.normal_update()
    edge = [e for e in bm.edges if len(e.link_faces) == 1]
    rim = {v for e in edge for v in e.verts}
    around, after = [], {}
    for e in edge:
        for v in e.verts:
            after.setdefault(v, []).append(e.other_vert(v))
    v, last = (edge[0].verts[0], None) if edge else (None, None)
    while v is not None and v not in around[:1] and len(around) < len(rim):
        around.append(v)
        v, last = next((w for w in after[v] if w != last and w not in around[1:]), None), v
    if len(around) != len(rim) or any(len(w) != 2 for w in after.values()):
        bm.free()
        raise Fail("what is in '%s' would have no single round surface there" % holder.name)
    middle = sum((v.co for v in around), Vector()) / len(around)
    wide = sum((v.co - middle).length for v in around) / len(around)
    hair = min(max(0.005 * wide, 2e-5), 2e-3)
    to = {}
    for v in bm.verts:
        out = -v.normal
        if v in rim:
            out.z = 0
            out = out.normalized() if out.length > 1e-6 else (v.co - middle).normalized()
        to[v] = v.co + out * hair, out
    up = min(0.0016, 0.05 * wide) if is_liquid(spec) else 0
    rings = [around]
    for v, (co, _) in to.items():
        v.co = co
    if up:
        far, rows = min(0.008, 0.4 * wide), 9 if FINE else 5
        wall = []
        for v in around:
            lean = sum((f.normal.z for f in v.link_faces), 0.0) / max(len(v.link_faces), 1)
            wall.append(v.co + Vector((0, 0, up)) + to[v][1] * up * min(max(lean, -1), 1))
        for i in range(rows + 1):
            off = far * (i / rows) ** 1.5
            rise = up * (math.exp(-off / (0.25 * far)) - math.exp(-4)) / (1 - math.exp(-4))
            rings.append([bm.verts.new((*(p + (middle - p).normalized() * off)[:2], level + rise)) for p in wall])
    n = len(around)
    for a, c in zip(rings, rings[1:]):
        for i in range(n):
            bm.faces.new((a[i], a[(i + 1) % n], c[(i + 1) % n], c[i]))
    bm.faces.new(rings[-1])
    outward(bm)
    bm.verts.index_update()
    me = bpy.data.meshes.new(label(spec))
    me.from_pydata([v.co[:] for v in bm.verts], [], [[v.index for v in f.verts] for f in bm.faces])
    bm.free()
    flat_uv(me)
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


def set_data(data, d):
    """The settings of a camera, a light, a text or a tube that are written down."""
    size = d.get("size")
    if isinstance(data, bpy.types.Camera):
        if "lens" in d:
            data.type, data.lens = "PERSP", d["lens"]
        if "ortho" in d:
            data.type, data.ortho_scale = "ORTHO", d["ortho"]
        if "clip" in d:
            data.clip_start, data.clip_end = d["clip"]
        if "shift" in d:
            data.shift_x, data.shift_y = d["shift"]
        if "blades" in d:
            data.dof.aperture_blades = int(d["blades"])
        if "dof" in d:
            data.dof.use_dof = True
            sharp = d["dof"][0]
            data.dof.focus_object = bpy.data.objects.get(sharp) if isinstance(sharp, str) else None
            if not isinstance(sharp, str):
                data.dof.focus_distance = sharp
            data.dof.aperture_fstop = d["dof"][1]
    elif isinstance(data, bpy.types.Light):
        if "strength" in d:
            data.energy = d["strength"]
        if "color" in d:
            data.color = d["color"][:3]
        if ("cone" in d or "blend" in d) and data.type != "SPOT":
            raise Fail("only a spot light has cone and blend")
        if "cone" in d:
            data.spot_size = math.radians(d["cone"])
        if "blend" in d:
            data.spot_blend = d["blend"]
        if "spread" in d:
            if data.type != "AREA":
                raise Fail("only an area light has a spread")
            data.spread = math.radians(d["spread"])
        if size and data.type == "AREA":
            data.size = size[0]
            if len(size) > 1:
                data.shape, data.size_y = "RECTANGLE", size[1]
            if data.node_tree and data.node_tree.nodes.get("Softbox"):
                softbox(data)
        elif size and data.type == "SUN":
            data.angle = math.radians(size[0])
        elif size:
            data.shadow_soft_size = size[0]
    elif isinstance(data, bpy.types.TextCurve):
        if "body" in d:
            data.body = d["body"]
        if size:
            data.size = size[0]
        if "align" in d:
            data.align_x = find_enum(data.bl_rna.properties["align_x"], d["align"]) or "CENTER"
        if "font" in d:
            path = os.path.join(BASE, d["font"])
            if not os.path.isfile(path):
                raise Fail("font file not found: %s" % path)
            data.font = bpy.data.fonts.load(path)
    if isinstance(data, bpy.types.Curve):
        for key, attr in (("extrude", "extrude"), ("bevel", "bevel_depth"), ("radius", "bevel_depth")):
            if key in d:
                setattr(data, attr, d[key])


def softbox(light):
    """As bright as before, but more so in its middle than at its edges, like a real lamp behind cloth: glass, metal and
    ice show it. (Eevee has no such lights and leaves it out.)"""
    light.use_nodes = True
    tree = light.node_tree
    glow = next((n for n in tree.nodes if n.type == "EMISSION"), None)
    if not glow:
        return
    nodes = [tree.nodes.get(n) for n in ("Where", "From Middle", "Softbox")]
    if not all(nodes):
        nodes = [tree.nodes.new(t) for t in ("ShaderNodeNewGeometry", "ShaderNodeVectorMath", "ShaderNodeMapRange")]
        for n, name, x in zip(nodes, ("Where", "From Middle", "Softbox"), (-640, -440, -240)):
            n.name, n.location = name, (x, 300)
        nodes[1].operation, nodes[2].interpolation_type = "DISTANCE", "SMOOTHSTEP"
        tree.links.new(nodes[0].outputs["Parametric"], nodes[1].inputs[0])
        tree.links.new(nodes[1].outputs["Value"], nodes[2].inputs["Value"])
        tree.links.new(nodes[2].outputs["Result"], glow.inputs["Strength"])
    nodes[1].inputs[1].default_value = (0.5, 0.5, 0)
    middle, edge = (1.734, 0.26) if light.shape in ("DISK", "ELLIPSE") else (1.998, 0.3)  # 1 on average over the light
    for key, v in (("From Min", 0), ("From Max", 0.675), ("To Min", middle), ("To Max", edge)):
        nodes[2].inputs[key].default_value = v


def label(spec):
    """The name of the first copy, which is also that of the data."""
    return spec["copies"][0]["name"] if spec.get("copies") else spec["name"]


def make_data(spec):
    """The datablock of an object and its type-specific settings."""
    kind, d, name = spec["kind"], spec["data"], label(spec)
    if spec.get("solid"):
        return shaded(solid(spec), spec)
    if kind == "empty":
        return None
    if kind == "camera":
        cam = bpy.data.cameras.new(name)
        set_data(cam, {"lens": 50, **d})
        return cam
    if kind == "light":
        light = bpy.data.lights.new(name, d["light"].upper())
        if d["light"] in ("point", "spot"):
            light.shadow_soft_size = 0.05  # a bulb, with soft shadows
        set_data(light, {"strength": 3 if d["light"] == "sun" else 100, **d})
        if d["light"] == "area":
            softbox(light)
        return light
    if kind == "text":
        txt = bpy.data.curves.new(name, "FONT")
        txt.align_y = "CENTER"
        set_data(txt, {"align": "CENTER", **d})
        return txt
    if kind == "tube" and ("thick" in d or "flat" in d):
        return swelling(spec)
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
    return shaded(make_mesh(spec), spec)


def shaded(me, spec):
    """Smooth where the faces meet at less than the angle: as written, or 30 for round shapes."""
    angle = spec.get("smooth", spec.get("shade", 0))
    if angle:
        me.shade_smooth()
        if angle < 180:
            me.set_sharp_from_angle(angle=math.radians(angle))
    return me


# ------------------------------------------------------------ shapes that are never quite even: boards, pillows, plants, books

LEAVES = {}  # how many the plants have, by their names
LAND = set()  # the meshes of hills and meadows
GROWN = ("planks", "pillow", "plant", "branch", "tree", "book", "books", "room", "spoon", "fork", "knife", "napkin", "towel", "bush", "rock", "hills", "ice", "sofa")


class Parts:
    """Pieces that become one mesh, each with its material slot. The ready-made materials read a number that is
    different for each piece, and where on a leaf a point is."""

    def __init__(self):
        self.verts, self.faces, self.slots, self.piece, self.leaf, self.hem, self.count, self.leaves = [], [], [], [], [], [], 0, 0

    def add(self, verts, faces, slot=0, piece=0.0, leaf=None, hem=0.0):
        n = len(verts)
        self.verts.append(numpy.asarray(verts, dtype=numpy.float64))
        if isinstance(faces, numpy.ndarray):
            self.faces += (faces + self.count).tolist()
        else:
            self.faces += [tuple(i + self.count for i in f) for f in faces]
        self.slots += [slot] * len(faces) if isinstance(slot, int) else list(slot)
        self.piece.append(numpy.broadcast_to(piece, n))
        self.leaf.append(numpy.zeros((n, 3)) if leaf is None else leaf)
        self.hem.append(numpy.broadcast_to(hem, n))
        self.count += n

    def mesh(self, name):
        me = bpy.data.meshes.new(name)
        me.from_pydata(numpy.concatenate(self.verts).tolist(), [], self.faces)
        me.polygons.foreach_set("material_index", self.slots)
        for name, kind, key, data in ((".piece", "FLOAT", "value", self.piece), (".leaf", "FLOAT_VECTOR", "vector", self.leaf),
                                      (".hem", "FLOAT", "value", self.hem)):
            data = numpy.concatenate(data)
            if data.any():
                me.attributes.new(name, kind, "POINT").data.foreach_set(key, data.astype(numpy.float32).ravel())
        flat_uv(me)
        return me


def flat_uv(me):
    """UVs like those of `box_uv`, quickly for many faces."""
    me.uv_layers.new(name="UVMap").uv.foreach_set("vector", on_faces(me, coords(me))[0].astype(numpy.float32).ravel())


def on_faces(me, co):
    """Each corner of a face seen straight from its side; the point of each corner, and which corners a face has."""
    size, start = (numpy.empty(len(me.polygons), dtype=numpy.int32) for _ in range(2))
    me.polygons.foreach_get("loop_total", size)
    me.polygons.foreach_get("loop_start", start)
    of = numpy.empty(len(me.loops), dtype=numpy.int32)
    me.loops.foreach_get("vertex_index", of)
    axis = numpy.repeat(abs(normals(me)).argmax(axis=1), size)
    co, i = co[of], numpy.arange(len(of))
    return numpy.stack([co[i, numpy.where(axis == 0, 1, 0)], co[i, numpy.where(axis == 2, 1, 2)]], axis=1), of, start, size


def unit(v):
    return v / max(float(numpy.linalg.norm(v)), 1e-12)


def skin(line, thick, sides, flat=None):
    """A pipe along a line that gets thinner the way `thick` does, closed at both ends. `flat` is how high it is for its
    width."""
    p = numpy.asarray(line)
    way = numpy.diff(p, axis=0)
    way /= numpy.maximum(numpy.linalg.norm(way, axis=1, keepdims=True), 1e-12)
    u = unit(numpy.cross(way[0], (0, 0, 1) if abs(way[0][2]) < 0.9 else (1, 0, 0)))
    a = numpy.arange(sides) * math.tau / sides
    verts, n = [], len(p)
    for i, (at, r) in enumerate(zip(p, thick)):
        before, after = way[max(i - 1, 0)], way[min(i, n - 2)]
        to = unit(before + after)
        u = unit(u - to * (u @ to))  # carried along without turning
        ring = r * (numpy.cos(a)[:, None] * u + numpy.sin(a)[:, None] * numpy.cross(to, u) * (1 if flat is None else flat[i]))
        bend = unit(after - before)  # wider in a corner, so that both sides of it keep their thickness
        ring += (ring @ bend)[:, None] * bend * (min(1 / max(to @ after, 1e-3), 3) - 1)
        verts.append(at + ring)
    faces = [(i * sides + j, i * sides + (j + 1) % sides, (i + 1) * sides + (j + 1) % sides, (i + 1) * sides + j)
             for i in range(n - 1) for j in range(sides)]
    faces += [tuple(range(sides))[::-1], tuple(range((n - 1) * sides, n * sides))]
    return numpy.concatenate(verts), faces


def curve_through(values, at):
    """A round curve through values that are evenly spread over 0..1, and goes nowhere beyond them."""
    v, n = numpy.asarray(values, dtype=numpy.float64), len(values) - 1
    step, lean = numpy.diff(v), numpy.zeros(n + 1)
    for i in range(1, n):
        if step[i - 1] * step[i] > 0:
            lean[i] = 2 * step[i - 1] * step[i] / (step[i - 1] + step[i])
    lean[0], lean[n] = (step[0], step[0]) if n == 1 else (1.5 * step[0] - 0.5 * lean[1], 1.5 * step[-1] - 0.5 * lean[n - 1])
    i = numpy.minimum((at * n).astype(int), n - 1)
    t = at * n - i
    return (v[i] * (1 + 2 * t) * (1 - t) ** 2 + lean[i] * t * (1 - t) ** 2
            + v[i + 1] * t * t * (3 - 2 * t) + lean[i + 1] * t * t * (t - 1))


def swelling(spec):
    """A tube that gets thicker and thinner on its way, as a mesh."""
    d = spec["data"]
    if d.get("closed"):
        raise Fail("a tube whose ends meet has one radius")
    ob = bpy.data.objects.new("bench", make_data({**spec, "data": {"points": d["points"], "radius": 0}, "solid": None}))
    bench().collection.objects.link(ob)
    me = bpy.data.meshes.new_from_object(ob.evaluated_get(evaluate()))
    curve, p = ob.data, coords(me)
    bpy.data.objects.remove(ob)
    bpy.data.curves.remove(curve)
    bpy.data.meshes.remove(me)
    way = numpy.append(0, numpy.linalg.norm(numpy.diff(p, axis=0), axis=1).cumsum())
    if way[-1] <= 0:
        raise Fail("the points of the tube are all in one place")
    thick = numpy.array(d.get("thick", [1, 1]))
    n = len(thick) - 1
    more = numpy.linspace(0, way[-1], max(12 * n, 48) + 1)
    # Not so near to a corner that its inner side would fold.
    ahead = numpy.diff(p, axis=0) / numpy.maximum(numpy.diff(way), 1e-12)[:, None]
    half = numpy.arccos(numpy.clip((ahead[1:] * ahead[:-1]).sum(axis=1), -1, 1)) / 2
    for corner, wide in zip(way[1:-1], d["radius"] * numpy.tan(numpy.minimum(half, 1.4))):
        more = more[abs(more - corner) > wide * 1.02]
    at = numpy.unique((numpy.concatenate([more, way]) / way[-1]).round(6))
    line = numpy.stack([numpy.interp(at, way / way[-1], p[:, k]) for k in range(3)], axis=1)
    r, flat = numpy.maximum(curve_through(thick, at), 1e-4), d.get("flat")
    if flat:
        flat = numpy.maximum(curve_through(thick * flat, at), 1e-4) / r
    parts = Parts()
    parts.add(*skin(line, r * d["radius"], max(int(d.get("sides", [24])[0]), 3), flat))
    return shaded(parts.mesh(label(spec)), {"shade": 60})


def along(line, t):
    """The point and the direction at a share of a line's length."""
    p = numpy.asarray(line)
    i = min(int(t * (len(p) - 1)), len(p) - 2)
    f = t * (len(p) - 1) - i
    return p[i] * (1 - f) + p[i + 1] * f, unit(p[i + 1] - p[i])


def aside(way, angle, turn):
    """A direction that leaves another one by an angle, on the side that `turn` says."""
    u = unit(numpy.cross(way, (0, 0, 1) if abs(way[2]) < 0.95 else (1, 0, 0)))
    v = numpy.cross(way, u)
    return unit(way * math.cos(angle) + (u * math.cos(turn) + v * math.sin(turn)) * math.sin(angle))


GOLDEN = math.radians(137.5)  # from one leaf to the next around a stem


def grow(rnd, start, way, long, wild, up, n):
    """A line that wanders like a twig: `wild` is how much, `up` how it bends to the light."""
    line = [numpy.asarray(start, dtype=numpy.float64)]
    for _ in range(n):
        way = unit(way + wild * (rnd(3) * 2 - 1) + (0, 0, up))
        line.append(line[-1] + way * long / n)
    return line


def grown(kind, d, name):
    """The mesh of a shape that is different for each name, but always the same for one."""
    rnd = numpy.random.default_rng(int(d.get("seed", 0))).random
    parts = Parts()
    {"planks": planks, "pillow": pillow, "plant": plant, "branch": branch, "tree": tree, "book": book, "books": books, "room": room,
     "spoon": spoon, "fork": fork, "knife": knife, "napkin": napkin, "towel": towel, "bush": bush, "rock": rock, "hills": hills, "ice": ice, "sofa": sofa}[kind](parts, d, rnd)
    if kind in ("plant", "branch", "tree"):
        size = d["h"] / max(v[:, 2].max() for v in parts.verts)
        parts.verts = [v * size for v in parts.verts]
    if kind == "plant":
        LEAVES[name] = parts.leaves
    me = parts.mesh(name)
    if kind == "hills":
        LAND.add(me.name)
    return me


def planks(parts, d, rnd):
    """Boards side by side with their tops at height 0, and a bed under them, so that no light comes through the gaps."""
    w, l, h = [*d["size"], 0.02][:3]
    way = d.get("axis") or ("x" if w > l else "y")
    across, long = (l, w) if way == "x" else (w, l)
    gap, piece = d.get("gap", 0.002), d.get("long", 1.6 if long > 2.6 else 0)
    many = max(round((across + gap) / (d.get("wide", 0.14) + gap)), 1)
    woods = int(d.get("woods", 1))
    wide, deep = (across - (many - 1) * gap) / many, min(0.6 * h, 0.012)
    edge = min(0.0008, deep / 4, wide / 8)

    def board(x0, x1, y0, y1, low, high, edge, piece):
        corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        inner = [(x0 + edge, y0 + edge), (x1 - edge, y0 + edge), (x1 - edge, y1 - edge), (x0 + edge, y1 - edge)]
        levels = [(corners, low), (corners, high - edge), (inner, high)] if edge else [(corners, low), (corners, high)]
        verts = [(x, y, z) if way == "y" else (y, -x, z) for ring, z in levels for x, y in ring]
        faces = [(3, 2, 1, 0), tuple(range(len(verts) - 4, len(verts)))]
        faces += [(i + j, i + (j + 1) % 4, i + 4 + (j + 1) % 4, i + 4 + j) for i in range(0, len(verts) - 4, 4) for j in range(4)]
        parts.add(verts, faces, int(woods * float(rnd())) if woods > 1 else 0, piece)

    for i in range(many):
        x = -across / 2 + i * (wide + gap)
        ends = [-long / 2]
        if piece:
            y = ends[0] + piece * (0.25 + 0.9 * float(rnd()))
            while y < long / 2 - 0.2 * piece:
                ends.append(y)
                y += piece * (0.6 + 0.8 * float(rnd()))
        ends.append(long / 2 + gap)
        for a, b in zip(ends, ends[1:]):
            # No floor is perfectly level: each board catches the light a little differently.
            board(x, x + wide, a, b - gap, -deep, -0.0004 * float(rnd()), edge, 0.02 + 0.96 * float(rnd()))
    if h > deep:
        board(-across / 2, across / 2, -long / 2, long / 2, -h, -deep - 1e-4, 0, 0.5)


def standing(p, flat):
    """Points of a thing that lies, its thin way along Z, turned so that its thin way is another axis."""
    return {0: p[:, [2, 0, 1]], 1: p[:, [0, 2, 1]] * (1, -1, 1), 2: p}[flat]


class Sheet:
    """Cloth as a grid of points. It keeps its size, and what is too much of it lies in folds. `more` says how much
    longer it is at some places than the shape that it starts from."""

    def __init__(self, flat, goal=None, more=None):
        self.p, self.flat, self.goal, self.more = flat.copy(), flat, flat if goal is None else goal, more
        self.measure()

    def measure(self):
        self.old, (n, m), self.pairs = self.p.copy(), self.p.shape[:2], []
        for s in (0, 1):  # no point twice in one group
            u, v = (n - s) // 2 * 2, (m - s) // 2 * 2
            a, b, whole = slice(s, s + u, 2), slice(s + 1, s + 1 + u, 2), slice(None)
            self.pairs += [("along", (a, whole), (b, whole)), ("across", (whole, slice(s, s + v, 2)), (whole, slice(s + 1, s + 1 + v, 2))),
                           ("askew", (a, slice(0, -1)), (b, slice(1, None))), ("askew", (a, slice(1, None)), (b, slice(0, -1)))]
        self.rest = []
        for way, a, b in self.pairs:
            p, q = self.flat[a], self.flat[b]
            far = numpy.linalg.norm(q - p, axis=2)
            self.rest.append((far * (1 + self.more((p + q) / 2, way)) if self.more else far).astype(numpy.float32)[..., None])

    def finer(self):
        def between(p):
            q = numpy.empty((2 * p.shape[0] - 1, 2 * p.shape[1] - 1, 3), p.dtype)
            q[::2, ::2], q[1::2, ::2] = p, (p[1:] + p[:-1]) / 2
            q[:, 1::2] = (q[:, 2::2] + q[:, :-2:2]) / 2
            return q

        self.p, self.flat, self.goal = between(self.p), between(self.flat), between(self.goal)
        self.measure()

    def outward(self):
        """The normal at each point, as long as the cloth there is wide."""
        p, u, v, out = self.p, *(numpy.empty_like(self.p) for _ in range(3))
        u[1:-1], u[0], u[-1] = p[2:] - p[:-2], 2 * (p[1] - p[0]), 2 * (p[-1] - p[-2])
        v[:, 1:-1], v[:, 0], v[:, -1] = p[:, 2:] - p[:, :-2], 2 * (p[:, 1] - p[:, 0]), 2 * (p[:, -1] - p[:, -2])
        for x, y, z in ((1, 2, 0), (2, 0, 1), (0, 1, 2)):
            out[..., z] = u[..., x] * v[..., y] - u[..., y] * v[..., x]
        return out


def blown_up(sheets, seams, steps, push, thick=None, foam=0.0, held=0.0):
    """Blows cloth up until it is taut, sewn together at its seams. Foam inside holds it near its goal."""
    for _ in range(steps):
        now = push
        if thick:
            high = max(s.p[..., 2].max() for s in sheets) - min(s.p[..., 2].min() for s in sheets)
            now *= min(max(5 * (thick / high - 1) + 0.12, 0.05), 1)
        for s in sheets:
            out, p = s.outward(), s.p
            bend = numpy.zeros_like(p)
            bend[1:-1, 1:-1] = (p[2:, 1:-1] + p[:-2, 1:-1] + p[1:-1, 2:] + p[1:-1, :-2]) / 4 - p[1:-1, 1:-1]
            move = 0.88 * (p - s.old) + out * (now / math.sqrt(float((out * out).sum(axis=2).mean()) + 1e-20)) + 0.12 * bend
            s.old = p.copy()
            p += move
            if foam:
                p += foam * (s.goal - p)
        for _ in range(3):
            for s in sheets:
                for (way, a, b), rest in zip(s.pairs, s.rest):
                    a, b = s.p[a], s.p[b]
                    d = b - a
                    d *= (0.17 if way == "askew" else 0.5) * (1 - rest / numpy.sqrt(numpy.einsum("ijk,ijk->ij", d, d) + 1e-12)[..., None])
                    a += d
                    b -= d
            for (s, i), (t, j) in seams(sheets):
                both = (s.p[i] + t.p[j]) / 2
                s.p[i] = t.p[j] = both + held * (s.flat[i] - both)


def border(sheet):
    """The border of a sheet, once around, and the same points of one that lies mirrored under it."""
    n, m = sheet.p.shape[:2]
    i = numpy.array([*range(n - 1), *[n - 1] * (m - 1), *range(n - 1, 0, -1), *[0] * (m - 1)])
    j = numpy.array([*[0] * (n - 1), *range(m - 1), *[m - 1] * (n - 1), *range(m - 1, 0, -1)])
    return (i, j), (i, m - 1 - j)


def cloth_piece(w, l, cell, r):
    """Points of a flat piece with round corners."""
    x, y = numpy.meshgrid(*(numpy.linspace(-a / 2, a / 2, 2 * max(round(a / cell / 2), 4) + 1) for a in (w, l)), indexing="ij")
    p, q = numpy.maximum(abs(x) - w / 2 + r, 0) / r, numpy.maximum(abs(y) - l / 2 + r, 0) / r
    both = (p > 0) & (q > 0)
    far = numpy.where(both, numpy.sign(x) * (w / 2 - r + r * p * numpy.sqrt(1 - q * q / 2)), x)
    return numpy.stack([far, numpy.where(both, numpy.sign(y) * (l / 2 - r + r * q * numpy.sqrt(1 - p * p / 2)), y), 0 * x], axis=2).astype(numpy.float32)


def waves(x, y, rnd, short):
    """Slow unevenness, between about -1 and 1."""
    out = 0 * x
    for _ in range(7):
        a, f = math.tau * rnd(), math.tau / short * (0.5 + 1.1 * rnd())
        out = out + (0.5 + 0.5 * rnd()) * numpy.sin((x * math.cos(a) + y * math.sin(a)) * f + math.tau * rnd())
    return out / 3


def cord(line, r, turn=6):
    """A thin cord along a closed line."""
    ahead = numpy.roll(line, -1, axis=0) - numpy.roll(line, 1, axis=0)
    ahead /= numpy.linalg.norm(ahead, axis=1)[:, None] + 1e-12
    side = numpy.cross(ahead, (0, 0, 1))
    side /= numpy.linalg.norm(side, axis=1)[:, None] + 1e-12
    a, n = numpy.arange(turn) * math.tau / turn, len(line)
    ring = line[:, None] + r * (numpy.cos(a)[:, None] * side[:, None] + numpy.sin(a)[:, None] * numpy.cross(side, ahead)[:, None])
    return ring.reshape(-1, 3), [(i * turn + j, (i + 1) % n * turn + j, (i + 1) % n * turn + (j + 1) % turn, i * turn + (j + 1) % turn) for i in range(n) for j in range(turn)]


def sewn(sheets, rims):
    """Sheets that share their seams as points and faces; `rims` says which points of one are which of another."""
    start = numpy.cumsum([0] + [s.p[..., 0].size for s in sheets])
    same = numpy.arange(start[-1])
    number = {id(s): start[k] + numpy.arange(s.p[..., 0].size).reshape(s.p.shape[:2]) for k, s in enumerate(sheets)}
    for (s, i), (t, j) in rims:
        a, b = number[id(s)][i], number[id(t)][j]
        low = numpy.minimum(same[a], same[b])
        same[a], same[b] = low, low
    same = same[same]
    faces = numpy.concatenate([numpy.stack([n[:-1, :-1], n[1:, :-1], n[1:, 1:], n[:-1, 1:]], axis=2).reshape(-1, 4) for n in (number[id(s)] for s in sheets)])
    kept, index = numpy.unique(same, return_inverse=True)
    return numpy.concatenate([s.p.reshape(-1, 3) for s in sheets])[kept].astype(numpy.float64), index.reshape(-1)[faces].tolist()


def pillow(parts, d, rnd):
    """Two pieces of cloth sewn together and filled, with a cord around the seam."""
    size = [*(d.get("size") or [0.45])]
    size += [size[0]] * (2 - len(size)) + [0.32 * min(size)] * (3 - max(len(size), 2))
    flat = min(range(3), key=lambda i: size[i])  # the thin way; it stands or lies by its sizes
    thick = size.pop(flat)
    # The folds of cloth have their own size, so it is made as large as a real pillow.
    real = 0.48 / max(size)
    w, l = size[0] * real, size[1] * real
    p = cloth_piece(w, l, 0.024, 0.02)
    top, low = Sheet(p), Sheet(p[:, ::-1])
    edge = numpy.minimum(numpy.minimum(w / 2 - abs(p[..., 0]), l / 2 - abs(p[..., 1])) / 0.06, 1)
    for s, way in ((top, 1), (low, -1)):
        z = way * edge * 0.01 * (1 + waves(p[..., 0], p[..., 1], rnd, 0.45))
        s.p[..., 2] += z if way > 0 else z[:, ::-1]
        s.measure()

    def seams(sheets):
        i, j = border(top)
        return [((top, i), (low, j))]

    full = min(max(thick * real, 0.1), 0.24)
    for steps, push in ((60, 0.0008), (40, 0.0004), (20, 0.0002))[:3 if FINE else 2]:
        if steps < 60:
            top.finer()
            low.finer()
            for s in (top, low):
                s.p += (rnd(s.p.shape) - 0.5) * 0.0008
        blown_up((top, low), seams, steps, push, full)
    points, faces = sewn((top, low), seams(0))
    rim = top.p[border(top)[0]].astype(numpy.float64)
    b = box(points)
    fit = numpy.array([*size, thick]) / (b[1] - b[0])
    parts.add(standing((points - b.mean(axis=0)) * fit, flat), faces)
    ring, around_it = cord((rim - b.mean(axis=0)) * fit, 0.0032 * min(1 / real, 1.6) ** 0.5)
    parts.add(standing(ring, flat), around_it)


def cushion(size, r, high, rnd):
    """The cover of a seat: a piece above, one below and a band between, over foam. Its cloth puckers at the seams."""
    flat = min(range(3), key=lambda i: size[i])
    (w, l), h = [a for i, a in enumerate(size) if i != flat], size[flat]
    if flat == 1:
        l, w = w, l  # as `standing` turns it
        w, l = l, w
    r = min(max(r, 0.12 * h, 0.004), 0.3 * min(w, l))
    real = min(max(0.7 / max(w, l), 0.5), 1e3) if max(w, l) < 0.3 else 1
    w, l, h, r, high = (a * real for a in (w, l, h, r, high))
    r = min(r, 0.045)  # its edges are sewn: rounder ones look like foam
    cell = max(min(max(w, l) / 24, 0.034), math.sqrt(w * l / 1300))
    p, start = cloth_piece(w, l, cell, r), 100 * rnd(3)

    def gathered(mid, way):
        """More cloth than seam near the edges, in some places more than in others."""
        more = numpy.zeros(mid.shape[:2])
        for run, other, half, on in ((0, 1, l / 2, way != "across"), (1, 0, w / 2, way != "along")):
            for side in (-1, 1) if on else ():
                s = 13 * mid[..., run] + start[run] + 1.7 * side
                uneven = (0.55 + 0.9 * numpy.sin(s) * numpy.sin(0.43 * s + 1)).clip(0)
                more += uneven * numpy.exp(-(abs(side * half - mid[..., other]) / 0.07) ** 1.5) * (0.5 if way == "askew" else 1)
        return 0.008 + 0.1 * more

    def banded(mid, way):
        a = 9 * numpy.arctan2(mid[..., 1], mid[..., 0])
        return 0.008 + (0.03 * (0.6 + 0.8 * numpy.sin(a + start[2]) * numpy.sin(0.37 * a + 2)).clip(0) if way != "along" else 0)

    belly = ((1 - abs(2 * p[..., 0] / w) ** 2.6).clip(0) * (1 - abs(2 * p[..., 1] / l) ** 2.6).clip(0)) ** 0.7
    belly *= 1 + 0.35 * waves(p[..., 0], p[..., 1], rnd, 0.7)
    belly *= 0.4 * high / belly.max()  # the rest is the air's, see below
    up, zero = numpy.array([0, 0, 1], numpy.float32), 0 * p[..., 0]
    top = Sheet(p + up * (h / 2), (p + numpy.stack([zero, zero, h / 2 + belly], axis=2)).astype(numpy.float32), gathered)
    low = Sheet((p - up * (h / 2))[:, ::-1], (p - numpy.stack([zero, zero, h / 2 + 0.4 * belly], axis=2)).astype(numpy.float32)[:, ::-1], gathered)
    i = border(top)[0]
    rows = 2 * max(round(h / cell / 2), 1) + 1
    side = numpy.repeat(numpy.append(p[i], p[i][:1], axis=0)[None], rows, axis=0)
    side[..., 2] = numpy.linspace(h / 2, -h / 2, rows)[:, None]
    band = Sheet(side)
    out = band.outward()
    band.goal = (side + out / numpy.linalg.norm(out, axis=2)[..., None] * (0.3 * high * (1 - (2 * side[..., 2:] / h) ** 2))).astype(numpy.float32)
    band.more = banded
    band.measure()
    sheets = (top, low, band)

    def seams(_):
        (i, j), n = (border(top)[0], border(low)[1]), band.p.shape[1]
        every, last = numpy.arange(band.p.shape[0]), slice(None)
        return [((band, (last, 0)), (band, (last, n - 1))), ((top, i), (band, (0, numpy.arange(n - 1)))), ((low, j), (band, (len(every) - 1, numpy.arange(n - 1)))),
                ((band, (last, 0)), (band, (last, n - 1)))]

    for steps in (60, 40, 20)[:3 if FINE else 2]:
        if steps < 60:
            for s in sheets:
                s.finer()
                s.p += (rnd(s.p.shape) - 0.5) * 0.0006
        blown_up(sheets, seams, steps, 0.02 * 0.6 * high, None, 0.02, 0.12)
    points, faces = sewn(sheets, seams(0))
    cords = [cord(s.p[i].astype(numpy.float64), 0.0042) for s, i in ((top, border(top)[0]), (low, border(low)[1]))]
    for ring, round_it in cords:
        faces += [tuple(len(points) + i for i in f) for f in round_it]
        points = numpy.concatenate([points, ring])
    b = box(points)
    points[:, :2] = (points[:, :2] - b[:, :2].mean(axis=0)) * (w, l) / (b[1] - b[0])[:2]
    points[:, 2] *= numpy.where(points[:, 2] > 0, (h / 2 + high) / b[1][2], (h / 2 + 0.4 * high) / -b[0][2])
    return standing(points / real, flat), faces


def sofa(parts, d, rnd):
    """A sofa with loose cushions, or an armchair if it is narrow. It stands on height 0 and looks to -Y."""
    size = [*(d.get("size") or [])]
    w, l, h = size + [2.1, 0.92, 0.84][len(size):]
    big = min(max(h / 0.84, 0.3), 1.3)
    arm, back, thick = min(0.23 * big, 0.2 * w), 0.2 * big, 0.2 * big
    feet, seat, inner = 0.13 * big, 0.45 * big, w - 2 * arm
    many = max(int(d.get("seats") or 0) or round(inner / (0.8 * big)), 1)

    def soft(size, at, edge, high, side=1):
        points, faces = cushion([*size], edge * big, high * big, rnd)
        if side < 0:
            points, faces = points * (-1, 1, 1), [f[::-1] for f in faces]
        parts.add(points + at, faces, 0, float(rnd()))

    low = seat - thick + 0.02 * big
    soft((w - 0.04 * big, l - 0.06 * big, low - feet), (0, 0, (low + feet) / 2), 0.03, 0.006)
    top = 0.66 * h
    for side in (-1, 1):
        soft((arm - 0.03 * big, l - 0.02 * big, top - feet), (side * (w - arm) / 2, 0, (top + feet) / 2), 0.08, 0.03, side)
    tall = 0.86 * h
    soft((inner + 0.03 * big, back - 0.04 * big, tall - feet), (0, (l - back) / 2, (tall + feet) / 2), 0.06, 0.02)
    deep, wide = l - back + 0.01 * big, inner / many
    for i in range(many):
        x = -inner / 2 + (i + 0.5) * wide
        soft((wide - 0.008 * big, deep, thick - 0.03 * big), (x, (deep - l) / 2 - 0.01 * big, seat - thick / 2 - 0.012 * big), 0.05, 0.03)
        one, lean = Parts(), math.radians(73 + 4 * float(rnd()))
        high = (h - seat + 0.07 * big) / math.sin(lean)
        pillow(one, {"size": [wide + 0.01 * big, high, 0.25 * big]}, rnd)
        turned = numpy.array(Euler((lean, 0, math.radians(3 * float(rnd()) - 1.5))).to_matrix())
        for points, start in zip(one.verts, numpy.cumsum([0] + [len(v) for v in one.verts])):
            faces = [tuple(k - start for k in f) for f in one.faces if start <= f[0] < start + len(points)]
            parts.add(points @ turned.T + (x, l / 2 - back - 0.085 * big, h + 0.02 * big - 0.5 * high * math.sin(lean)), faces, 0, float(rnd()))
    around = numpy.linspace(0, 2 * math.pi, 24, endpoint=False)
    ring = numpy.stack([numpy.cos(around), numpy.sin(around), 0 * around], axis=1)
    for x in (-1, 1):
        for y in (-1, 1):
            rings = numpy.array([ring * r * big + (0, 0, z) for r, z in ((0.012, 0), (0.0135, 0.0015 * big), (0.021, feet + 0.03 * big))])
            points, faces = ringed(rings)
            parts.add(points + (x * (w / 2 - 0.09 * big), y * (l / 2 - 0.09 * big), 0), faces, 1, float(rnd()))


def passing(x, y, at):
    """Smooth curves through points that nowhere go beyond them; `y` has a column for each."""
    x, y = numpy.array(x, dtype=numpy.float64), numpy.array(y, dtype=numpy.float64)
    h = numpy.diff(x)
    s, lean = numpy.diff(y, axis=0) / h[:, None], numpy.zeros_like(y)
    both = s[:-1] * s[1:]
    lean[1:-1] = numpy.where(both > 0, 2 * both / numpy.where(both > 0, s[:-1] + s[1:], 1), 0)
    lean[0], lean[-1] = s[0], s[-1]
    i = numpy.clip(numpy.searchsorted(x, at, "right") - 1, 0, len(h) - 1)
    t, h = ((at - x[i]) / h[i])[:, None], h[i][:, None]
    return (y[i] * (1 + 2 * t) * (1 - t) ** 2 + lean[i] * h * t * (1 - t) ** 2
            + y[i + 1] * t * t * (3 - 2 * t) + lean[i + 1] * h * t * t * (t - 1))


def ringed(rings):
    """A closed body from rings of points that turn left around the way they go, with a point at each end."""
    n, k = len(rings), len(rings[0])
    verts = numpy.concatenate([rings[0].mean(axis=0)[None], rings.reshape(-1, 3), rings[-1].mean(axis=0)[None]])
    faces = [(1 + i * k + (j + 1) % k, 1 + (i + 1) * k + (j + 1) % k, 1 + (i + 1) * k + j, 1 + i * k + j) for i in range(n - 1) for j in range(k)]
    faces += [(1 + (j + 1) % k, 1 + j, 0) for j in range(k)]
    last = 1 + (n - 1) * k
    faces += [(last + j, last + (j + 1) % k, len(verts) - 1) for j in range(k)]
    return verts, faces


def lying_along(t, end=0.07):
    """Places along a thing from 0 to 1, closer together at its ends, and how far it is closed there."""
    u = (1 - numpy.cos(math.pi * numpy.linspace(0, 1, t + 2)[1:-1])) / 2
    return u, numpy.sqrt(1 - numpy.clip((abs(2 * u - 1) - 1 + end) / end, 0, 1) ** 2)


# Cutlery by its sections, in millimeters: where on its length, half the width, half the thickness, how high it lies.
HANDLE = [(0, 4.8, 1, 1.4), (0.1, 5.2, 1, 2.2), (0.26, 4, 1.1, 6), (0.46, 2.6, 1.35, 9.8), (0.6, 2.2, 1.35, 9.8)]
SPOON = [*((*s, 0) for s in HANDLE), (0.665, 3, 1.1, 7.2, 0.3), (0.73, 8, 0.6, 3.4, 2.6), (0.8, 13, 0.5, 1, 5.2), (0.86, 14.2, 0.5, 0.5, 6.4),
         (0.9, 13.5, 0.5, 0.8, 6), (0.93, 12.1, 0.5, 1.4, 5.2), (0.95, 10.7, 0.5, 1.9, 4.6), (0.97, 8.7, 0.5, 2.6, 4), (0.985, 7.6, 0.5, 3.2, 3.8),
         (1, 7.2, 0.5, 4, 3.6)]
FORK = [*HANDLE, (0.665, 3.2, 1, 6.4), (0.72, 7, 0.6, 2.6), (0.76, 9, 0.55, 1.2), (0.82, 9.4, 0.5, 0.6)]
TINES = [(0.79, 1.5, 0.5, 0.7), (0.86, 1.45, 0.5, 0.9), (0.93, 1.2, 0.5, 2.9), (0.985, 0.85, 0.45, 6.3), (1, 0.4, 0.3, 7.4)]
KNIFE = [(0, 6, 2.1, 3.2), (0.05, 6.8, 2.5, 2.4), (0.16, 6.4, 2.6, 2.8), (0.34, 4.4, 2.5, 4.8), (0.44, 3.4, 2.2, 5.8), (0.485, 3.4, 1.8, 5.8),
         (0.515, 6.6, 1.1, 2.6), (0.56, 7.8, 0.65, 1.4), (0.7, 8.4, 0.5, 0.8), (0.85, 8.4, 0.45, 0.8), (0.94, 7.6, 0.42, 1.6), (1, 6.6, 0.4, 2.6)]


def turns():
    return numpy.arange(32 if FINE else 16) * math.tau / (32 if FINE else 16)


def spoon(parts, d, rnd):
    """Lies along X with its bowl at +X, upon height 0."""
    long = (d.get("size") or [0.14])[0]
    u, shut = lying_along(140 if FINE else 50)
    half, thick, high, hollow = passing([s[0] for s in SPOON], [s[1:] for s in SPOON], u).T * (long / 0.135) ** 0.85 / 1000
    a = turns()
    y = (half * shut)[:, None] * numpy.cos(a)
    z = high[:, None] + (hollow * shut**2)[:, None] * numpy.cos(a) ** 2 + (thick * shut)[:, None] * numpy.sin(a)
    rings = numpy.stack([numpy.broadcast_to(((u - 0.5) * long)[:, None], y.shape), y, z], axis=2)
    rings[..., 2] -= rings[..., 2].min()
    parts.add(*ringed(rings))


def fork(parts, d, rnd):
    """Lies along X with its tines at +X."""
    long = (d.get("size") or [0.19])[0]
    size, a = (long / 0.135) ** 0.8 / 1000, turns()

    def piece(table, n, aside=0.0, end=0.07, half_way=1.0):
        u, shut = lying_along(n, end)
        x = table[0][0] + (table[-1][0] - table[0][0]) * u
        half, thick, high = passing([s[0] for s in table], [s[1:] for s in table], x).T * size
        y = aside * size + (half * shut)[:, None] * numpy.cos(a)
        z = high[:, None] + (thick * shut)[:, None] * numpy.sin(a) + 0.03 * (y / size / 9) ** 2 * size * 9
        return numpy.stack([numpy.broadcast_to(((x - 0.5) * long)[:, None], y.shape), y, z], axis=2)

    bodies = [piece(FORK, 110 if FINE else 44)] + [piece(TINES, 40 if FINE else 16, y, 0.2) for y in (-7.9, -2.63, 2.63, 7.9)]
    low = min(b[..., 2].min() for b in bodies)
    for b in bodies:
        parts.add(*ringed(b - (0, 0, low)))


def knife(parts, d, rnd):
    """Lies along X on its side, the point at +X and the edge at -Y: a round handle, and a flat blade ground to an edge."""
    long = (d.get("size") or [0.22])[0]
    size = (long / 0.165) ** 0.6 / 1000
    u, shut = lying_along(160 if FINE else 56, 0.09)
    half, thick, aside = passing([s[0] for s in KNIFE], [s[1:] for s in KNIFE], u).T * size
    a = turns()
    c, s = numpy.cos(a), numpy.sin(a)
    blade = numpy.clip((u - 0.45) / 0.08, 0, 1)[:, None]
    blade = blade * blade * (3 - 2 * blade)
    flat = numpy.clip(s * numpy.interp(c, [-0.1, 0.1], [1.3, 6]), -1, 1)
    y = (half * shut)[:, None] * ((1 - blade) * abs(c) ** 0.75 * numpy.sign(c) + blade * c) + aside[:, None]
    z = (thick * shut)[:, None] * ((1 - blade) * s + blade * flat)
    rings = numpy.stack([numpy.broadcast_to(((u - 0.5) * long)[:, None], y.shape), y, z], axis=2)
    rings[..., 2] -= rings[..., 2].min()
    parts.add(*ringed(rings))


def towel(parts, d, rnd):
    """Thick soft cloth, folded."""
    w, l, h = [*(d.get("size") or [0.28]), None, None][:3]
    l = l or 1.4 * w
    napkin(parts, {"size": [w, l, h or 0.16 * min(w, l)]}, rnd)


def napkin(parts, d, rnd):
    """Cloth folded twice: one turn lies in another, with the fold at -X and the hems at the other sides. If it is high,
    it is thick."""
    w, l, h = [*(d.get("size") or [0.11]), None, None][:3]
    l = l or 1.5 * w
    h = max(h or 0.05 * min(w, l) ** 0.5 / 2.2, 0.0045)
    thin = max(0.0009, min(h - 0.01, 0.35 * min(w, l)) / 4.35)
    full = 4 * thin > 0.7 * h
    many, rows = (190, 150) if FINE else (60, 40)
    start = 10 * rnd(2)
    # Closer together where a thick cloth gets round at its edge.
    round_ = 0 if thin < 0.002 else thin / 2 * (1 - numpy.cos(numpy.arange(6) / 6 * math.pi / 2))

    def spread(a, b, n):
        if thin < 0.002:
            return numpy.linspace(a, b, n)
        return numpy.concatenate([a + round_, numpy.linspace(a + thin / 2, b - thin / 2, n), b - round_[::-1]])

    def sheet(r, short):
        """A cloth that goes from the right to the fold and back above itself."""
        flat = w - r - short
        t = spread(0, 2 * flat + math.pi * r, many)
        turn_ = numpy.clip((t - flat) / r, 0, math.pi)
        x = -w / 2 + r - r * numpy.sin(turn_) + numpy.maximum(flat - t, 0) + numpy.maximum(t - flat - math.pi * r, 0)
        z = -r * numpy.cos(turn_)
        # Away from the fold the layers lie closer together.
        z *= 1 if full else 0.42 + 0.58 * numpy.exp(-((x + w / 2) / (0.3 * w)) ** 2)
        y = spread(-l / 2 + short / 2, l / 2 - short / 2, rows)
        x, y = numpy.meshgrid(x, y, indexing="ij")
        z, t = numpy.broadcast_to(z[:, None], x.shape).copy(), numpy.broadcast_to(t[:, None], x.shape)
        edge = numpy.minimum(numpy.minimum(l / 2 - short / 2 - abs(y), t), t.max() - t)
        return x, y, z, edge

    bodies, loose = [], min(h, 0.014)
    for r, short in ((h / 2 - 0.5 * thin, 0), (h / 2 - 1.54 * thin, 0.0035)) if full else ((h / 2 - thin, 0), (h / 2 - 2.9 * thin, 0.0035)):
        x, y, z, edge = sheet(max(r, thin), short)
        up = (z + h / 2) / h
        slow = waves(x + start[0], y + start[1], numpy.random.default_rng(int(1e6 * start[0])).random, 0.55 * w + 0.03)
        quick = waves(x, y + start[0], numpy.random.default_rng(int(1e6 * start[1])).random, 0.035)
        z = z + up * (0.22 * loose * (1 + slow) + 0.05 * loose * quick)
        x = x + 0.006 * w * waves(y, 3 * z, numpy.random.default_rng(int(1e6 * start[0]) + 1).random, 0.4 * l)
        y = y + 0.006 * l * waves(x, 3 * z, numpy.random.default_rng(int(1e6 * start[0]) + 2).random, 0.5 * w)
        p = numpy.stack([x, y, z], axis=2)
        out = numpy.cross(numpy.gradient(p, axis=1), numpy.gradient(p, axis=0))
        out /= numpy.linalg.norm(out, axis=2)[..., None] + 1e-12
        if thin < 0.002:
            hem = thin / 2 * (1 + 0.8 * numpy.clip((0.0075 - edge) / 0.0008, 0, 1))[..., None]
        else:
            hem = thin / 2 * numpy.sqrt(numpy.maximum(1 - numpy.clip(1 - edge / (thin / 2), 0, 1) ** 2, 0.01))[..., None]
        bodies.append((p + out * hem, p - out * hem, edge.ravel()))
    ends = numpy.concatenate([p.reshape(-1, 3) for b in bodies for p in b[:2]])
    low, high = ends.min(axis=0), ends.max(axis=0)
    fit, foot = numpy.array([w, l, h]) / (high - low), [*(low + high)[:2] / 2, low[2]]
    n, m = bodies[0][0].shape[:2]
    i, j = numpy.meshgrid(numpy.arange(n - 1), numpy.arange(m - 1), indexing="ij")
    a = (i * m + j).ravel()
    one = numpy.stack([a, a + 1, a + m + 1, a + m], axis=1)
    rim = [(q, 0) for q in range(n - 1)] + [(n - 1, q) for q in range(m - 1)] + [(q, m - 1) for q in range(n - 1, 0, -1)] + [(0, q) for q in range(m - 1, 0, -1)]
    rim = numpy.array([q * m + e for q, e in rim])
    on = numpy.roll(rim, -1)
    faces = numpy.concatenate([one, one[:, ::-1] + n * m, numpy.stack([rim, on, on + n * m, rim + n * m], axis=1)]).tolist()
    for p, q, edge in bodies:
        parts.add((numpy.concatenate([p, q]).reshape(-1, 3) - foot) * fit, faces, 0, float(rnd()), None, numpy.tile(edge, 2))


def wrapped(me, r):
    """Bends a part around an upright axis that is `r` behind its middle, as a label goes around a jar."""
    co = coords(me)
    b = box(co)
    x, y = (b[0] + b[1])[:2] / 2
    # The middle of the letters of a text is a bit beside the middle of the text, which would put one end into the jar.
    x = 0 if abs(x) < 0.1 * (b[1] - b[0])[0] else x
    if (b[1] - b[0])[0] > math.tau * abs(r) * 1.001:
        raise Fail("it is %s wide, more than the %s around a radius of %s" % (short((b[1] - b[0])[0]), short(math.tau * abs(r)), short(abs(r))))
    bm = bmesh.new()
    bm.from_mesh(me)
    step = abs(r) * math.radians(3 if FINE else 6)
    for k in range(int((b[0][0] - x) / step), int((b[1][0] - x) / step) + 1):
        bmesh.ops.bisect_plane(bm, geom=[*bm.verts, *bm.edges, *bm.faces], dist=1e-4 * step, plane_co=(x + k * step, 0, 0), plane_no=(1, 0, 0))
    bm.to_mesh(me)
    bm.free()
    co = coords(me)
    a, far = (co[:, 0] - x) / r, r - (co[:, 1] - y)
    co[:, 0], co[:, 1] = x + far * numpy.sin(a), y + r - far * numpy.cos(a)
    put_coords(me, co)
    return me


def in_circle(me, r, home, own):
    """Puts the letters of a text side by side on a circle around where it is, as on the ring of a lens; none of them is
    bent. With a negative radius they stand upright on the lower side."""
    co = (coords(me) - home) @ own
    low, high = box(co)[:, :2]
    if high[0] - low[0] > math.tau * abs(r) * 1.001:
        raise Fail("it is %s wide, more than the %s around a radius of %s" % (short(high[0] - low[0]), short(math.tau * abs(r)), short(abs(r))))
    # What is connected is a letter, and so is what stands above it, as the dot of an i.
    part = numpy.arange(len(co))
    ends = numpy.empty(2 * len(me.edges), dtype=numpy.int32)
    me.edges.foreach_get("vertices", ends)
    a, b = ends.reshape(-1, 2).T
    while True:
        least = part.copy()
        numpy.minimum.at(least, a, part[b])
        numpy.minimum.at(least, b, part[a])
        least = least[least]
        if (least == part).all():
            break
        part = least
    spans = sorted((co[part == p, 0].min(), co[part == p, 0].max(), p) for p in numpy.unique(part))
    letters = []
    for x0, x1, p in spans:
        if letters and min(letters[-1][1], x1) - x0 > 0.3 * min(letters[-1][1] - letters[-1][0], x1 - x0):
            letters[-1] = (letters[-1][0], max(letters[-1][1], x1), [*letters[-1][2], p])
        else:
            letters.append((x0, x1, [p]))
    middle = (low[1] + high[1]) / 2
    for x0, x1, parts in letters:
        there = numpy.isin(part, parts)
        # Letters that hang together, as in handwriting, are bent after all.
        at = numpy.full(there.sum(), (x0 + x1) / 2) if x1 - x0 < 0.8 * abs(r) else co[there, 0].copy()
        turn, x, y = at / r, co[there, 0] - at, co[there, 1] - middle + r
        co[there, 0], co[there, 1] = x * numpy.cos(turn) + y * numpy.sin(turn), y * numpy.cos(turn) - x * numpy.sin(turn)
    put_coords(me, co @ own.T + home)
    return me


def blade(long, wide):
    """A leaf as points, faces and where each point is on it."""
    verts, faces = leaf(long, wide)
    rows = (len(verts) - 2) // 7
    place = [(0, 0, 0)] + [(i / (rows + 1), j / 3 - 1, 1) for i in range(1, rows + 1) for j in range(7)] + [(1, 0, 0)]
    return numpy.array(verts), faces, numpy.array(place, dtype=numpy.float64)


def set_leaves(parts, shape, at, way, roll, size, piece, slot=0):
    """Puts leaves at points, each growing in its direction, with its upper side up but for its roll."""
    verts, faces, place = shape
    at, way, roll, size = numpy.array(at), numpy.array(way), numpy.array(roll)[:, None], numpy.array(size)[:, None, None]
    side = numpy.stack([-way[:, 1], way[:, 0], way[:, 2] * 0], axis=1)
    side += (numpy.linalg.norm(side, axis=1) < 0.1)[:, None] * (0, 1, 0)
    side /= numpy.linalg.norm(side, axis=1)[:, None]
    up = numpy.cross(way, side)
    side, up = side * numpy.cos(roll) + up * numpy.sin(roll), up * numpy.cos(roll) - side * numpy.sin(roll)
    co = at[:, None] + size * (verts[:, :1] * way[:, None] + verts[:, 1:2] * side[:, None] + verts[:, 2:] * up[:, None])
    many, n = len(at), len(verts)
    if len({len(f) for f in faces}) == 1:
        faces = (numpy.array(faces) + n * numpy.arange(many)[:, None, None]).reshape(-1, len(faces[0]))
    else:
        faces = [tuple(i + k * n for i in f) for k in range(many) for f in faces]
    parts.add(co.reshape(-1, 3), faces, slot, numpy.repeat(piece, n), numpy.tile(place, (many, 1)))
    parts.leaves += many


def plant(parts, d, rnd):
    """A plant for a pot: stems that lean apart, with leaves all around them, large and hanging below, small and
    upright at the tips. Or one that people know by its name."""
    if "sort" in d:
        return {"fig": fig, "monstera": monstera, "palm": palm, "snake": snake, "olive": olive}[d["sort"]](parts, d, rnd)
    high, many, stems = d["h"], int(d.get("leaves", 42)), int(d.get("stems", 3))
    long, wide = [*(d.get("size") or [0.2 * high]), 0][:2]
    first, leaves = float(rnd()) * math.tau, []
    for s in range(stems):
        a = first + s * math.tau / stems + 0.5 * float(rnd())
        out = numpy.array((math.cos(a), math.sin(a), 0))
        tall = (high - 0.55 * long) * (1 - 0.3 * s / max(stems, 2) - 0.08 * float(rnd()))
        line = grow(rnd, out * 0.012 * stems * high ** 0.5, unit(out * 0.2 + (0, 0, 1)), tall, 0.07, 0.03, 12)
        r = 0.0075 * high ** 0.7
        parts.add(*skin(line, numpy.linspace(r, 0.4 * r, 13), 7), 1, float(rnd()))
        turn, mine = float(rnd()) * math.tau, many // stems + (s < many % stems)
        for i in range(mine):
            t = i / max(mine - 1, 1)
            at, way = along(line, 0.2 + 0.8 * t**0.9)
            turn += GOLDEN + 0.4 * (float(rnd()) - 0.5)
            lift = math.radians(-8 + 62 * t**1.4 + 22 * (float(rnd()) - 0.5))
            to = unit(numpy.array((math.cos(turn) * math.cos(lift), math.sin(turn) * math.cos(lift), math.sin(lift))))
            size = (0.78 + 0.4 * math.sin(math.pi * min(0.15 + 0.8 * t, 1))) * (0.85 + 0.3 * float(rnd())) * (1 - 0.35 * t**4)
            stalk = 0.16 * long * size * (1.2 - 0.6 * t)
            foot = at + unit(to + (0, 0, 0.5)) * stalk
            parts.add(*skin([at, (at + foot) / 2 + (0, 0, 0.04 * stalk), foot], [0.3 * r, 0.25 * r, 0.2 * r], 5), 1, float(rnd()))
            leaves.append((foot, to, 0.7 * (float(rnd()) - 0.5), size, 0.02 + 0.96 * float(rnd())))
    if leaves:
        set_leaves(parts, blade(long, wide or 0.58 * long), *zip(*leaves))


def broad(long, half, bend, cup, wave, phase, rows=22, across=9):
    """A large leaf along +X. `half` is how wide each side is, from the stem to the tip; `bend` the angles at which it
    starts and ends; `cup` how much its sides stand up, `wave` how much its edges go up and down."""
    t, a = numpy.linspace(0, 1, rows + 1), numpy.linspace(-1, 1, across)
    w = numpy.interp(t, *zip(*half))
    w[1:-1] = (w[:-2] + 2 * w[1:-1] + w[2:]) / 4
    way = numpy.radians(numpy.interp(t, (0, 1), bend))
    x, z = (numpy.concatenate([[0], ((f(way)[1:] + f(way)[:-1]) / 2).cumsum()]) * long / rows for f in (numpy.cos, numpy.sin))
    up = cup * w[:, None] * abs(a) ** 1.6 + wave * long * abs(a) ** 2.5 * numpy.sin(math.tau * (2.3 * t[:, None] + phase + 0.37 * numpy.sign(a)))
    up *= numpy.minimum(1, 4 * t * (1 - t) + 0.1)[:, None]
    verts = numpy.stack([x[:, None] - numpy.sin(way)[:, None] * up, a * w[:, None], z[:, None] + numpy.cos(way)[:, None] * up], axis=2)
    faces = [(i * across + j, (i + 1) * across + j, (i + 1) * across + j + 1, i * across + j + 1) for i in range(rows) for j in range(across - 1)]
    place = numpy.stack([*numpy.meshgrid(t, a, indexing="ij"), numpy.ones((rows + 1, across))], axis=2)
    return verts.reshape(-1, 3), faces, place.reshape(-1, 3)


def fig(parts, d, rnd):
    """A fiddle-leaf fig: thin trunks, bare below, with large wavy leaves that stand up around them."""
    high, stems = d["h"], int(d.get("stems", 2))
    many, long = int(d.get("leaves", 17 * stems)), (d.get("size") or [0.21 * high**0.75])[0]
    wide = d["size"][1] if len(d.get("size") or ()) > 1 else 0.62 * long
    fiddle = ((0, 0.04), (0.03, 0.3), (0.1, 0.47), (0.22, 0.52), (0.36, 0.5), (0.5, 0.64), (0.64, 0.88), (0.78, 1), (0.89, 0.9), (0.96, 0.6), (1, 0.12))
    half = [(t, w * wide / 2) for t, w in fiddle]
    shapes = [broad(long, half, (14, -28 - 22 * k), 0.3, 0.03, 0.31 * k) for k in range(3)]
    leaves, first = [[] for _ in shapes], float(rnd()) * math.tau
    for s in range(stems):
        a = first + s * math.tau / stems + 0.5 * float(rnd())
        out = numpy.array((math.cos(a), math.sin(a), 0))
        tall = (high - 0.8 * long) * (1 - 0.36 * s / stems)
        line = grow(rnd, out * 0.016 * stems * high**0.5, unit(out * 0.09 + (0, 0, 1)), tall, 0.045, 0.02, 12)
        r = 0.0095 * high**0.7
        parts.add(*skin(line, numpy.linspace(r, 0.45 * r, 13), 9), 1, float(rnd()))
        turn, mine = float(rnd()) * math.tau, many // stems + (s < many % stems)
        for i in range(mine):
            t = i / max(mine - 1, 1)
            at, _ = along(line, 0.3 + 0.7 * t)
            turn += GOLDEN + 0.5 * (float(rnd()) - 0.5)
            lift = math.radians(4 + 72 * t**1.8 + 24 * (float(rnd()) - 0.5))
            to = unit(numpy.array((math.cos(turn) * math.cos(lift), math.sin(turn) * math.cos(lift), math.sin(lift))))
            size = (0.7 + 0.42 * math.sin(math.pi * min(0.22 + 0.7 * t, 1))) * (0.85 + 0.3 * float(rnd())) * (1 - 0.3 * t**5)
            foot = at + unit(to + (0, 0, 0.3)) * 0.11 * long * size
            parts.add(*skin([at, (at + foot) / 2, foot], [0.4 * r, 0.32 * r, 0.26 * r], 5), 0, float(rnd()))
            leaves[int(3 * float(rnd()))].append((foot, to, 0.9 * (float(rnd()) - 0.5), size, 0.02 + 0.96 * float(rnd())))
    for shape, these in zip(shapes, leaves):
        if these:
            set_leaves(parts, shape, *zip(*these))


def split_leaf(long, phase, droop):
    """The leaf of a monstera: a heart with deep cuts between its side veins."""
    heart = numpy.array([(0.02, 0.0), (-0.1, 0.16), (-0.17, 0.36), (-0.16, 0.6), (-0.06, 0.82), (0.1, 0.96), (0.3, 1.0), (0.5, 0.92),
                         (0.68, 0.74), (0.83, 0.5), (0.93, 0.25), (1.0, 0.0)])
    verts, faces, place, fingers, fine, out = [], [], [], 7, 9, (0, 0.14, 0.28, 0.4, 0.52, 0.64, 0.75, 0.83, 0.9, 0.95, 0.985, 1)
    for side in (-1, 1):
        for k in range(fingers):
            first = len(verts)
            for s in out:
                # Whole up to a point, then a gap that gets wider, and a round end.
                narrow = (1 - 0.2 * min(max((s - 0.34) / 0.16, 0), 1)) * max(1 - max((s - 0.75) / 0.25, 0) ** 3, 0.1) ** 0.5
                for j in range(fine):
                    u = (k + 0.5 + (j / (fine - 1) - 0.5) * narrow) / fingers
                    edge = [numpy.interp(u * 11, range(12), heart[:, i]) for i in (0, 1)]
                    x = 0.82 * u**1.15 * (1 - s) + edge[0] * s
                    y = 0.47 * edge[1] * s
                    z = -droop * (0.5 * max(x, 0) ** 2 + 0.9 * y**2) - 0.06 * min(x, 0) + 0.05 * y
                    z += 0.014 * s * s * math.sin(math.tau * (1.7 * u + phase + 0.4 * side)) - 0.012 * s * abs(2 * j / (fine - 1) - 1) ** 2
                    verts.append((x * long, side * y * long, z * long))
                    place.append((0.084 * (u * fingers + 0.5) + 0.2 * s, side * s, 1))
            faces += [(first + i * fine + j, first + (i + 1) * fine + j, first + (i + 1) * fine + j + 1, first + i * fine + j + 1)[:: -side]
                      for i in range(len(out) - 1) for j in range(fine - 1)]
    return numpy.array(verts), faces, numpy.array(place, dtype=numpy.float64)


def monstera(parts, d, rnd):
    """Large cut leaves, each on a long stalk of its own; the outer ones hang, the inner ones stand."""
    high, many = d["h"], int(d.get("leaves", 12))
    long = (d.get("size") or [0.4 * high**0.8])[0]
    shapes = [split_leaf(long, 0.3 * k, 0.5 + 0.35 * k) for k in range(3)]
    leaves, turn = [[] for _ in shapes], float(rnd()) * math.tau
    for i in range(many):
        t = i / max(many - 1, 1)
        turn += GOLDEN + 0.5 * (float(rnd()) - 0.5)
        out = numpy.array((math.cos(turn), math.sin(turn), 0))
        lean, reach = math.radians(58 - 44 * t + 14 * (float(rnd()) - 0.5)), high * (0.5 + 0.4 * t) * (0.9 + 0.2 * float(rnd()))
        foot = out * 0.035 * high * (1 - 0.6 * t)
        end = foot + out * math.sin(lean) * reach + (0, 0, math.cos(lean) * reach)
        knee = foot + out * 0.25 * math.sin(lean) * reach + (0, 0, 0.7 * reach)
        s = numpy.linspace(0, 1, 10)[:, None]
        line = foot * (1 - s) ** 2 + knee * 2 * s * (1 - s) + end * s**2
        parts.add(*skin(line, numpy.linspace(0.0085, 0.0045, 10) * high**0.7, 7), 0, float(rnd()))
        lift = math.radians(-42 + 46 * t + 18 * (float(rnd()) - 0.5))
        face = turn + 0.7 * (float(rnd()) - 0.5)
        to = numpy.array((math.cos(face) * math.cos(lift), math.sin(face) * math.cos(lift), math.sin(lift)))
        size = (0.72 + 0.4 * math.sin(math.pi * min(0.15 + t, 1))) * (0.85 + 0.25 * float(rnd()))
        leaves[int(3 * float(rnd()))].append((end, to, 0.6 * (float(rnd()) - 0.5), size, 0.02 + 0.96 * float(rnd())))
    for shape, these in zip(shapes, leaves):
        if these:
            set_leaves(parts, shape, *zip(*these))


def palm(parts, d, rnd):
    """A palm for a pot: fronds that rise close together and bend over, with narrow leaves on both sides."""
    high, many = d["h"], int(d.get("leaves", 14))
    long = (d.get("size") or [0.27 * high])[0]
    blade = broad(long, [(t, w * 0.042 * long) for t, w in ((0, 0.25), (0.12, 0.8), (0.35, 1), (0.7, 0.7), (1, 0.02))], (6, -46), 0.5, 0, 0, 8, 3)
    leaves, turn = [], float(rnd()) * math.tau
    for i in range(many):
        t = i / max(many - 1, 1)
        turn += GOLDEN + 0.6 * (float(rnd()) - 0.5)
        out = numpy.array((math.cos(turn), math.sin(turn), 0))
        lean, span = math.radians(70 - 52 * t + 10 * (float(rnd()) - 0.5)), high * (0.92 + 0.2 * t) * (0.88 + 0.2 * float(rnd()))
        s = numpy.linspace(0, 1, 19)
        angle = math.radians(3) + 1.25 * lean * s**1.7
        steps = numpy.sin(angle)[:, None] * out + numpy.cos(angle)[:, None] * numpy.array((0, 0, 1))
        line = out * 0.03 * high * (1.2 - t) + numpy.concatenate([[(0, 0, 0)], ((steps[1:] + steps[:-1]) / 2).cumsum(axis=0) * span / 18])
        parts.add(*skin(line, high**0.7 * (0.0085 - 0.007 * s**0.6), 7), 0, float(rnd()))
        side, piece, pairs = numpy.cross((0, 0, 1), out), 0.02 + 0.96 * float(rnd()), 27
        for j in range(pairs):
            q = j / (pairs - 1)
            size = math.sin(math.pi * (0.16 + 0.76 * q)) ** 0.8 * (0.9 + 0.2 * float(rnd()))
            for hand in (-1, 1):
                at, way = along(line, 0.36 + 0.63 * q + 0.008 * hand)
                up, spread = numpy.cross(way, side) * 1.0, math.radians(58 - 34 * q + 8 * (float(rnd()) - 0.5))
                up *= numpy.sign(up[2]) or 1
                to = unit(way * math.cos(spread) + (side * hand * 0.9 + up * 0.42) * math.sin(spread))
                leaves.append((at, to, 0.35 * hand + 0.3 * (float(rnd()) - 0.5), size, piece))
    set_leaves(parts, blade, *zip(*leaves))


def snake(parts, d, rnd):
    """A snake plant: stiff upright blades with pale edges, each a little twisted."""
    high, many = d["h"], int(d.get("leaves", 13))
    wide, turn = (d["size"][1] if len(d.get("size") or ()) > 1 else 0.085 * high**0.6), float(rnd()) * math.tau
    rows, across = 24, numpy.array((-1, -0.86, -0.84, -0.4, 0, 0.4, 0.84, 0.86, 1))
    for i in range(many):
        t = i / max(many - 1, 1)
        turn += GOLDEN + 0.6 * (float(rnd()) - 0.5)
        out = numpy.array((math.cos(turn), math.sin(turn), 0))
        tall = high * (0.5 + 0.5 * (1 - t) ** 0.7) * (0.88 + 0.12 * float(rnd()) if i else 1)
        s = numpy.linspace(0, 1, rows + 1)
        lean = math.radians(3 + 15 * t * (0.6 + 0.8 * float(rnd())))
        line = out * 0.11 * high**0.5 * t**0.6 * 0.6 + (s * tall)[:, None] * unit(out * math.tan(lean) + (0, 0, 1)) + (0.05 * tall * s**2)[:, None] * out
        half = 0.5 * wide * (0.75 + 0.35 * float(rnd())) * numpy.interp(s, (0, 0.1, 0.45, 0.8, 0.93, 1), (0.55, 0.68, 1, 0.78, 0.38, 0.01))
        a = turn + math.pi / 2 + 1.5 * (float(rnd()) - 0.5) + (float(rnd()) - 0.5) * 1.8 * s + 0.12 * numpy.sin(9 * s + turn)
        u = numpy.stack([numpy.cos(a), numpy.sin(a), 0 * a], axis=1)[:, None]
        v = numpy.stack([-numpy.sin(a), numpy.cos(a), 0 * a], axis=1)[:, None]
        fold = 0.32 * across[None, :, None] ** 2 * half[:, None, None]
        co = line[:, None] + half[:, None, None] * across[None, :, None] * u + fold * v
        n = len(across)
        faces = [(k * n + j, k * n + j + 1, (k + 1) * n + j + 1, (k + 1) * n + j) for k in range(rows) for j in range(n - 1)]
        pale = [int(j in (0, n - 2)) for _ in range(rows) for j in range(n - 1)]
        parts.add(co.reshape(-1, 3), faces, pale, 0.02 + 0.96 * float(rnd()))


def olive(parts, d, rnd):
    """A small olive tree: a thin trunk, and narrow grey-green leaves on fine twigs."""
    tree(parts, {"leaves": 2600, "size": [0.052 * d["h"] ** 0.3, 0.0115 * d["h"] ** 0.3], "r": [0.0085 * d["h"] ** 0.8], **d}, rnd)


def branch(parts, d, rnd):
    """A dry branch with its twigs, for a vase."""
    high = d["h"]
    r = (d.get("r") or [0.0055 * high**0.6])[0]

    def twig(start, way, long, thick, level):
        line = grow(rnd, start, way, long, 0.17, 0.05, max(9 - 2 * level, 4))
        parts.add(*skin(line, numpy.linspace(thick, 0.28 * thick, len(line)), 7 - level), 0, float(rnd()))
        many = (7, 3, 0)[level]
        turn = float(rnd()) * math.tau
        for i in range(many):
            t = (0.28, 0.2)[level] + (0.66, 0.6)[level] * (i + 0.7 * float(rnd())) / many
            at, to = along(line, t)
            turn += math.pi + 1.2 * (float(rnd()) - 0.5)  # on both sides in turn
            grows = long * (0.5 - 0.3 * t) * (0.7 + 0.6 * float(rnd()))
            twig(at, aside(to, math.radians(28 + 22 * float(rnd())), turn), grows, thick * (1 - 0.72 * t) * 0.62, level + 1)

    twig((0, 0, 0), numpy.array((0.0, 0.0, 1.0)), high, r, 0)


def units(v):
    return v / numpy.maximum(numpy.linalg.norm(v, axis=-1, keepdims=True), 1e-12)


def conifer(parts, d, rnd):
    """A spruce: rings of branches around a straight trunk, short at the top and hanging at the bottom, with needles around all
    their twigs. A pine is looser, with longer needles, and its trunk is bare below."""
    high, pine = d["h"], d["sort"] == "pine"
    r, low, around = (d.get("r") or [0.011 * high + 0.008])[0], 0.15 if pine else 0.035, 5 if pine else 6
    needle = (d.get("size") or [(0.02 if pine else 0.0125) * high**0.6])[0]
    trunk = numpy.array(grow(rnd, (0, 0, -0.02 * high), numpy.array((0.0, 0.0, 1.0)), high, 0.016 if pine else 0.008, 0.05, 12))
    t = numpy.linspace(0, 1, 13)
    parts.add(*skin(trunk, r * (1.02 - t) ** 0.85 * (1 + 0.5 * numpy.exp(-t * 25)) + 0.0012 * high**0.5, 10), 1, float(rnd()))
    # The branches: rings of them, and some between those.
    full = 0.85 + 0.35 * float(rnd())  # no two of a wood are as wide
    rings = int((17 if pine else 27) * high**0.24)
    ring, some = numpy.repeat(numpy.arange(rings), around), 5 * rings
    up = numpy.append((ring + 0.5 + (0.9 if pine else 0.45) * (rnd(len(ring)) - 0.5)) / rings, rnd(some))
    turn = numpy.append(ring * 2.4 + (numpy.arange(len(ring)) % around + 0.55 * rnd(len(ring))) * math.tau / around, math.tau * rnd(some))
    long = 0.21 * full * high * numpy.append(0.72 + 0.42 * rnd(len(ring)), 0.35 + 0.45 * rnd(some))
    if pine:
        long *= (1.12 - up) ** 0.7 * (0.55 + 0.45 * numpy.minimum(up / 0.2, 1)) * (0.65 + 0.5 * rnd(len(up)))
    else:
        long *= (0.95 * (1 - up) ** 0.8 + 0.055) * (0.72 + 0.28 * numpy.minimum(up / 0.1, 1))
    n = len(up)
    foot = numpy.stack([numpy.interp(low + (0.985 - low) * up, t, trunk[:, i]) for i in range(3)], axis=1)
    rise = numpy.radians(numpy.interp(up, (0, 0.5, 1), (6, 24, 60) if pine else (2, 16, 58)) + 10 * (rnd(n) - 0.5))
    sag = (0.22 if pine else 0.5) * (1 - up) ** 0.7
    s = numpy.linspace(0, 1, 9)[None, :]
    out, over = (numpy.stack([a, b, 0 * turn], axis=1) for a, b in ((numpy.cos(turn), numpy.sin(turn)), (-numpy.sin(turn), numpy.cos(turn))))
    ways = (out[:, None] * (s * numpy.cos(rise)[:, None])[..., None]
            + (0, 0, 1) * (s * numpy.sin(rise)[:, None] - sag[:, None] * (s**1.8 - 0.62 * s**4))[..., None]
            + over[:, None] * (0.1 * (rnd(n)[:, None] - 0.5) * s**2)[..., None])
    lines = foot[:, None] + ways * long[:, None, None]
    for one, thick in zip(lines, 0.011 * long + 0.0008 * high**0.5):
        parts.add(*skin(one, numpy.linspace(thick, 0.3 * thick, 9), 4), 1, float(rnd()))

    def on(lines, which, share):
        """The point of a line at a share of its length, and which way it goes there."""
        k = share * (lines.shape[1] - 1)
        i = numpy.minimum(k.astype(int), lines.shape[1] - 2)
        a, b = lines[which, i], lines[which, i + 1]
        return a + (b - a) * (k - i)[:, None], units(b - a)

    def twigs(lines, long, every, first, hang):
        """Twigs on both sides in turn, long near the foot of these lines and short at the tip."""
        many = numpy.maximum((long * (1 - first) / every).astype(int), 1)
        which = numpy.repeat(numpy.arange(len(long)), many)
        k, m = numpy.arange(len(which)) - numpy.repeat(numpy.cumsum(many) - many, many), len(which)
        share = first + (1 - first) * (k + 0.3 + 0.6 * rnd(m)) / many[which]
        start, way = on(lines, which, share)
        side = units(numpy.cross(way, (0, 0, 1))) * numpy.where(k % 2, 1, -1)[:, None]
        lean = numpy.radians(46 + 20 * rnd(m))[:, None]
        to = units(way * numpy.cos(lean) + side * numpy.sin(lean) + (0, 0, 1) * ((0.7 if pine else 0.35) * (rnd(m) - 0.5) - hang)[:, None])
        size = 0.43 * long[which] * (1.05 - share) ** 0.8 * (0.7 + 0.5 * rnd(m)) + 1.2 * needle
        q = numpy.linspace(0, 1, 4)[None, :, None]
        return start[:, None] + (to[:, None] * q - (0, 0, 1) * (0.5 * hang * q**2)) * size[:, None, None], size, which, share

    first, size, of, share = twigs(lines, long, 0.9 * needle, 0.2 if pine else 0.08, 0 if pine else 0.2)
    big = size > 4 * needle
    second, less, of2, _ = twigs(first[big], size[big], 1.1 * needle, 0.15, 0 if pine else 0.12)
    # The young ones at the ends are lighter.
    tone = 0.1 + 0.4 * rnd(n)
    tone1 = tone[of] + 0.22 * share + 0.12 * rnd(len(of))
    tone2 = tone1[big][of2] + 0.1 * rnd(len(of2))
    wood, thick = numpy.concatenate([first, second]), (0, 0, 0.05 * needle)
    parts.add(numpy.concatenate([wood[:, 0] - thick, wood[:, 0] + thick, wood[:, 3]]), numpy.arange(3 * len(wood)).reshape(3, -1).T, 1)
    # All needles at once: which twig, where on it, and in which direction away from it.
    groups = (lines, long, tone + 0.2, 0.45), (first, size, tone1, 0), (second, less, tone2, 0)
    close = max(0.2 * needle, sum(float((l * (1 - bare)).sum()) for _, l, _, bare in groups) / int(d.get("leaves", 120000)))
    for those, l, light, bare in groups:
        which = numpy.repeat(numpy.arange(len(l)), numpy.maximum((l * (1 - bare) / close).astype(int), 1))
        k = len(which)
        spot, way = on(those, which, bare + (1 - bare) * rnd(k))
        u = units(numpy.cross(way, (0, 0.01, 1)))
        a, lean = math.radians(150) * (2 * rnd((k, 1)) - 1), numpy.radians((30 if pine else 42) + 26 * rnd((k, 1)))
        to = way * numpy.cos(lean) + (numpy.cross(u, way) * numpy.cos(a) + u * numpy.sin(a)) * numpy.sin(lean)  # most of them upwards
        wide = units(numpy.cross(to, 2 * rnd((k, 3)) - 1)) * (0.07 if pine else 0.12) * needle * min(close / (0.2 * needle), 3)  # fewer cover as much
        parts.add(numpy.stack([spot - wide, spot + wide, spot + to * needle * (0.7 + 0.5 * rnd((k, 1)))], axis=1).reshape(-1, 3),
                  numpy.arange(3 * k).reshape(-1, 3), 0, numpy.repeat(numpy.clip(light[which] + 0.06 * rnd(k), 0.02, 0.98), 3))
        parts.leaves += k


def tree(parts, d, rnd):
    """A tree: a trunk, branches in all directions, twigs on them, and leaves on those."""
    if d.get("sort") in ("spruce", "pine"):
        return conifer(parts, d, rnd)
    high, many = d["h"], int(d.get("leaves", 42000))
    long, wide = [*(d.get("size") or [0.027 * high**0.6]), 0][:2]
    r = (d.get("r") or [0.0155 * high])[0]
    ends = []  # where leaves grow

    def limb(start, way, span, thick, level):
        line = grow(rnd, start, way, span, (0.05, 0.16, 0.2, 0.22)[level], (0.04, 0.07, 0.04, 0)[level], (12, 8, 6, 4)[level])
        thin = thick * (0.14 if level == 0 else 0.25)
        t = numpy.linspace(0, 1, len(line))
        radii = thick + (thin - thick) * t**0.8
        if level == 0:  # wider where it comes out of the ground
            near = numpy.concatenate([t[1] * numpy.linspace(0, 1, 7)[:-1] ** 1.5, t[1:]])
            stem = numpy.stack([numpy.interp(near, t, numpy.array(line)[:, i]) for i in range(3)], axis=1)
            radii = numpy.interp(near, t, radii) * (1 + 0.75 * numpy.exp(-near * span / (2.2 * thick)))
            parts.add(*skin(stem, radii, 14), 1, float(rnd()))
        else:
            parts.add(*skin(line, radii, (14, 8, 5, 4)[level]), 1, float(rnd()))
        if level >= 2:
            ends.append((line, span))
        if level == 3:
            return
        turn = float(rnd()) * math.tau
        count, low = (19, 8, 5)[level], (0.27, 0.22, 0.15)[level]
        for i in range(count):
            t = low + (1 - low) * (i + 0.8 * float(rnd())) / count
            at, to = along(line, t)
            turn += GOLDEN + 0.5 * (float(rnd()) - 0.5)
            if level == 0:
                part = (t - low) / (1 - low)
                reach = 0.36 * high * math.sin(math.pi * (0.2 + 0.72 * part)) * (0.8 + 0.35 * float(rnd()))
                angle = math.radians(72 - 42 * part)
            else:
                reach, angle = span * (0.52 - 0.26 * t) * (0.75 + 0.5 * float(rnd())), math.radians(38 + 20 * float(rnd()))
            limb(at, aside(to, angle, turn), reach, thick * (1 - 0.8 * t) * (0.36 if level == 0 else 0.55), level + 1)

    limb((0, 0, -0.02 * high), numpy.array((0.0, 0.0, 1.0)), 0.86 * high, r, 0)
    if not many:
        return
    wide = wide or 0.6 * long
    # Two faces each, folded along the middle.
    half = [(0.2, 0.36, 0.03), (0.52, 0.5, 0.04), (0.82, 0.3, -0.04)]
    one = numpy.array([(0, 0, 0), (0.5, 0, -0.05), (1, 0, -0.13), *half, *((x, -y, z) for x, y, z in half)]) * (long, wide, long)
    place = numpy.array([(0, 0, 0), (0.5, 0, 1), (1, 0, 0), *((x, side, 1) for side in (1, -1) for x, _, _ in half)], dtype=numpy.float64)
    # All at once, as there are thousands: which twig, where on it, and in which direction away from it.
    spans = numpy.array([span for _, span in ends])
    twig = numpy.searchsorted(numpy.cumsum(spans) / spans.sum(), rnd(many)).clip(0, len(ends) - 1)
    points, long_ones = numpy.concatenate([line for line, _ in ends]), numpy.array([len(line) for line, _ in ends])
    t = (0.15 + 0.85 * rnd(many)) * (long_ones[twig] - 1)
    i = numpy.minimum(t.astype(int), long_ones[twig] - 2)
    f, i = (t - i)[:, None], i + (numpy.cumsum(long_ones) - long_ones)[twig]
    way = units(points[i + 1] - points[i])
    u = units(numpy.cross(way, numpy.where(abs(way[:, 2:]) < 0.95, (0.0, 0.0, 1.0), (1.0, 0.0, 0.0))))
    angle, turn = numpy.radians(35 + 40 * rnd(many))[:, None], (rnd(many) * math.tau)[:, None]
    to = way * numpy.cos(angle) + (u * numpy.cos(turn) + numpy.cross(way, u) * numpy.sin(turn)) * numpy.sin(angle)
    set_leaves(parts, (one, [(0, 1, 2, 5, 4, 3), (0, 6, 7, 8, 2, 1)], place), points[i] * (1 - f) + points[i + 1] * f, units(to + (0, 0, 0.1)),
               1.6 * (rnd(many) - 0.5), 0.65 + 0.7 * rnd(many), 0.02 + 0.96 * rnd(many))


def small_leaf(long):
    """A leaf of two faces, folded along its middle."""
    half = [(0.2, 0.3, 0.03), (0.52, 0.42, 0.04), (0.82, 0.27, -0.03)]
    verts = numpy.array([(0, 0, 0), (0.5, 0, -0.04), (1, 0, -0.08), *half, *((x, -y, z) for x, y, z in half)]) * (long, 0.6 * long / 0.84, long)
    place = numpy.array([(0, 0, 0), (0.5, 0, 1), (1, 0, 0), *((x, s, 1) for s in (1, -1) for x, _, _ in half)], dtype=numpy.float64)
    return verts, [(0, 1, 2, 5, 4, 3), (0, 6, 7, 8, 2, 1)], place


def far_leaf(long):
    """A leaf of one face, for those that nobody looks at from near."""
    verts = numpy.array([(0, 0, 0), (0.5, -0.3, 0.05), (1, 0, -0.05), (0.5, 0.3, 0.05)]) * long
    return verts, [(0, 1, 2, 3)], numpy.array([(0, 0, 0), (0.5, -1, 0), (1, 0, 0), (0.5, 1, 0)], dtype=numpy.float64)


def shrub(parts, d, rnd, half):
    """Clumps of leaves that have grown together, each with its own green, down to the ground."""
    n = 17
    k = (numpy.arange(n) + 0.3 + 0.4 * rnd(n)) / n
    z, turn = 0.97 - 1.3 * k, math.tau * rnd() + GOLDEN * numpy.arange(n) + 0.7 * rnd(n)
    flat = numpy.sqrt(1 - z * z)
    middles = numpy.stack([numpy.cos(turn) * flat, numpy.sin(turn) * flat, 0.85 * z], axis=1) * (0.5 + 0.28 * rnd(n))[:, None]
    middles, big = numpy.concatenate([middles, [(0, 0, -0.15)]]), numpy.append(0.25 + 0.17 * rnd(n), 0.52)
    wave, shift = units(rnd((6, 3)) * 2 - 1) * numpy.linspace(7, 19, 6)[:, None], math.tau * rnd(6)

    def skin_of(u, inside=1.0):
        """How far out the clumps reach in these directions: the points, the ways out of there, and which clump it is."""
        along = u @ middles.T
        through = along**2 - (middles**2).sum(axis=1) + big**2  # below 0: it passes this clump by
        far = numpy.where(through > 0, along + numpy.sqrt(numpy.maximum(through, 0)), 0)
        one = far.argmax(axis=1)
        p = u * far.max(axis=1)[:, None]
        out = units(p - middles[one])
        return p * ((1 + 0.035 * numpy.sin(p @ wave.T + shift).sum(axis=1) / 2) * inside)[:, None], out, one

    long = min(0.042 * float(half.max()) ** 0.25, 0.3 * float(half.min()))
    w, l, h = 2 * half
    area = 1.15 * (0.8 * (w + l) * 2 * h + w * l)  # with its clumps
    many = int(d.get("leaves", 0)) or int(min(5.5 * area / (0.36 * long * long), 60000))
    if not d.get("leaves"):
        long = math.sqrt(5.5 * area / (0.36 * many))
    low = -0.42  # what is below this is cut off by the ground
    shoots = min(int(25 + 130 * float(half.min())), many // 14)
    on_shoots = shoots * 9
    u = units(rnd((4 * many + 2000, 3)) * 2 - 1)
    p, out, one = skin_of(u, 1 - min(0.3, 0.1 / float(half.min())) * rnd(len(u)) ** 1.6)
    above = numpy.flatnonzero(p[:, 2] > low)
    ends = p[above]
    above = above[: many - on_shoots]
    p, out, one = p[above], out[above], one[above]
    many = len(p) + on_shoots
    # Shoots grow out of it, mostly upwards, with leaves on both sides in turn.
    from_there = numpy.flatnonzero(p[:, 2] > -0.1)[(rnd(shoots) * (p[:, 2] > -0.1).sum()).astype(int)]
    ways = units(out[from_there] * 0.8 + (0, 0, 0.75) + 0.5 * (rnd((shoots, 3)) - 0.5))
    reach = (0.1 + 0.24 * rnd(shoots) ** 1.7)[:, None, None]
    t = numpy.linspace(0.1, 1, 9)[None, :, None]
    tips = (p[from_there][:, None] + ways[:, None] * t * reach).reshape(-1, 3)
    aside_of = numpy.repeat(ways, 9, axis=0)
    away = numpy.tile([1, -1, 1, -1, 1, -1, 1, -1, 0], shoots)[:, None] * units(numpy.cross(aside_of, (0.3, 0.2, 1)))
    to = numpy.concatenate([0.45 * out / half * half.min() + 1.15 * (rnd((len(p), 3)) - 0.5) + (0, 0, 0.3), aside_of + 0.9 * away + 0.3 * (rnd((on_shoots, 3)) - 0.5)])
    green = numpy.concatenate([(rnd(n + 1)[one] * 0.55 + 0.45 * rnd(len(p))), 0.75 + 0.25 * rnd(on_shoots)])
    size = numpy.concatenate([0.65 + 0.7 * rnd(len(p)), numpy.tile(numpy.linspace(0.95, 0.5, 9), shoots)])
    # As large as was asked for, with its leaves, and down to the ground.
    p, ends = numpy.concatenate([p, tips]), numpy.concatenate([ends, tips])
    least, most = ends.min(axis=0), ends.max(axis=0)
    least[2] = low
    grow_to, middle = (2 * half - 0.6 * long) / (most - least), (least + most) / 2

    def placed(q):
        return (q - middle) * grow_to + (0, 0, half[2])

    p = placed(p)
    near = p[:, 2] < long  # no leaf grows into the ground
    to[near, 2] = abs(to[near, 2])
    set_leaves(parts, small_leaf(long), p, units(to), 1.8 * (rnd(many) - 0.5), size, 0.02 + 0.96 * green)
    grid = numpy.linspace(-1, 1, 11)
    for axis in range(3):
        for at in (-1, 1):
            a, b = (v.ravel() for v in numpy.meshgrid(grid, grid, indexing="ij"))
            inner, _, _ = skin_of(units(numpy.insert(numpy.stack([a, b], axis=1), axis, at, axis=1)), 0.8)
            inner[:, 2] = numpy.maximum(inner[:, 2], low)
            faces = [(i * 11 + j, i * 11 + j + 1, i * 11 + j + 12, i * 11 + j + 11) for i in range(10) for j in range(10)]
            parts.add(placed(inner), faces, 1)


def rock(parts, d, rnd):
    """A boulder: broken faces whose edges the weather has rounded, with chips and hollows. It is closed, and exactly as
    large as asked for."""
    bm = bmesh.new()
    bmesh.ops.create_icosphere(bm, subdivisions=6, radius=1)
    p = numpy.array([v.co for v in bm.verts], dtype=numpy.float64)
    faces = numpy.array([[v.index for v in f.verts] for f in bm.faces])
    bm.free()
    way = rnd((16, 3)) * 2 - 1
    way /= numpy.linalg.norm(way, axis=1)[:, None]
    far = 0.7 + 0.3 * rnd(16)
    p /= (((numpy.maximum(p @ way.T, 0) / far) ** 14).sum(axis=1) + 0.8**14)[:, None] ** (1 / 14)
    start = Vector(100 * rnd(3))
    for wide, deep, chips in (0.9, 0.12, False), (0.55, 0.16, True), (0.3, 0.05, False), (0.17, 0.035, True), (0.09, 0.012, False):
        level = [noise.voronoi(v)[0][0] if chips else noise.fractal(v, 1, 2, 2) for v in (Vector(v) / wide + start for v in p)]
        p *= (1 + deep * numpy.array(level))[:, None]
    # It has lain there for long, on its flattest side.
    low, high = p.min(axis=0), p.max(axis=0)
    foot = low[2] + 0.24 * (high[2] - low[2])
    p[:, 2] = numpy.where(p[:, 2] < foot, foot - 0.12 * (foot - p[:, 2]), p[:, 2])
    low, high = p.min(axis=0), p.max(axis=0)
    parts.add((p - (low + high) / 2) / (high - low) * numpy.array(d["size"]), faces)


def ice(parts, d, rnd):
    """An ice cube that has begun to melt: round edges, and faces that are no longer quite flat. It is closed, and exactly
    as large as asked for."""
    half, n, at, verts, faces = numpy.array(d["size"], dtype=numpy.float64) / 2, 44, {}, [], []
    for axis in range(3):
        for side in (-1, 1):
            grid = numpy.empty((n + 1, n + 1), dtype=int)
            for i in range(n + 1):
                for j in range(n + 1):
                    p = [0, 0, 0]
                    p[axis], p[(axis + 1) % 3], p[(axis + 2) % 3] = side * n, 2 * i - n, 2 * j - n
                    if tuple(p) not in at:
                        at[tuple(p)] = len(verts)
                        verts.append(p)
                    grid[i, j] = at[tuple(p)]
            q = numpy.stack([grid[:-1, :-1], grid[1:, :-1], grid[1:, 1:], grid[:-1, 1:]], axis=-1).reshape(-1, 4)
            faces.append(q if side > 0 else q[:, ::-1])
    # More points near the edges, which are what bends.
    p = numpy.sin(numpy.array(verts) / n * 1.25) / math.sin(1.25) * half
    size = 2 * float(half.min())
    inner = half - 0.105 * size
    core = numpy.clip(p, -inner, inner)
    out = (p - core) / numpy.maximum(numpy.linalg.norm(p - core, axis=1), 1e-12)[:, None]
    p, start = core + out * 0.105 * size, Vector(100 * rnd(3))
    for wide, deep in (0.36, 0.013), (0.15, 0.0038), (0.06, 0.0006):
        p = p + out * deep * size * numpy.array([noise.noise(Vector(v) / (wide * size) + start) for v in p])[:, None]
    low, high = p.min(axis=0), p.max(axis=0)
    parts.add((p - (low + high) / 2) / (high - low) * 2 * half, numpy.concatenate(faces))


def hills(parts, d, rnd):
    """Land that goes down to 0 all around, and a bit further, with an uneven shore: a meadow, or hills if it is high for its
    size. Steep ones have ridges, as mountains do."""
    w, l, h = d["size"]
    short, start = min(w, l), 1000 * rnd(3)
    step = max(w, l) / (320 if FINE else 80)
    n, m = (max(int(v / step), 24) + 1 for v in (w, l))
    x, y = (v.ravel() for v in numpy.meshgrid(numpy.linspace(-w / 2, w / 2, n), numpy.linspace(-l / 2, l / 2, m), indexing="ij"))

    def uneven(size, detail, way=noise.fractal, *more, fade=1):
        co = numpy.stack([x / size + start[0], y / size + start[1], 0 * x + start[2]], axis=1).tolist()
        return numpy.array([way(p, fade, 2.1, detail, *more) for p in co])

    shore = min(max(7 * h, 0.05 * short), 0.5 * short)
    inside = numpy.minimum(w / 2 - abs(x), l / 2 - abs(y)) / shore
    inside -= 0.3 + 0.3 * numpy.clip(uneven(1.6 * shore, 4) * 1.6, -1, 1) if h < 0.05 * short else 0.08
    rise = numpy.clip(inside, 0, 1)
    rise = rise * rise * (3 - 2 * rise)
    if h > 0.2 * short:
        up = 0.25 + uneven(0.55 * short, 7, noise.ridged_multi_fractal, 1, 2)
    else:
        up = 1 + (0.45 if h < 0.05 * short else 0.8) * uneven(max(0.45 * short, 6 * h) if h > 0.05 * short else max(short / 6, 9 * h), 6)
        if h < 0.05 * short:
            up += 0.16 * uneven(max(short / 22, 1.5 * h), 5, fade=0.7)  # hummocks
    z = rise * numpy.maximum(up, 0.05)
    z = numpy.where(inside > 0, z * h / z.max(), 0.45 * h * numpy.maximum(inside, -1))
    i, j = (v.ravel() for v in numpy.meshgrid(numpy.arange(n - 1), numpy.arange(m - 1), indexing="ij"))
    a = i * m + j
    parts.add(numpy.stack([x, y, z], axis=1), numpy.stack([a, a + m, a + m + 1, a + 1], axis=1))


def bush(parts, d, rnd):
    """Leaves close together and a dark inside: a shrub of several clumps, with shoots that stick out of it, or a clipped
    hedge with its flat sides if it is long."""
    half = numpy.array(d["size"], dtype=numpy.float64) / 2
    if max(half[:2]) <= 1.8 * min(half[:2]):
        return shrub(parts, d, rnd, half)
    power, bulge = 9.0, 0.02
    long = min(0.034 * float(half.max()) ** 0.25, 0.3 * float(half.min()))
    w, l, h = 2 * half
    sides = numpy.array([l * h, l * h, w * h, w * h, w * l])
    many, leaf = int(d.get("leaves", 0)) or int(5.5 * sides.sum() / (0.36 * long * long)), small_leaf
    if many > 60000 and not d.get("leaves"):
        # A long one is seen from afar: more and simpler leaves, or they would be as large as hands.
        many, leaf = int(min(3 * sides.sum() / (0.3 * long * long), 130000)), far_leaf
        long = math.sqrt(3 * sides.sum() / (0.3 * many))
    wobble = [rnd(3) * 2 - 1 for _ in range(9)], math.tau * rnd(9)

    def skin_of(q, inside=1.0):
        """Points on a cube of half size 1 pushed to the surface, which isn't quite even."""
        q = q / ((abs(q) ** power).sum(axis=1) ** (1 / power))[:, None]
        p = q * half
        size = 1 + bulge * sum(numpy.sin(p @ (w / numpy.linalg.norm(w)) * (5 + 2.5 * k) + s) for k, (w, s) in enumerate(zip(*wobble))) / 3
        return p * (size * inside)[:, None], q

    side, q = numpy.searchsorted(numpy.cumsum(sides) / sides.sum(), rnd(many)).clip(0, 4), 2 * rnd((many, 3)) - 1
    for k, (axis, at) in enumerate(((0, -1), (0, 1), (1, -1), (1, 1), (2, 1))):
        q[side == k, axis] = at
    p, q = skin_of(q, 1 - min(0.3, 0.1 / float(half.min())) * rnd(many) ** 1.6)
    out = numpy.sign(q) * abs(q) ** (power - 1) / half
    out /= numpy.linalg.norm(out, axis=1)[:, None]
    to = 0.45 * out + 1.15 * (rnd((many, 3)) - 0.5) + (0, 0, 0.3)
    to /= numpy.linalg.norm(to, axis=1)[:, None]
    # As large as was asked for, with the leaves, and down to the ground.
    p *= 1 - 0.3 * long / half
    low = float(p[:, 2].min())
    p[:, 2] = numpy.where(p[:, 2] < 0, p[:, 2] * (half[2] - 0.2 * long) / -low, p[:, 2])
    up = (0, 0, half[2])
    set_leaves(parts, leaf(long), p + up, to, 1.8 * (rnd(many) - 0.5), 0.65 + 0.7 * rnd(many), 0.02 + 0.96 * rnd(many))
    grid = numpy.linspace(-1, 1, 9)
    for axis in range(3):
        for at in (-1, 1):
            a, b = (v.ravel() for v in numpy.meshgrid(grid, grid, indexing="ij"))
            inner, _ = skin_of(numpy.insert(numpy.stack([a, b], axis=1), axis, at, axis=1), numpy.full(81, 0.78))
            inner[:, 2] = numpy.maximum(numpy.where(inner[:, 2] < 0, inner[:, 2] / 0.74, inner[:, 2]), -half[2])
            faces = [(i * 9 + j, i * 9 + j + 1, i * 9 + j + 10, i * 9 + j + 9) for i in range(8) for j in range(8)]
            parts.add(inner + up, faces, 1)


def book(parts, d, rnd):
    """A bound book: a cover with a round back, and the block of pages set back in it. Its thinnest side is how thick it
    is and its longest how high. The back is on the left, and at the front if it stands."""
    size = [*(d.get("size") or [0.15, 0.22, 0.03])]
    size += [0.03] * (3 - len(size))
    flat = min(range(3), key=lambda i: size[i])
    thick = size.pop(flat)
    # As it lies: `w` from its back to the front edge, `l` along the back.
    along_y = size[1] >= size[0]
    (w, l), h = size if along_y else size[::-1], thick
    cover, back, over = min(0.0028, h / 6), 0.3 * h, min(0.004, w / 20)
    half = numpy.linspace(0, math.pi, 9)
    out = [(-w / 2 + back * (1 - math.sin(a)), -h / 2 * math.cos(a)) for a in half]
    inner = [(-w / 2 + cover + back * (1 - math.sin(a)), -(h / 2 - cover) * math.cos(a)) for a in half]
    outline = [(w / 2, -h / 2), *out[::1], (w / 2, h / 2), (w / 2, h / 2 - cover), *inner[::-1], (w / 2, cover - h / 2)]

    def put(outline, l, caps, slot, leaf=None):
        n = len(outline)
        verts = numpy.array([(x, y, z) for y in (-l / 2, l / 2) for x, z in outline])
        if not along_y:
            verts = verts[:, [1, 0, 2]] * (1, -1, 1)
        faces = [f[::-1] for f in caps] + [tuple(n + i for i in f) for f in caps]
        faces += [((i + 1) % n, n + (i + 1) % n, n + i, i) for i in range(n)]
        parts.add(standing(verts, flat), faces, slot, float(rnd()), leaf)

    n = len(outline)
    put(outline, l, [(i, i + 1, n - 2 - i, n - 1 - i) for i in range(n // 2 - 1)], 0)
    # The pages are a little hollow at the front, as the round back pushes them.
    z = h / 2 - cover - 1e-5
    edge = [(w / 2 - over - 0.12 * h * (1 - t * t), z * t) for t in numpy.linspace(-1, 1, 9)]
    edge += [(-w / 2 + back + cover, z), (-w / 2 + back + cover, -z)]
    put(edge[::-1], l - 2 * over, [tuple(range(len(edge)))], 1, numpy.array([(q, 0, 1) for _ in "ab" for _, q in edge[::-1]]))


def books(parts, d, rnd):
    """A row of books that stand, with their backs to the front: single ones, some of a series, a few that lean, and on
    each back what is printed there, so that a shelf behind something looks like one."""
    (w, deep, high), colors = d["size"], int(d.get("woods", 1))
    paper, gold, label = colors, colors + 1, colors + 2
    x, before, s = -w / 2, 0, high / 0.27

    def volume(x, t, dd, h, y, lean, cover, style, seed):
        one, own = Parts(), numpy.random.default_rng(seed).random
        book(one, {"size": [t, dd, h]}, own)
        back, piece = 0.3 * t, float(rnd())

        def onto(low, high, a, b, slot, lift=0.0003, n=5):
            """A patch that lies on the round back, between two heights and two angles."""
            verts = []
            for z, up in ((low, lift), (high, lift)) if lift < 0.0009 else ((low - 0.0012, 0), (low, lift), (high, lift), (high + 0.0012, 0)):
                for q in numpy.linspace(a * math.pi, b * math.pi, n):
                    out = unit(numpy.array([-math.cos(q) * back, -math.sin(q) * t / 2, 0]))
                    verts.append(numpy.array([-t / 2 * math.cos(q), -dd / 2 + back * (1 - math.sin(q)), z]) + out * up)
            rows = len(verts) // n
            faces = [(r * n + i, r * n + i + 1, (r + 1) * n + i + 1, (r + 1) * n + i) for r in range(rows - 1) for i in range(n - 1)]
            one.add(verts, faces, slot, piece)

        at = lambda part: part * h - h / 2
        ink = gold if own() < 0.6 else label
        if style in (0, 2):  # thin lines above and below
            for part in (0.05, 0.075, 0.915, 0.94):
                onto(at(part), at(part) + 0.0009 * s, 0.08, 0.92, ink)
        if style == 1:  # a label
            low, tall = at(0.62 + 0.08 * own()), 0.15 * h
            onto(low, low + tall, 0.1, 0.9, label if ink == gold else gold)
            for k in range(3):
                side = 0.12 * own()
                onto(low + tall * (0.2 + 0.24 * k), low + tall * (0.2 + 0.24 * k) + 0.0018 * s, 0.26 + side, 0.74 - side, 0, 0.0005)
        if style == 2:  # bound in leather, over cords
            for part in (0.2, 0.38, 0.56, 0.74):
                onto(at(part), at(part) + 0.0022 * s, 0, 1, 0, 0.0011, 9)
            onto(at(0.6), at(0.6) + 0.0022 * s, 0.25, 0.75, ink)
            onto(at(0.65), at(0.65) + 0.0022 * s, 0.32, 0.68, ink)
        if style in (0, 3, 4) and t > 0.011 * s:  # its title, letter by letter, as far as one can see it from there
            z, stop, wide = at(0.86 if style == 3 else 0.8), at(0.3 + 0.2 * own()), min(0.0035 * s / t, 0.2)
            while z > stop:
                z -= 0.0036 * s
                if own() > 0.17:
                    onto(z, z + 0.0024 * s, 0.5 - wide * (0.7 + 0.3 * own()), 0.5 + wide * (0.7 + 0.3 * own()), ink, n=3)
        if style > 0:
            onto(at(0.05), at(0.05) + 0.007 * s, 0.38, 0.62, ink, n=3)  # who printed it
        verts = numpy.concatenate(one.verts) + (t / 2, 0, h / 2)
        c, q = math.cos(lean), math.sin(lean)
        verts = verts @ numpy.array([[c, 0, q], [0, 1, 0], [-q, 0, c]]) + (x + h * q, y, -high / 2)
        parts.add(verts, one.faces, [{0: cover, 1: paper}.get(k, k) for k in one.slots], piece)

    while w / 2 - x > 0.012 * s:
        many = 1 if rnd() < 0.7 else 2 + int(3 * rnd())
        t, h = (0.013 + 0.034 * float(rnd()) ** 1.7) * s, high * (0.7 + 0.29 * float(rnd()))
        dd, cover, style, seed = deep * (0.72 + 0.26 * float(rnd())), int(colors * rnd()), int(5 * rnd()), int(1e6 * rnd())
        back, lean = 0.006 * float(rnd()), math.radians(6 + 9 * float(rnd())) if many == 1 and rnd() < 0.13 and h < before else 0
        for i in range(many):
            t = min(t, w / 2 - x)
            room_for = h * math.sin(lean) + t * math.cos(lean)
            if t < 0.008 * s or x + room_for > w / 2 + 1e-6:
                x = w / 2 if t < 0.008 * s else x
                lean = 0
                if x + t > w / 2 + 1e-6:
                    break
                room_for = t
            volume(x, t, dd, h, -deep / 2 + dd / 2 + back + 0.002 * float(rnd()), lean, cover, style, seed)
            x += room_for + (0.0004 + 0.0014 * float(rnd())) * s
        before = h * math.cos(lean)


def room(parts, d, rnd):
    """Walls and a ceiling around a space, with skirting boards. It has no floor; its walls go down below that, so that
    no light comes in under them."""
    w, l, h = (v / 2 if i < 2 else v for i, v in enumerate(d["size"]))
    wall, high = d.get("wall", 0.15), min(d.get("skirt", 0.1), h / 2)
    deep = 0.015 if high else 0
    rings = [(wall, -0.1), (wall, h + wall), (0, h)]
    rings += [(0, high), (0.003 - deep, high), (-deep, high - 0.003)] if high else []
    rings += [(-deep, -0.1)]
    verts = [(x * (w + out), y * (l + out), z) for out, z in rings for x, y in ((-1, -1), (1, -1), (1, 1), (-1, 1))]
    n = len(rings)

    def band(a, b):
        return [(4 * a + i, 4 * a + (i + 1) % 4, 4 * b + (i + 1) % 4, 4 * b + i) for i in range(4)]

    parts.add(verts, [*band(0, 1), (4, 5, 6, 7), (11, 10, 9, 8), *band(n - 1, 0), *(f for i in range(2, 3 if high else n - 1) for f in band(i, i + 1))])
    if high:
        parts.faces += [f for i in range(3, n - 1) for f in band(i, i + 1)]
        parts.slots += [1] * 4 * (n - 4)


HAIRS = 480000  # at most, on one part; of tall grass, whose blades are seen one by one, twice that


def few_corners(bm, most=3):
    """Blender leaves some faces without hairs where triangles, quads and others are mixed."""
    bmesh.ops.triangulate(bm, faces=[f for f in bm.faces if len(f.verts) > most])
    bm.normal_update()


def small_faces(me, around, size):
    """Cuts the large faces that hairs stand on, so that these can be closer together in one place than in another."""
    bm = bmesh.new()
    bm.from_mesh(me)
    few_corners(bm, 4)
    for _ in range(12):
        bm.normal_update()
        top = [f for f in bm.faces if around or f.normal.z > 0.5]
        edges = {e for f in top for e in f.edges if e.calc_length() > 1.5 * size}
        if not edges:
            break
        cuts = min(max(int(max(e.calc_length() for e in edges) / size), 1), 80) if all(len(f.verts) == 4 for f in top) and len(top) < 9 else 1
        bmesh.ops.subdivide_edges(bm, edges=list(edges), cuts=cuts, use_grid_fill=True)
        few_corners(bm, 4)
    few_corners(bm)
    bm.to_mesh(me)
    bm.free()


def low_things(scene, ob, reach):
    """What lies on a lawn or a rug so flat that hairs would come through: the middle, the size and the detail of each."""
    deps, out = bpy.context.evaluated_depsgraph_get(), []
    inside = ob.matrix_world.inverted()
    here = box(numpy.array([ob.matrix_world @ Vector(c) for c in ob.bound_box]))
    for o in scene.objects:
        if o is ob or o.type != "MESH" or o.hide_render or not o.visible_get() or airy(o):
            continue
        there = box(numpy.array([o.matrix_world @ Vector(c) for c in o.bound_box]))
        if (there[0] > here[1] + [0, 0, reach]).any() or (there[1] < here[0]).any():
            continue
        # Trees, bushes and stones stand in the grass, however many leaves and chips they have.
        if len(o.data.polygons) > 20000 and there[1][2] - there[0][2] > 2 * reach:
            continue
        me = o.evaluated_get(deps).data
        n, m = len(me.polygons), numpy.array(o.matrix_world)
        mid = numpy.empty(n * 3, dtype=numpy.float32)
        me.polygons.foreach_get("center", mid)
        mid = mid.reshape(-1, 3) @ m[:3, :3].T + m[:3, 3]
        up = (normals(me) @ numpy.linalg.inv(m[:3, :3]))[:, 2] > 0
        flat = []
        for i in numpy.flatnonzero(up & (mid[:, 2] < here[1][2] + reach) & (mid[:, 2] > here[0][2]))[:4000]:
            start = Vector((*mid[i][:2], here[1][2] + 1))
            hit, at, _, _ = ob.ray_cast(inside @ start, inside.to_3x3() @ Vector((0, 0, -1)))
            if hit and 0 < mid[i][2] - (ob.matrix_world @ at).z < reach:
                flat.append(i)
        if flat:
            faces = [box(numpy.array([o.matrix_world @ me.vertices[v].co for v in me.polygons[i].vertices])) for i in flat]
            low, high = numpy.min([f[0] for f in faces], axis=0), numpy.max([f[1] for f in faces], axis=0)
            out.append((low[:2], high[:2], min(max(float((f[1] - f[0])[:2].min()) for f in faces), float((high - low)[:2].min()))))
    return out


def make_way(scene, ob, long):
    """The points of a lawn or a rug that something flat lies on. Its faces get smaller along the edge of that."""
    things = low_things(scene, ob, 1.3 * long)
    if not things or ob.data.users > 1:
        return numpy.zeros(len(ob.data.vertices), dtype=bool)
    deps, world, seen = bpy.context.evaluated_depsgraph_get(), ob.matrix_world, {}
    lows, highs = (numpy.array([t[i] for t in things]) + e for i, e in ((0, -1e-3), (1, 1e-3)))

    def under(v):
        if v not in seen:
            p = world @ v.co
            if not ((lows < (p.x, p.y)) & (highs > (p.x, p.y))).all(axis=1).any():
                seen[v] = False
                return False
            start, left = world @ v.co + Vector((0, 0, 1e-5)), 1.3 * long
            while True:
                hit, at, _, _, other, _ = cast(scene, deps, start, Vector((0, 0, 1)), left)
                if not hit or other.original is not ob:
                    break
                left -= at.z - start.z + 1e-5
                start = at + Vector((0, 0, 1e-5))
            seen[v] = hit
        return seen[v]

    bm = bmesh.new()
    bm.from_mesh(ob.data)
    fresh = set(bm.faces)
    for _ in range(14):
        edges = set()
        for f in fresh if len(bm.faces) < 60000 else ():
            f.normal_update()
            if f.normal.z <= 0.5:
                continue
            p = [world @ v.co for v in f.verts]
            size = max((p[i] - p[i - 1]).length for i in range(len(p)))
            if size <= 0.8 * long:
                continue
            (x, y), (x2, y2) = ((fit(c.x for c in p), fit(c.y for c in p)) for fit in (min, max))
            near = [t for t in things if x < t[1][0] and x2 > t[0][0] and y < t[1][1] and y2 > t[0][1]]
            if near and (size > 0.5 * min(t[2] for t in near) or len({under(v) for v in f.verts}) > 1):
                edges |= {e for e in f.edges if e.calc_length() > 0.5 * max(e.calc_length() for e in f.edges)}
        if not edges:
            break
        ends = {v for e in edges for v in e.verts}
        cut = bmesh.ops.subdivide_edges(bm, edges=list(edges), cuts=1, use_grid_fill=True)
        ends |= {v for v in cut["geom_inner"] + cut["geom_split"] if isinstance(v, bmesh.types.BMVert)}
        ends = [v for v in ends if v.is_valid]
        bmesh.ops.triangulate(bm, faces=list({f for v in ends for f in v.link_faces if len(f.verts) > 4}))
        fresh = {f for v in ends for f in v.link_faces}
    few_corners(bm)
    bm.verts.index_update()
    gone = numpy.zeros(len(bm.verts), dtype=bool)
    for v in bm.verts:
        gone[v.index] = under(v)
    bm.to_mesh(ob.data)
    bm.free()
    return gone


def tend_hairs(scene):
    """Leaves out the hairs under what lies on them. A lawn too large for grass all over has it where the camera looks,
    less and less far away."""
    for ob in list(scene.objects):
        system = next((s for s in getattr(ob, "particle_systems", ()) if s.name == "Hairs"), None)
        if system is None or ob.type != "MESH" or ob.data.library:
            continue
        p, me = system.settings, ob.data
        group = ob.vertex_groups.get(system.vertex_group_density) if system.vertex_group_density else None
        bare = make_way(scene, ob, p.hair_length) if upright_now(ob) else numpy.zeros(len(me.vertices), dtype=bool)
        size = numpy.empty(len(me.polygons), dtype=numpy.float32)
        me.polygons.foreach_get("area", size)
        on = normals(me)[:, 2] > 0.5 if group or bare.any() else numpy.ones(len(size), dtype=bool)
        scale = float(numpy.prod(numpy.abs(ob.matrix_world.to_scale()))) ** (1 / 3)
        wild = ob.particle_systems.get("Stalks") is not None
        most, close = HAIRS * (2 if wild else 1), ((6.8 if wild else 5) / p.hair_length) ** 2  # so many on a square meter hide the ground
        faces, of = (numpy.empty(n, dtype=numpy.int32) for n in (len(me.polygons), len(me.loops)))
        me.polygons.foreach_get("loop_start", faces)
        me.loops.foreach_get("vertex_index", of)
        sides = numpy.diff(numpy.append(faces, len(of)))
        weight = numpy.ones(len(me.vertices))
        far = how_far(scene, ob, p.hair_length) if float(size[on].sum()) * close > 2 * most else None
        if far is not None:
            mean = numpy.add.reduceat(far[of], faces) / sides
            low, high = 0.0, 1e4
            for _ in range(40):  # as far from the camera as there are enough hairs to hide the ground
                reach = (low + high) / 2
                many = float((size[on] * numpy.minimum(1, (reach / numpy.maximum(mean[on], 1e-6)) ** 2)).sum()) * close * scale ** 2
                low, high = (reach, high) if many < most else (low, reach)
            weight = numpy.minimum(1, (low / numpy.maximum(far, 1e-6)) ** 2)
            p.count, p.radius_scale = most // 8, (0.036 if wild else 0.06) * p.hair_length
            if me.attributes.get(".under") is not None:
                me.attributes[".under"].data.foreach_set("value", weight.astype(numpy.float32))
        elif not bare.any() and (group is None or "bare" not in group.name):
            continue
        # A group of the same points with other numbers; its name tells that some may be bare.
        stands = numpy.zeros(len(weight), dtype=bool)
        stands[of[numpy.repeat(on, sides)]] = True
        group = group or ob.vertex_groups.new(name="Hairs")
        group.name = "Hairs, some bare" if bare.any() else "Hairs"
        for s in ob.particle_systems:
            if s.name in ("Hairs", "Stalks"):
                s.vertex_group_density = group.name
        group.remove(numpy.flatnonzero(~stands | bare).tolist())
        steps = numpy.maximum(numpy.ceil(weight * 200), 1) / 200
        for w in numpy.unique(steps[stands & ~bare]):
            group.add(numpy.flatnonzero(stands & ~bare & (steps == w)).tolist(), float(w), "REPLACE")


def upright_now(ob):
    return (ob.matrix_world.to_3x3() @ Vector((0, 0, 1))).normalized().z > 0.7


def how_far(scene, ob, long):
    """How far each point is from the camera, at its nearest if that moves; what it doesn't see counts as farther."""
    cam = scene.camera
    if cam is None or cam.type != "CAMERA" or cam.data.type != "PERSP":
        return None
    wide = [0.6 * cam.data.sensor_width / cam.data.lens * v for v in (1, scene.render.resolution_y / max(scene.render.resolution_x, 1))]
    moves = any(o.animation_data or o.constraints for o in (cam, cam.parent) if o)
    now = scene.frame_current
    co = numpy.column_stack([coords(ob.data), numpy.ones(len(ob.data.vertices))]) @ numpy.array(ob.matrix_world).T
    far = numpy.full(len(co), 1e9)
    for f in numpy.unique(numpy.linspace(scene.frame_start, scene.frame_end, 8).astype(int)) if moves else [now]:
        if f != scene.frame_current:
            scene.frame_set(int(f))
        at = (co @ numpy.array(cam.matrix_world.normalized().inverted()).T)[:, :3]
        away = numpy.linalg.norm(at, axis=1)
        out = numpy.maximum(abs(at[:, 0]) / wide[0], abs(at[:, 1]) / wide[1]) > numpy.maximum(-at[:, 2], 0) + 4 * long + 0.05 * away
        far = numpy.minimum(far, numpy.where(out, 5 * away, away))
    if scene.frame_current != now:
        scene.frame_set(now)
    return far


def grow_woods(ob, step):
    """What stands meters high on a hill are trees: a wood of small spruces, for hills in the distance. They are instances,
    so that there can be tens of thousands."""
    me, long = ob.data, step["height"]
    slots = Counter(p.material_index for p in me.polygons if p.normal.z > 0.5)
    own = me.materials[slots.most_common(1)[0][0]] if slots and len(me.materials) else None
    trees = bpy.data.collections.new("Woods of " + ob.name)
    for i in range(4):
        parts = Parts()
        conifer(parts, {"h": long, "sort": "spruce", "leaves": 2500}, numpy.random.default_rng(int(step.get("seed", 0)) + i).random)
        size = long / max(v[:, 2].max() for v in parts.verts)
        parts.verts = [v * size for v in parts.verts]
        tree = parts.mesh("Spruce of " + ob.name)
        for _ in range(2):
            tree.materials.append(own)
        trees.objects.link(bpy.data.objects.new(tree.name, tree))
    area = sum(p.area for p in me.polygons if p.normal.z > 0.3)
    apart = max(0.21 * long, math.sqrt(area / 45000))
    group = bpy.data.node_groups.new("Woods", "GeometryNodeTree")
    for way in ("INPUT", "OUTPUT"):
        group.interface.new_socket("Geometry", in_out=way, socket_type="NodeSocketGeometry")

    def node(kind, settings=(), **inputs):
        n = group.nodes.new(kind)
        for key, value in settings:
            setattr(n, key, value)
        for key, value in inputs.items():
            to = next(s for s in n.inputs if s.name.replace(" ", "_") == key and s.enabled)
            if isinstance(value, bpy.types.NodeSocket):
                group.links.new(value, to)
            else:
                to.default_value = value
        return n

    land = node("NodeGroupInput").outputs[0]
    way, spot = (node("ShaderNodeSeparateXYZ", Vector=node(kind).outputs[0]).outputs["Z"] for kind in ("GeometryNodeInputNormal", "GeometryNodeInputPosition"))
    dry = node("ShaderNodeMath", (("operation", "GREATER_THAN"),)), node("ShaderNodeMath", (("operation", "GREATER_THAN"),))
    for n, value, least in zip(dry, (way, spot), (0.3, 0.04 * long)):
        group.links.new(value, n.inputs[0])
        n.inputs[1].default_value = least
    both = node("ShaderNodeMath", (("operation", "MULTIPLY"),))
    group.links.new(dry[0].outputs[0], both.inputs[0])
    group.links.new(dry[1].outputs[0], both.inputs[1])
    # They stand in groups, old ones here and young ones there, with a glade between: an even row looks cut out of paper.
    place = node("GeometryNodeInputPosition").outputs[0]
    groups = [node("ShaderNodeTexNoise", Vector=place, Scale=1 / (much * long), Detail=3.0).outputs[0] for much in (7, 2.4)]
    glade = node("ShaderNodeMapRange", (("interpolation_type", "SMOOTHSTEP"),), Value=groups[0], From_Min=0.36, From_Max=0.46, To_Min=0.12, To_Max=1.0).outputs[0]
    spread = node("GeometryNodeDistributePointsOnFaces", (("distribute_method", "POISSON"),), Mesh=land, Selection=both.outputs[0],
                  Distance_Min=0.62 * apart, Density_Max=2.4 / apart**2, Density_Factor=glade, Seed=int(step.get("seed", 0)) % 9999)
    few = node("GeometryNodeCollectionInfo", Collection=trees, Separate_Children=True, Reset_Children=True)
    turned = node("FunctionNodeRandomValue", (("data_type", "FLOAT_VECTOR"),), Min=(0, 0, 0), Max=(0.07, 0.07, math.tau))
    out = lambda n: next(s for s in n.outputs if s.enabled)
    grown = node("ShaderNodeMapRange", Value=groups[1], From_Min=0.3, From_Max=0.7, To_Min=0.48, To_Max=0.94).outputs[0]
    apiece = node("FunctionNodeRandomValue", (("data_type", "FLOAT"),), Min=0.62, Max=1.18)
    large = node("ShaderNodeMath", (("operation", "MULTIPLY"),))
    for s, value in zip(large.inputs, (grown, out(apiece))):
        group.links.new(value, s)
    stand = node("GeometryNodeInstanceOnPoints", Points=spread.outputs[0], Instance=few.outputs[0], Pick_Instance=True, Rotation=out(turned), Scale=large.outputs[0])
    join, end = node("GeometryNodeJoinGeometry"), node("NodeGroupOutput")
    for part in (stand.outputs[0], land):
        group.links.new(part, join.inputs[0])
    group.links.new(join.outputs[0], end.inputs[0])
    ob.modifiers.new("Woods", "NODES").node_group = group


def grow_hairs(ob, step):
    """Hairs on the top of a shape, or all around it: the pile of a rug, the grass of a lawn, the fur of an animal."""
    me, long = ob.data, step["height"]
    for old in [m for m in ob.modifiers if m.type == "PARTICLE_SYSTEM" and m.name in ("Hairs", "Stalks") or m.type == "NODES" and m.name == "Woods"]:
        ob.modifiers.remove(old)
    if long <= 0:
        return
    if long >= 2.5 and not step["around"]:
        return grow_woods(ob, step)
    area = sum(f.area for f in me.polygons if step["around"] or f.normal.z > 0.5)
    if not area:
        raise Fail("no side of it looks up, for hairs to stand on; write fur %s for hairs all around" % short(long))
    # Fur is thin, and there is much of it; what stands only on top is grass or the yarn of a rug, in tufts.
    yarn = not step["around"] and long < 0.04
    grass = not step["around"] and not yarn
    wild = grass and long > 0.14  # nobody mows it
    most = HAIRS * (2 if wild else 1)
    thin = min(0.06 * long, 0.0004 + 0.006 * long) if step["around"] else (0.13 if yarn else 0.033 if wild else 0.06) * long
    tuft = 16 if yarn else 8
    dense = 1.5 / (long * thin)
    large = not step["around"] and area * dense > 2 * most
    small_faces(me, step["around"], max(math.sqrt(area) / 60, 4 * long) if large or grass else 1e9)
    faces = [f for f in me.polygons if step["around"] or f.normal.z > 0.5]
    ob.modifiers.new("Hairs", "PARTICLE_SYSTEM")
    system = ob.particle_systems[-1]
    system.name = "Hairs"
    system.seed = step.get("seed", 0)
    p = system.settings
    if len(faces) < len(me.polygons):
        group = ob.vertex_groups.new(name="Hairs")
        group.add(sorted({v for f in faces for v in f.vertices}), 1, "REPLACE")
        system.vertex_group_density = group.name
        area = sum(f.area for f in me.polygons if f.normal.z > -0.5)
    if grass:
        # Grass grows in patches, higher here and lower there.
        patches = ob.vertex_groups.new(name="Hair length")
        for v in me.vertices:
            start = v.co / long + Vector((step.get("seed", 0) % 997, 0, 0))
            here = (0.68, 0.7, 0.45, 0.3) if wild else (0.78, 0.5, 0.4, 0.35)
            here = max(here[0] + here[1] * noise.noise(start / 21) + here[2] * noise.noise(start / 6), here[3])
            patches.add([v.index], min(here, 1), "REPLACE")
        system.vertex_group_length = patches.name
        # Between the blades it is dark.
        if me.attributes.get(".under") is None:
            me.attributes.new(".under", "FLOAT", "POINT")
        me.attributes[".under"].data.foreach_set("value", [1.0] * len(me.vertices))
    # As close together as they need to be to hide what they stand on; thicker where that would be too many.
    many = area * dense
    count = min(many, most)
    p.type, p.name = "HAIR", "Hairs"
    p.count = max(int(count / tuft), 1)
    p.hair_step = p.render_step = p.display_step = 3
    p.hair_length, p.length_random = long, 0.6 if wild else 0.35
    p.emit_from, p.distribution, p.use_emit_random, p.use_modifier_stack = "FACE", "RAND", True, False
    p.child_type, p.child_percent, p.rendered_child_count = "INTERPOLATED", 1, tuft
    p.roughness_1, p.roughness_1_size = 0.22 * long, 0.4
    p.roughness_2, p.roughness_2_size = 0.12 * long, 1
    p.roughness_endpoint = 0.35 * long
    if long < 0.04:
        p.kink, p.kink_amplitude, p.kink_frequency = "CURL", 0.12 * long, 2
    if yarn:
        p.clump_factor, p.clump_shape, p.roughness_2, p.roughness_endpoint = 0.85, 0.2, 0.3 * long, 0.5 * long
    p.root_radius, p.tip_radius = 1, 0.08 if wild else 0.3
    if wild:
        p.roughness_1, p.roughness_endpoint, p.clump_factor = 0.3 * long, 0.6 * long, 0.3
    p.radius_scale = thin * min((many / count) ** 0.5, 3)
    if step["around"]:
        # It lies down along the body.
        p.normal_factor, p.object_align_factor = 0.5 * p.normal_factor, (0, 0, -0.35 * p.normal_factor)
        p.hair_length = long
        p.roughness_1, p.roughness_2, p.roughness_endpoint, p.clump_factor = 0.1 * long, 0.05 * long, 0.12 * long, 0.25
    slots = Counter(f.material_index for f in faces)
    p.material = slots.most_common(1)[0][0] + 1
    if wild:
        # Above the blades stand stalks with seeds, thin at the foot.
        ob.modifiers.new("Stalks", "PARTICLE_SYSTEM")
        more = ob.particle_systems[-1]
        more.name, more.seed = "Stalks", step.get("seed", 0) + 1
        s = more.settings
        s.type, s.name, s.count = "HAIR", "Stalks", max(int(min(area * 0.5 / long**1.5, 30000)), 1)
        s.hair_step = s.render_step = s.display_step = 4
        s.hair_length, s.length_random = 1.75 * long, 0.5
        s.emit_from, s.distribution, s.use_emit_random, s.use_modifier_stack = "FACE", "RAND", True, False
        s.root_radius, s.tip_radius, s.radius_scale, s.shape = 0.35, 1, 0.002 + 0.004 * long, 0.6
        s.roughness_1, s.roughness_1_size, s.roughness_2, s.roughness_endpoint = 0.25 * long, 0.8, 0.05 * long, 0.3 * long
        s.brownian_factor = 0.06
        more.vertex_group_density, more.vertex_group_length = system.vertex_group_density, system.vertex_group_length
        me.materials.append(stalk())
        s.material = len(me.materials)


def stalk():
    """Dry grass, light and yellowish."""
    mat = bpy.data.materials.get("Stalks") or bpy.data.materials.new("Stalks")
    skin = mat.node_tree.nodes.get("Principled BSDF")
    skin.inputs["Base Color"].default_value, skin.inputs["Roughness"].default_value = (0.27, 0.215, 0.085, 1), 0.8
    return mat


# ------------------------------------------------------------ steps: several shapes, one closed solid


def turn(rot):
    """The rotation matrix of x, y, z angles in degrees. Quarter turns are exact."""
    (cx, sx), (cy, sy), (cz, sz) = ((round(math.cos(a), 15), round(math.sin(a), 15)) for a in map(math.radians, rot))
    return (numpy.array([[cz, -sz, 0], [sz, cz, 0], [0, 0, 1]]) @ numpy.array([[cy, 0, sy], [0, 1, 0], [-sy, 0, cy]])
            @ numpy.array([[1, 0, 0], [0, cx, -sx], [0, sx, cx]]))


def angles(m):
    """The x, y, z angles in degrees of a rotation matrix."""
    return [math.degrees(a) for a in Matrix(m.tolist()).to_euler()]


def coords(me):
    co = numpy.empty(len(me.vertices) * 3, dtype=numpy.float32)
    me.vertices.foreach_get("co", co)
    return co.reshape(-1, 3).astype(numpy.float64)


def put_coords(me, co):
    # Rounded, so that faces that meet in the text also meet exactly here.
    me.vertices.foreach_set("co", (numpy.round(co, 6) + 0.0).astype(numpy.float32).ravel())
    me.update()


def is_closed(me):
    """Every edge between exactly two faces: the surface has an inside."""
    uses = numpy.empty(len(me.loops), dtype=numpy.int32)
    me.loops.foreach_get("edge_index", uses)
    return len(me.edges) > 0 and bool((numpy.bincount(uses, minlength=len(me.edges)) == 2).all())


def outward(bm):
    """Turns the faces so that they look out. Blender guesses that from the farthest face, which some outlines get wrong."""
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    if bm.calc_volume(signed=True) < 0 and all(len(e.link_faces) == 2 for e in bm.edges):
        bmesh.ops.reverse_faces(bm, faces=bm.faces)


def volume(me):
    bm = bmesh.new()
    bm.from_mesh(me)
    v = bm.calc_volume(signed=True)
    bm.free()
    return v


def from_curve(spec):
    """Text and tubes as a closed mesh."""
    data = make_data({**spec, "solid": None})
    if isinstance(data, bpy.types.Mesh):
        return data
    ob = bpy.data.objects.new("bench", data)
    bench().collection.objects.link(ob)
    me = bpy.data.meshes.new_from_object(ob.evaluated_get(evaluate()))
    curve = ob.data
    bpy.data.objects.remove(ob)
    bpy.data.curves.remove(curve)
    bm = bmesh.new()
    bm.from_mesh(me)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-5)
    outward(bm)
    bm.to_mesh(me)
    bm.free()
    return me


def placed_mesh(spec, at, rot, scale, slot, slots):
    """A shape as a mesh in the coordinates of the text."""
    me = from_curve(spec) if spec["kind"] in ("text", "tube") else make_mesh(spec, solid=True)
    me.transform(Matrix())
    put_coords(me, coords(me) * scale @ turn(rot).T + at)
    if numpy.prod(scale) < 0:
        me.flip_normals()
    for _ in range(slots):
        me.materials.append(None)  # so that face slots survive being combined
    index = numpy.empty(len(me.polygons), dtype=numpy.int32)
    me.polygons.foreach_get("material_index", index)
    me.polygons.foreach_set("material_index", index + slot)
    return me


BENCH = "blendpeek bench"


def bench():
    """A scene of its own to combine shapes in, so that large scenes don't slow it down."""
    return bpy.data.scenes.get(BENCH) or bpy.data.scenes.new(BENCH)


def evaluate():
    layer = bench().view_layers[0]
    layer.update()
    return layer.depsgraph


def weld(bm, dist):
    """Joins points in the same place, but not where a face comes by twice, like around a hole that touches its
    edge: the face would fall in two, and one of them would close the hole."""
    groups = {}
    for v, to in bmesh.ops.find_doubles(bm, verts=bm.verts, dist=dist)["targetmap"].items():
        groups.setdefault(to, [to]).append(v)
    joined = {}
    for to, (first, *others) in groups.items():
        faces, taken = set(first.link_faces), [first]
        for v in others:
            near = {e.other_vert(v) for e in v.link_edges}
            if faces.isdisjoint(v.link_faces) or not near.isdisjoint(taken):
                joined[v] = to
                taken.append(v)
                faces.update(v.link_faces)
    bmesh.ops.weld_verts(bm, targetmap=joined)


def clean(me):
    """Joins flat faces and straight edges that combining left in pieces."""
    for welded in (True, False):
        bm = bmesh.new()
        bm.from_mesh(me)
        area = sum(f.calc_area() for f in bm.faces)
        if welded:
            weld(bm, 2e-6)
            bmesh.ops.dissolve_degenerate(bm, dist=2e-6, edges=bm.edges)
        bmesh.ops.dissolve_limit(bm, angle_limit=math.radians(0.05), verts=bm.verts, edges=bm.edges, delimit={"MATERIAL"})
        ok = len(bm.faces) > 0 and all(e.is_manifold for e in bm.edges)
        # The surface has to stay the same.
        ok = ok and abs(sum(f.calc_area() for f in bm.faces) - area) < 1e-4 * area
        if ok:
            bm.to_mesh(me)
        bm.free()
        if ok:
            return


def combine(a, b, how):
    """Mesh `a` with `b` added ("UNION"), cut out ("DIFFERENCE"), or where both are ("INTERSECT"). Uses up both."""
    both_closed = is_closed(a) and is_closed(b)
    ends = numpy.array([box(coords(m)) for m in (a, b) if m.vertices]) if how == "UNION" else []
    whole = numpy.array([ends[:, 0].min(0), ends[:, 1].max(0)]) if len(ends) else None
    obs = [bpy.data.objects.new("bench", m) for m in (a, b)]
    for ob in obs:
        bench().collection.objects.link(ob)
    mod = obs[0].modifiers.new("with", "BOOLEAN")
    mod.object, mod.operation = obs[1], how
    mod.material_mode = "INDEX"
    known = [e.identifier for e in mod.bl_rna.properties["solver"].enum_items]
    out = None
    # The quick solver needs closed shapes, and always gives one back: sometimes the first as it was, without the second.
    for solver in ["MANIFOLD", "EXACT"] if both_closed and "MANIFOLD" in known else ["EXACT"]:
        mod.solver = solver
        if out is not None:
            bpy.data.meshes.remove(out)
        out = bpy.data.meshes.new_from_object(obs[0].evaluated_get(evaluate()))
        full = whole is None or (bool(out.vertices) and numpy.allclose(box(coords(out)), whole, atol=1e-3 * max(numpy.ptp(whole, axis=0).max(), 1e-3)))
        if full and (is_closed(out) or not both_closed):
            break
    for ob in obs:
        bpy.data.objects.remove(ob)
    if not full:
        bpy.data.meshes.remove(out)
        return joined([a, b])
    for me in (a, b):
        bpy.data.meshes.remove(me)
    clean(out)
    return out


def joined(meshes):
    """One mesh from several that don't touch."""
    if len(meshes) == 1:
        return meshes[0]
    bm = bmesh.new()
    for me in meshes:
        bm.from_mesh(me)
    for me in meshes[1:]:
        bpy.data.meshes.remove(me)
    bm.to_mesh(meshes[0])
    bm.free()
    return meshes[0]


def box(co):
    return numpy.array([co.min(0), co.max(0)])


def apart(a, b, gap=1e-5):
    return bool((a[0] > b[1] + gap).any() or (b[0] > a[1] + gap).any())


def in_groups(meshes):
    """Puts shapes that don't touch each other together, so they can be combined at once."""
    groups = []
    for me in meshes:
        b = box(coords(me))
        for g in groups:
            if all(apart(b, o) for o in g[1]):
                g[0].append(me)
                g[1].append(b)
                break
        else:
            groups.append(([me], [b]))
    return [joined(g[0]) for g in groups]


def span(b):
    return ", ".join("%s %s..%s" % (a, short(lo), short(hi)) for a, lo, hi in zip("xyz", *b))


def short(v):
    return ("%.3f" % v).rstrip("0").rstrip(".").replace("-0", "0") if abs(v) < 5e-4 else ("%.3f" % v).rstrip("0").rstrip(".")


def step_shapes(step, part, home, slots):
    """The shapes of `add`, `cut`, `keep` or `hole`, in the coordinates of the text."""
    d = dict(step["data"])
    here = box(coords(part))
    reach = float(numpy.linalg.norm(here[1] - here[0])) * 4 + 1
    axis = "xyz".index(d.get("axis", "z"))
    drill, kind, depth = step["kind"] == "hole", step["kind"], None
    through = d.pop("through", False)
    if drill:
        kind = "cylinder" if "r" in d else "cube"
        depth, back = d.pop("depth", None), d.pop("back", False)
        through = not depth
        if kind == "cube":
            w, t = d["size"]
            d.pop("axis", None)
            d["size"] = [[reach, w, t], [w, reach, t], [w, t, reach]][axis]
        else:
            d["h"] = reach
    elif through:
        d["h"] = reach
    out = []
    for c in step["copies"]:
        at = step_place(step, c, home)
        if through:
            # Where it is along its own axis makes no difference.
            way = turn(c["rot"])[:, axis]
            at = at + way * (here.mean(axis=0) - at).dot(way)
        me = placed_mesh({"kind": kind, "data": d, "name": "step", "smooth": step["smooth"]}, at * 0, c["rot"], c["scale"], step["slot"], slots)
        if kind in ("cylinder", "cone", "sphere", "icosphere", "torus", "lathe", "tube") and "sides" not in d:
            shaded(me, {"shade": 30})
        co = coords(me)
        if step["on"] is not None:
            # `on 0.2`: the lowest point is at that height.
            at[2] = step["on"] + c["at"][2] - (0 if step["lifted"] else co[:, 2].min())
        if drill and depth:
            # From outside to `depth` below the first surface it meets.
            way = numpy.zeros(3)
            way[axis] = -1 if not back else 1
            start = at.copy()
            start[axis] = here[0][axis] - 1 if back else here[1][axis] + 1
            tree = BVHTree.FromPolygons(coords(part).tolist(), [list(p.vertices) for p in part.polygons])
            hit = tree.ray_cast(Vector(start), Vector(way))[0]
            surface = hit[axis] if hit else (here[0] if back else here[1])[axis]
            at[axis] = surface + way[axis] * (depth - reach / 2)
        put_coords(me, co + at)
        out.append(me)
    return out


def solid(spec):
    """The shape of a line after its steps: one mesh around the place where the first shape is."""
    s = spec["solid"]
    slots = max([len(spec.get("mats", []))] + [st.get("slot", 0) + 1 for st in s["steps"]])
    home = numpy.array(s["home"], dtype=numpy.float64)
    for st in s["steps"]:
        if st.get("leans"):
            for c in st["copies"]:
                c["at"] = (turn(s["rot"]) @ c["at"]).tolist()
                c["rot"] = angles(turn(s["rot"]) @ turn(c["rot"])) if any(c["rot"]) else s["rot"]
            if st["op"] != "hole":
                note(spec, "the %s leans like the first shape; give it a 'rot' for another way" % st["op"])
    part = placed_mesh(spec, home * 0, s["rot"], s["scale"], 0, slots)
    # Heights count from the surface it will stand on.
    lift = numpy.array([0, 0, -coords(part)[:, 2].min() if "on" in spec and not spec.get("lifted") else 0])
    home += lift
    groups = {}  # each copy of the parent has the same children
    for c in spec["copies"]:
        groups.setdefault(c["parent"], []).append(c)
    copies = next(iter(groups.values()))
    wide = across(s, copies, part, home, lift)
    if wide:
        bpy.data.meshes.remove(part)
        return each_in_its_place(spec, list(groups.values()), wide, lift)
    places = together(spec, copies, part, home, lift)
    if places is None:
        spec["first"] = coords(part)
        put_coords(part, coords(part) + home)
    else:
        part = all_copies(spec, copies, part, places)
        s["together"] = True
        home = places.mean(axis=0)
        s["home"] = home - lift
        spec["first"] = coords(part) - home
        GONE.update(c["name"] for g in groups.values() for c in g[1:])
        spec["copies"] = [{**g[0], "at": (s["home"] + s["moved"]).tolist(), "rot": [0, 0, 0], "scale": [1, 1, 1]} for g in groups.values()]
    middle = home
    if any(s["moved"]) and max(abs(home[:2])) < 1e-9 and not any(a for c in spec["copies"] for a in c["rot"][:2]):
        # What was built around 0 0 0 and then moved is placed by that point, and so are its copies.
        middle = home * 0
        spec["first"] = spec["first"] + home
        for c in spec["copies"]:
            c["at"] = [a - h for a, h in zip(c["at"], s["home"])]
    own = turn(s["rot"]) if spec["kind"] == "prism" else turn(s["rot"]) @ numpy.array(lying(spec["data"]))
    part = run_steps(spec, part, home, slots, own)
    put_coords(part, coords(part) - middle)
    way, much = turn(s["rot"]), s["scale"][0]
    hairy = any(st["op"] == "pile" for st in s["steps"])  # they stand on what looks up in the mesh
    if not s.get("holds") or much <= 0 or max(s["scale"]) - min(s["scale"]) > 1e-9 or hairy or "soft" in spec:
        much = 1
    even = all(max(c["scale"]) - min(c["scale"]) < 1e-9 for c in spec["copies"])
    if (any(s["rot"]) or much != 1) and even and not s.get("together") and not (hairy and any(s["rot"][:2])):
        # Not only its mesh is turned, but the object: so its children turn with it, and the grain of its wood. They are
        # larger or smaller with it, too.
        put_coords(part, coords(part) @ way / much)
        spec["first"] = spec["first"] @ way / much
        if "soft" in spec:
            spec["soft"] = spec["soft"][0], way.T @ spec["soft"][1]
        for c in spec["copies"]:
            c["rot"], c["scale"] = angles(turn(c["rot"]) @ way), [v * much for v in c["scale"]]
        s["much"] = much
    index = numpy.empty(len(part.polygons), dtype=numpy.int32)
    part.polygons.foreach_get("material_index", index)
    part.materials.clear()
    part.polygons.foreach_set("material_index", index)
    bm = bmesh.new()
    bm.from_mesh(part)
    for name in [l.name for l in bm.loops.layers.uv]:
        bm.loops.layers.uv.remove(bm.loops.layers.uv[name])
    bm.loops.layers.uv.new("UVMap")
    box_uv(bm)
    bm.to_mesh(part)
    bm.free()
    part.name = label(spec)
    return part


def across(s, copies, first, home, lift):
    """The steps that are about several copies where these are, as a window cut into a wall of boards, and not about the
    first one with all others like it: they reach over more than one of them, either over all or not even to the first."""
    steps = [st for st in s["steps"] if "copies" in st]
    if len(copies) < 3 or s.get("sure") or s["turned"] or any(s["moved"]) or any(st["op"] == "add" for st in steps):
        return []
    if any(any(c["rot"]) or any(v != 1 for v in c["scale"]) for c in copies):
        return []
    places = numpy.array([c["at"] for c in copies]) + lift
    boxes = box(coords(first))[None] + places[:, None]
    way = int(numpy.ptp(places, axis=0).argmax())
    long, out = boxes[0, 1, way] - boxes[0, 0, way], []
    for st in steps:
        if not any(st["given"]) or st.get("on") is not None:
            continue
        for c in st["copies"]:
            b = rough_box(st, step_place(st, c, home), c)
            there = touching(b, boxes)
            # A box or a hole along all of them does the same to each.
            alike = st["kind"] in ("cube", "hole") and not any(c["rot"]) and b[0, way] <= boxes[:, 0, way].min() and b[1, way] >= boxes[:, 1, way].max()
            if there.sum() > 1 and (there.all() and not alike or not there[0]) and b[1, way] - b[0, way] > 1.5 * long:
                out.append(st)
                break
    return out


def each_in_its_place(spec, groups, wide, lift):
    """Every copy with a mesh of its own, cut by what reaches it where it is. The first that is left is returned, and
    `each` has all; None is one that is all cut away."""
    s, copies = spec["solid"], groups[0]
    begin, met = numpy.array(copies[0]["at"]), Counter()
    spec["each"], left = {}, None
    base = placed_mesh(spec, begin * 0, s["rot"], s["scale"], 0, 1)
    around_it = box(coords(base))
    bpy.data.meshes.remove(base)
    for j, c in enumerate(copies):
        at = numpy.array(c["at"], dtype=numpy.float64)
        here, steps, gone = around_it + at + lift, [], False
        for k, st in enumerate(s["steps"]):
            mine = copy.deepcopy(st)
            if any(st is w for w in wide):
                reach = [a for a in mine["copies"] if touching(rough_box(st, step_place(st, a, at + lift), a), here[None])[0]]
                met[k] += bool(reach)
                if not reach:
                    gone |= st["op"] == "keep"
                    continue
                mine["copies"] = reach
            elif "copies" in mine:
                for a in mine["copies"]:
                    a["at"] = [v + d if g else v for v, d, g in zip(a["at"], at - begin, st["given"])]
            steps.append(mine)
        one = {**spec, "name": c["name"], "copies": [dict(c)], "solid": {**s, "home": at.tolist(), "steps": steps, "sure": True}}
        me = None
        if not gone:
            try:
                me = shaded(solid(one), one)
            except Fail as e:
                if "nothing is left after" not in str(e):
                    raise
        if me is not None and left is None:
            left = me
            for k in ("first", "soft"):
                if k in one:
                    spec[k] = one[k]
            s["much"] = one["solid"].get("much", 1)
        for g in groups:
            spec["each"][g[j]["name"]] = me
            g[j].update({k: list(one["copies"][0][k]) for k in ("at", "rot", "scale")})
    if left is None:
        raise Fail("nothing is left of any copy")
    for k, n in met.items():
        st = s["steps"][k]
        reach = numpy.array([rough_box(st, step_place(st, a, begin + lift), a) for a in st["copies"]])
        where = span(numpy.array([reach[:, 0].min(axis=0), reach[:, 1].max(axis=0)]))
        many = "%d of the %d copies" % (n, len(copies)) if n < len(copies) else "all %d copies" % n
        note(spec, "the %s at %s is done to %s where they are" % (st["op"], where, many))
    return left


def together(spec, copies, first, home, lift):
    """Where the copies of the first shape are, if the steps are about all of them: a seat added across two supports
    makes one solid, not two supports with a seat each. None if the steps are about each copy."""
    s = spec["solid"]
    steps = [st for st in s["steps"] if "copies" in st]
    if len(copies) < 2 or s["turned"] or not any(any(st["given"]) for st in steps):
        return None
    places = numpy.array([c["at"] for c in copies]) - s["moved"] + lift
    boxes = numpy.array([box(coords(first) * c["scale"] @ turn(c["rot"]).T + at) for c, at in zip(copies, places)])
    one = box(coords(first) + home)[None]
    if all(misses(one, steps, shift, home) for shift in (home * 0, home * (1, 1, 0), home)):
        if misses(boxes, steps, home * 0, places.mean(axis=0)):
            return None
        if "{" not in spec["name"]:
            return places
        # `Leg_{1}` wants each by itself: what is at another copy is that one's.
        for st in steps:
            mine = [c for c in st["copies"] if touching(rough_box(st, step_place(st, c, home), c), one).any()]
            st["copies"] = mine or st["copies"]
    elif numpy.allclose(places[0], home):
        # Tied together by what is added to them.
        tied = numpy.arange(len(copies)) == 0
        adds = [rough_box(st, step_place(st, c, home), c) for st in steps if st["op"] == "add" and any(st["given"]) for c in st["copies"]]
        used = [False] * len(adds)
        found = True
        while found:
            found = False
            for i, b in enumerate(adds):
                if not used[i] and (touching(b, boxes[tied]).any() or any(u and not apart(b, a) for u, a in zip(used, adds))):
                    used[i] = found = True
                    tied |= touching(b, boxes)
        if tied.all():
            return places
    return None


def all_copies(spec, copies, first, places):
    """The copies of the first shape as one mesh, in the coordinates of the text."""
    shapes = []
    for c, at in zip(copies, places):
        me = first.copy()
        put_coords(me, coords(first) * c["scale"] @ turn(c["rot"]).T + at)
        if numpy.prod(c["scale"]) < 0:
            me.flip_normals()
        shapes.append(me)
    bpy.data.meshes.remove(first)
    part, *others = in_groups(shapes)
    for me in others:
        part = combine(part, me, "UNION")
    note(spec, "the %d copies are one object, because the steps are about all of them" % len(places))
    return part


def step_place(st, c, home):
    """Where a step's shape goes. What isn't given is the middle of the first shape."""
    return numpy.array([a if g else a + h for a, g, h in zip(c["at"], st["given"], home)])


def around(steps, home, own):
    """The steps as if they were written around the middle of the first shape, before that was turned and placed."""
    if any(st.get("on") is not None for st in steps):
        return None
    moved = []
    for st in steps:
        st = dict(st)
        if "copies" in st:
            st["copies"] = [{**c, "at": list(home + own @ numpy.array([a if g else 0.0 for a, g in zip(c["at"], st["given"])])),
                             "rot": list(Matrix((own @ turn(c["rot"])).tolist()).to_euler())} for c in st["copies"]]
            st["given"] = [True] * 3
        moved.append(st)
    return moved


def run_steps(spec, part, home, slots, own):
    """Adds to a shape and cuts it, in the coordinates of the text. `own` is how the first shape is turned."""
    steps = spec["solid"]["steps"]
    before, width = None, 0  # the part as it was before the bevels right before a shell
    here = box(coords(part))[None]
    # What swells reaches farther than it does yet.
    here = here + sum(abs(st["height"]) for st in steps if st["op"] == "puff") * numpy.array([[[-1], [1]]])
    lots = [here[0]]
    now = misses(here, steps, home * 0, home) if home.any() and not spec["solid"].get("sure") else 0
    if now:
        # Written from the middle of the first shape instead of in the same coordinates, sideways or also in height. An
        # outline has points of its own around that, and so have its steps: with them they also turn.
        beside = home * (1, 1, 0)
        ways = [(beside, True, "X and Y of the steps"), (home, False, "the steps"), (beside, False, "X and Y of the steps")]
        within = around(steps, home, own)
        if within and (spec["kind"] in ("lathe", "prism") or not numpy.allclose(own, numpy.eye(3))):
            ways.insert(0 if spec["kind"] in ("lathe", "prism") else 1, (None, False, "the steps"))
        found = []
        for shift, buried, what in ways:
            if shift is None or shift.any():
                found.append((misses(here, within if shift is None else steps, home * 0 if shift is None else shift, home, buried), len(found), shift, what))
        # One of many may be a mistake of its own, which is said where it is made.
        many = sum("copies" in st for st in steps)
        best = min(found, key=lambda f: (round(f[0], 6), f[1]), default=None)
        if best and spec["kind"] in ("lathe", "prism") and found[0][2] is None and found[0][0] <= best[0] + 1:
            best = found[0]  # the page says so, and boxes around turned shapes are a rough measure
        if best and best[0] < now - 1e-6 and 4 * best[0] <= many + 1e-6:
            _, _, shift, what = best
            if shift is None:
                spec["solid"]["steps"] = steps = within
            else:
                for st in steps:
                    for c in st.get("copies", []):
                        c["at"] = [a + h if g else a for a, g, h in zip(c["at"], st["given"], shift)]
            if shift is not None or spec["kind"] not in ("lathe", "prism"):  # for an outline the page says so
                note(spec, what + " were read from the center of the first shape" + (", and turn with it" if shift is None and not numpy.allclose(own, numpy.eye(3)) else ""))
    for st in steps:
        op = st["op"]
        if op in ("add", "cut", "keep", "hole"):
            here = box(coords(part))
            shapes = step_shapes(st, part, home, slots)
            if op in ("cut", "hole"):
                reach = [(me, box(coords(me))) for me in shapes]
                shapes = [me for me, there in reach if not apart(here, there)]
                outside = [(me, there) for me, there in reach if apart(here, there)]
                for me, there in outside:
                    bpy.data.meshes.remove(me)
                if outside and not spec["solid"].get("sure"):
                    also = ", and so are %d more of its copies" % (len(outside) - 1) if len(outside) > 1 else ""
                    note(spec, "the %s at %s is outside the part, which spans %s%s" % (op, span(outside[0][1]), span(here), also))
            if op == "keep" and len(shapes) > 1:
                whole = shapes[0]
                for me in shapes[1:]:
                    whole = combine(whole, me, "UNION")
                shapes = [whole]
            how = {"add": "UNION", "keep": "INTERSECT"}.get(op, "DIFFERENCE")
            lots += [box(coords(me)) for me in shapes] if op == "add" else []
            for me in in_groups(shapes):
                had, whole, there = volume(part), is_closed(part), box(coords(me)) if len(me.vertices) else here
                part = combine(part, me, how)
                # Crumbs are nothing: a shape cut by the same one, turned.
                if not len(part.polygons) or how != "UNION" and whole and volume(part) < 1e-5 * had:
                    raise Fail("nothing is left after the %s at %s" % (op, span(there)))
                if how == "DIFFERENCE" and is_closed(part) and abs(volume(part) - had) < 1e-9 * max(had, 1e-9):
                    note(spec, "the %s takes nothing away; the part spans %s" % (op, span(here)))
        elif op == "bevel":
            before = before or part.copy()
            width = max(width, st["width"])
            bevel(part, st, own)
        elif op == "shell":
            plain = spec["kind"] == "lathe" and st is steps[0] and not spec["solid"].get("together")
            part = shell(part, st, before, width, own, plain and (lambda step: turned_inside(spec, step, own, home, slots)))
        elif op == "noise":
            first = next(iter(spec.get("mats") or [None]), None)
            clear = first is not None and clear_through(bpy.data.materials.get(first["name"]))
            part = bumps(part, st, home, spec.get("smooth") is not False, 1 if clear else 3)
        elif op == "puff":
            soft = st["height"] > 0 and spec["kind"] == "cube" and all(s["op"] == "bevel" for s in steps[:steps.index(st)]) and like_cloth(spec)
            part = upholstered(spec, part, home, own, width, st["height"]) if soft else puff(part, st["height"])
            if soft:
                before, width = None, 0
        elif op == "melt":
            part = melted(part, st["radius"])
        elif op == "flute":
            flute(part, st, home, own, spec["kind"] in ("lathe", "prism"))
        elif op == "wrap":
            part = wrapped(part, st["radius"])
        elif op == "arc":
            part = in_circle(part, st["radius"], home, own)
        elif op == "mirror":
            other = part.copy()
            way, by = turn(st["after"]["turned"]), numpy.array(st["after"]["moved"]) + home
            co = (coords(other) - home) @ way.T + by
            co[:, st["axis"]] = 2 * (st["at"] or 0) - co[:, st["axis"]]
            put_coords(other, (co - by) @ way + home)
            other.flip_normals()
            part = combine(part, other, "UNION")
        if before is not None and op != "bevel":
            bpy.data.meshes.remove(before)
            before, width = None, 0
    if before is not None:
        bpy.data.meshes.remove(before)
    # What is added far from the rest is a mistake in its place.
    lots = numpy.array(lots)
    tied = numpy.arange(len(lots)) == 0
    for _ in range(len(lots)):
        tied |= numpy.array([touching(b, lots[tied]).any() for b in lots])
    lost = [b for b, t in zip(lots, tied) if not t and (numpy.maximum(lots[tied][:, 0].min(axis=0) - b[1], b[0] - lots[tied][:, 1].max(axis=0)) > numpy.ptp(lots[0], axis=0).max()).any()]
    if lost:
        note(spec, "what is added at %s is far from the rest, which spans %s" % (span(lost[0]), span(numpy.array([lots[tied][:, 0].min(axis=0), lots[tied][:, 1].max(axis=0)]))))
    return part


def touching(b, boxes, gap=1e-5):
    """Which of the boxes a box touches."""
    return ((b[0] <= boxes[:, 1] + gap) & (boxes[:, 0] <= b[1] + gap)).all(axis=1)


def misses(grown, steps, shift, home, buried=False):
    """How many steps don't touch what is there before them, if all are moved by `shift`: one of two copies is half a step.
    With `buried` also those that would add nothing, because they are inside of it."""
    count = 0
    for st in steps:
        for c in st.get("copies", []):
            share = 1 / len(st["copies"])
            at = step_place(st, c, home) + shift * numpy.array(st["given"])
            b = rough_box(st, at, c)
            if not touching(b, grown).any():
                count += share
            elif st["op"] == "add":
                count += share * (buried and bool(((grown[:, 0] <= b[0]) & (b[1] <= grown[:, 1])).all(axis=1).any()))
                grown = numpy.concatenate([grown, b[None]])
    return count


def rough_box(st, at, c):
    """About where a shape of a step is."""
    d, kind = st["data"], st["kind"]
    if kind in ("hole", "text") or d.get("through"):
        way = numpy.abs(turn(c["rot"])[:, "xyz".index(d.get("axis", "z"))])
        half = way * 1e9 + max(d.get("r") or d.get("size") or [0.01])
        return numpy.array([at - half, at + half])
    if kind == "tube":
        co, wide = numpy.array(d["points"], dtype=numpy.float64), d["radius"]
    else:
        me = make_mesh({"kind": kind, "data": d, "name": "rough"}, solid=True)
        co, wide = coords(me), 0
        bpy.data.meshes.remove(me)
    b = box(co * c["scale"] @ turn(c["rot"]).T + at) + [[-wide], [wide]]
    if st["on"] is not None:
        b[:, 2] += st["on"] + c["at"][2] - (at[2] if st["lifted"] else b[0, 2])
    return b


def bevel(me, step, own):
    bm = bmesh.new()
    bm.from_mesh(me)
    bm.normal_update()
    lo, hi = box(coords(me))
    near = 1e-4 * float((hi - lo).max())
    sharp = [e for e in bm.edges if len(e.link_faces) == 2 and e.calc_face_angle_signed(0) > math.radians(30)]

    def found(which, to, near):
        way = Vector(to @ (SIDES[which] if which in SIDES else numpy.eye(3)["xyz".index(which)]))
        if which not in SIDES:
            return [e for e in sharp if abs((e.verts[1].co - e.verts[0].co).normalized().dot(way)) > 0.9999]
        far = max(v.co.dot(way) for v in bm.verts)
        return [e for e in sharp if all(far - v.co.dot(way) < near for v in e.verts)]

    # The sides are those of the world, or else those of the shape itself, if it is turned. A round rim may be a little
    # higher than the edge inside it.
    edges = set(sharp if not step["edges"] else [])
    for which in step["edges"]:
        tries = (found(which, to, by) for by in (near, step["width"]) for to in (numpy.eye(3), own))
        edges.update(next(filter(None, tries), []))
    edges = [e for e in sharp if e in edges]
    if not edges:
        bm.free()
        raise Fail("bevel found no sharp %s edges" % " or ".join({"z": "vertical"}.get(e, e) for e in step["edges"]))
    bmesh.ops.bevel(bm, geom=edges, offset=step["width"], offset_type="OFFSET", segments=step["seg"], profile=0.5,
                    affect="EDGES", clamp_overlap=True)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=2e-6)
    bm.to_mesh(me)
    bm.free()


SIDES = {"left": (-1, 0, 0), "right": (1, 0, 0), "front": (0, -1, 0), "back": (0, 1, 0), "bottom": (0, 0, -1), "top": (0, 0, 1)}


def finer(bm, cell):
    """Divides the faces until no edge is much longer than `cell`."""
    while len(bm.faces) < 60000:
        long = [e for e in bm.edges if e.calc_length() > cell * 1.001]
        if not long:
            break
        bmesh.ops.subdivide_edges(bm, edges=long, cuts=1, use_grid_fill=True)
    bm.normal_update()
    for f in [f for f in bm.faces if len(f.verts) > 4]:
        if not filled(bm, f, cell * 0.8):
            bmesh.ops.triangulate(bm, faces=[f])
    bmesh.ops.delete(bm, geom=[e for e in bm.edges if not e.link_faces], context="EDGES")
    bmesh.ops.delete(bm, geom=[v for v in bm.verts if not v.link_faces], context="VERTS")


def filled(bm, f, gap):
    """Even triangles instead of a face with many corners, which stay as they are."""
    ring, start = list(f.verts), f.verts[0].co.copy()
    u = f.normal.orthogonal().normalized()
    v = f.normal.cross(u)
    flat = numpy.array([((p.co - start).dot(u), (p.co - start).dot(v)) for p in ring])
    low, high = flat.min(axis=0), flat.max(axis=0)
    x, y = numpy.meshgrid(numpy.arange(low[0], high[0], gap), numpy.arange(low[1], high[1], gap * 0.866))
    x[1::2] += gap / 2
    p = numpy.stack([x.ravel(), y.ravel()], axis=1)
    inside, far = numpy.zeros(len(p), bool), numpy.full(len(p), numpy.inf)
    for a, b in zip(flat, numpy.roll(flat, -1, axis=0)):
        way, to = b - a, p - a
        over = (a[1] > p[:, 1]) != (b[1] > p[:, 1])
        inside ^= over & (to[:, 0] < way[0] * to[:, 1] / (way[1] or 1))
        t = numpy.clip(to @ way / max(way @ way, 1e-20), 0, 1)
        far = numpy.minimum(far, numpy.linalg.norm(to - t[:, None] * way, axis=1))
    p = p[inside & (far > gap / 2)]
    points = [Vector(c) for c in (*flat, *p)]
    _, _, tris, of, _, _ = mathutils.geometry.delaunay_2d_cdt(points, [], [list(range(len(ring)))], 1, 1e-7)
    if not tris or any(len(o) != 1 for o in of) or len(of) != len(points):
        return False
    # An image on the face stays where it was.
    maps = []
    for layer in bm.loops.layers.uv.values():
        uv = numpy.array([l[layer].uv for l in f.loops])
        maps.append((layer, numpy.linalg.lstsq(numpy.c_[flat, numpy.ones(len(flat))], uv, rcond=None)[0]))
    verts = ring + [bm.verts.new(start + u * float(a) + v * float(b)) for a, b in p]
    index, smooth = f.material_index, f.smooth
    bm.faces.remove(f)
    for t in tris:
        corners = [verts[of[i][0]] for i in t]
        there = bm.faces.get(corners)
        if there:  # an ear folded back flat: neither of the two is needed
            bm.faces.remove(there)
            continue
        new = bm.faces.new(corners)
        new.material_index, new.smooth, new.normal = index, smooth, u.cross(v)
        for layer, to in maps:
            for l, i in zip(new.loops, t):
                c = points[of[i][0]]
                l[layer].uv = numpy.array((c[0], c[1], 1)) @ to
    return True


def flute(me, step, home, own, outline=False):
    """Grooves side by side around a round shape, as a round wheel cuts them into glass or stone: hollow, with narrow lands
    between them and arches at their ends. Ribs if the depth is negative. Heights count from the 0 0 0 of an `outline`, if
    that fits."""
    n, depth = step["count"], step["depth"]
    put_coords(me, (coords(me) - home) @ own)  # with the axis along Z
    co = coords(me)
    near = 1e-6 * max(1.0, float(abs(co).max()))
    to_wall = numpy.hypot(co[:, 0], co[:, 1]).max()
    if abs(depth) >= to_wall:
        raise Fail("the grooves are deeper than the shape, which is %s from the axis to the outside" % short(to_wall))
    far = numpy.hypot(co[:, 0], co[:, 1]) > to_wall / 2
    around = len(numpy.unique(numpy.round(numpy.arctan2(co[far, 1], co[far, 0]), 4)))
    if around < 4 * n:
        raise Fail("%d grooves need a round shape with at least %d sides; this one has %d" % (n, 4 * n, around))
    low, high = co[:, 2].min(), co[:, 2].max()
    for zero in ((0, home[2]) if outline else (home[2],)):
        ends = [None if step[k] is None else step[k] - zero for k in ("from", "to")]
        a, b = (low if ends[0] is None else ends[0]), (high if ends[1] is None else ends[1])
        if a < b and a < high and b > low:
            break
    if a >= b or a >= high or b <= low:
        raise Fail("no part of the shape is between %s and %s; along its axis it goes from %s to %s" % tuple(short(v + home[2]) for v in (a, b, low, high)))
    bm = bmesh.new()
    bm.from_mesh(me)
    # The wall needs more rows of points where they end, and a few behind that, or all of the smooth wall there would
    # look bent.
    arch, rows = min(1.3 * math.pi * to_wall / n, (b - a) / 2.2), 14
    steps = [-0.3 * arch, -0.14 * arch, -0.05 * arch] + [arch * (1 - math.cos(math.pi / 2 * i / rows)) for i in range(rows + 1)]
    cuts = []
    if ends[0] is not None and a > low:
        cuts += [a + s for s in steps]
    if ends[1] is not None and b < high:
        cuts += [b - s for s in steps]
    for z in cuts:
        bmesh.ops.bisect_plane(bm, geom=[*bm.verts, *bm.edges, *bm.faces], dist=near, plane_co=(0, 0, z), plane_no=(0, 0, 1))
    bm.normal_update()
    to = {}
    for v in bm.verts:
        r = math.hypot(v.co.x, v.co.y)
        if r < 1e-9 or not a - 0.31 * arch <= v.co.z <= b + 0.31 * arch:
            continue
        out = Vector((v.co.x / r, v.co.y / r, 0))
        if not any(f.normal.dot(out) > 0.4 for f in v.link_faces):
            continue
        u = 2 * ((math.atan2(v.co.y, v.co.x) * n / math.tau) % 1) - 1
        level = 1 - 1.09 * u * u
        for end, way in ((ends[0], v.co.z - a), (ends[1], b - v.co.z)):
            if end is not None:
                level -= max(1 - way / arch, 0) ** 2
        level = 0.035 * math.log1p(math.exp(level / 0.035))  # no sharp edge where a groove begins
        to[v] = v.co - out * min(depth * level, 0.95 * r)
    if not to:
        bm.free()
        raise Fail("flute found no round wall")
    for v, p in to.items():
        v.co = p
    bm.to_mesh(me)
    bm.free()
    put_coords(me, coords(me) @ own.T + home)


def bumps(me, step, home, smooth=True, detail=3):
    """Moves the surface out by 0 to `height`, in bumps about `size` wide: hills from a plane, a rock from a ball, with
    edges if it is `flat`. Less `detail` leaves out the small ones, as on melting ice."""
    bm = bmesh.new()
    bm.from_mesh(me)
    bm.normal_update()
    b = box(coords(me))
    large, whole = float((b[1] - b[0]).max()), is_closed(me)
    wide = step["size"] or large / (2 if whole else 3)
    finer(bm, max(wide * (0.65 if whole and not smooth else 0.2 if whole else 0.125), large / 200))
    if whole and smooth and not step["side"]:
        # The sides of a bevel would still show.
        for _ in range(3):
            bmesh.ops.smooth_vert(bm, verts=bm.verts, factor=0.5, use_axis_x=True, use_axis_y=True, use_axis_z=True)
        # That makes it smaller, a thin one the most.
        now = box(numpy.array([v.co for v in bm.verts]))
        size = (b[1] - b[0]) / numpy.maximum(now[1] - now[0], 1e-9)
        for v in bm.verts:
            v.co = Vector((numpy.array(v.co) - now[0]) * size + b[0])
    bm.normal_update()
    verts, way = list(bm.verts), None
    if step["side"]:
        way = Vector(SIDES[step["side"]])
        verts = [v for v in verts if any(f.normal.dot(way) > 0.5 for f in v.link_faces)]
        if not verts:
            bm.free()
            raise Fail("noise found no %s" % step["side"])
    middle, start = Vector(home), Vector(step["from"])
    level = numpy.array([noise.fractal((v.co - middle) / wide + start, 1, 2, detail) for v in verts])
    level = (level - level.min()) / max(level.max() - level.min(), 1e-9)
    if step["clear"] is not None:
        far = numpy.array([(v.co - middle).length for v in verts])
        t = numpy.clip((far - step["clear"]) / wide, 0, 1)
        level *= t * t * (3 - 2 * t)
        if level.max() < 1e-6:
            bm.free()
            raise Fail("with 'clear %s' no part of the shape is left for the noise" % short(step["clear"]))
        level /= level.max()
    to = [v.co + (way or v.normal) * (float(l) * step["height"]) for v, l in zip(verts, level)]
    for v, co in zip(verts, to):
        v.co = co
    bm.to_mesh(me)
    bm.free()
    put_coords(me, coords(me))
    return me


def unlike(made):
    """No two cushions lie in the same folds: copies get the mesh turned around or mirrored."""
    ways = {}
    for spec, c, ob in made:
        if "soft" not in spec or ob.type != "MESH":
            continue
        flat, own = spec["soft"]
        k = ways.setdefault(spec["name"], [0, {0: ob.data}])
        way, k[0] = k[0] % 4, k[0] + 1
        if way not in k[1]:
            me, sign = k[1][0].copy(), numpy.ones(3)
            sign[[i for i in range(3) if i != flat]] = ((1, 1), (-1, -1), (-1, 1), (1, -1))[way]
            local = coords(me) @ own
            middle = box(local).mean(axis=0)
            put_coords(me, ((local - middle) * sign + middle) @ own.T)
            if way > 1:
                me.flip_normals()
            k[1][way] = me
        ob.data = k[1][way]


def like_cloth(spec):
    """Whether the first material is cloth or leather, or at least as dull."""
    first = next(iter(spec.get("mats") or [None]), None)
    mat = first and bpy.data.materials.get(first["name"])
    for n in mat.node_tree.nodes if mat and mat.node_tree else ():
        if n.type == "BSDF_PRINCIPLED":
            value = {k: n.inputs[k].default_value for k in ("Roughness", "Metallic", "Transmission Weight", "Emission Strength", "Sheen Weight") if k in n.inputs}
            return value.get("Sheen Weight", 0) > 0 or value["Roughness"] >= 0.7 and not any(value.get(k) for k in ("Metallic", "Transmission Weight", "Emission Strength"))
    return False


def upholstered(spec, part, home, own, width, height):
    """A box as the cushion of a sofa."""
    local = (coords(part) - home) @ own
    b = box(local)
    rnd = numpy.random.default_rng(sum(map(ord, spec["name"]))).random
    size = [*(b[1] - b[0])]
    points, faces = cushion(size, width, height, rnd)
    spec["soft"] = min(range(3), key=lambda i: size[i]), own  # for copies, which shall not look the same
    slot = part.polygons[0].material_index if len(part.polygons) else 0
    me = bpy.data.meshes.new(part.name)
    me.from_pydata(((points + b.mean(axis=0)) @ own.T + home).tolist(), [], faces)
    me.polygons.foreach_set("material_index", [slot] * len(me.polygons))
    me.polygons.foreach_set("use_smooth", [True] * len(me.polygons))
    flat_uv(me)
    bpy.data.meshes.remove(part)
    return me


def melted(me, r):
    """All parts flow into each other like clay: the corners between them get the radius `r`, their edges lose their
    sharpness."""
    import openvdb

    if not is_closed(me):
        raise Fail("melt needs a closed shape, and this one has an open side")
    size = box(coords(me))
    least = math.sqrt(sum(f.area for f in me.polygons) / 150000)
    cell = max(min(r / 3, float((size[1] - size[0]).max()) / 120), least)
    if cell > r / 1.5:
        raise Fail("melt %g is too fine for a shape of this size; from %.2g on it works" % (r, 1.6 * cell))
    me.calc_loop_triangles()
    tri = numpy.empty(len(me.loop_triangles) * 3, dtype=numpy.int32)
    me.loop_triangles.foreach_get("vertices", tri)
    co, quad = (coords(me) / cell).astype(numpy.float32), numpy.empty((0, 4), dtype=numpy.uint32)
    tri = tri.reshape(-1, 3).astype(numpy.uint32)
    # Out until what is near each other touches, and back.
    for by in r / cell, -r / cell, 0:
        wide = abs(by) + 4
        space = openvdb.FloatGrid.createLevelSetFromPolygons(co, tri, quad, openvdb.createLinearTransform(1.0), wide)
        if by == 0:
            # Blurred, so that the edges don't show the steps of the cells.
            low, high = space.evalActiveVoxelBoundingBox()
            low = [v - 3 for v in low]
            far = numpy.empty([h - l + 4 for l, h in zip(low, high)], dtype=numpy.float32)
            space.copyToArray(far, ijk=low)
            for a in (numpy.moveaxis(far, i, 0) for i in range(3)):
                a[2:-2] = (a[:-4] + a[4:] + 4 * (a[1:-3] + a[3:-1]) + 6 * a[2:-2]) / 16
            space = openvdb.FloatGrid(wide)
            space.copyFromArray(far, ijk=low)
        co, tri, quad = space.convertToPolygons(isovalue=by, adaptivity=0)
        if not len(co):
            raise Fail("melt %g leaves nothing of this shape, so thin is it" % r)
    new = bpy.data.meshes.new("melted")
    new.from_pydata(co.tolist(), [], tri.tolist() + quad.tolist())
    ends = numpy.empty(len(new.edges) * 2, dtype=numpy.int32)
    new.edges.foreach_get("vertices", ends)
    a, b = numpy.concatenate([ends.reshape(-1, 2), ends.reshape(-1, 2)[:, ::-1]]).T
    co, many = co.astype(numpy.float64), numpy.bincount(a, minlength=len(co))[:, None]
    for _ in range(3):
        co += 0.5 * (numpy.stack([numpy.bincount(a, co[b, i], len(co)) for i in range(3)], axis=1) / many - co)
    # As large as before.
    now = box(co)
    put_coords(new, (co - now[0]) / numpy.maximum(now[1] - now[0], 1e-9) * (size[1] - size[0]) + size[0])
    if volume(new) < 0:
        new.flip_normals()
    for m in me.materials:
        new.materials.append(m)
    if len({f.material_index for f in me.polygons}) > 1:
        old = BVHTree.FromPolygons([v.co for v in me.vertices], [tuple(f.vertices) for f in me.polygons])
        of = [f.material_index for f in me.polygons]
        new.polygons.foreach_set("material_index", [of[old.find_nearest(f.center)[2]] for f in new.polygons])
    bpy.data.meshes.remove(me)
    return new


def puff(me, height):
    """The flat sides swell out like those of a cushion: the widest by `height` in its middle, none at their edges,
    which are pulled in, all but the corners."""
    bm = bmesh.new()
    bm.from_mesh(me)
    b = box(coords(me))
    finer(bm, float((b[1] - b[0]).max()) / 36)
    bm.normal_update()
    bm.verts.index_update()
    bm.faces.index_update()
    # Which faces lie in one plane with their neighbors.
    side = {}
    for f in bm.faces:
        if f in side:
            continue
        side[f], todo = f, [f]
        while todo:
            a = todo.pop()
            for c in (l.face for e in a.edges for l in e.link_loops):
                if c not in side and c.normal.dot(f.normal) > 0.99999:
                    side[c] = f
                    todo.append(c)
    wide = {}
    for f, first in side.items():
        wide[first] = wide.get(first, 0) + f.calc_area()
    # The little faces that something round is made of are no flat sides.
    wide = {first for first, a in wide.items() if a > 0.01 * sum(wide.values())}
    of = [{side[f] for f in v.link_faces} for v in bm.verts]
    free = numpy.array([not v.is_boundary and len(s) == 1 and s <= wide for v, s in zip(bm.verts, of)])
    co = numpy.array([v.co for v in bm.verts])
    tris = numpy.array([[l.vert.index for l in t] for t in bm.calc_loop_triangles()])
    # A skin under even pressure: how far it goes is the solution of a Poisson equation on the sides.
    n, (i, j, k) = len(co), tris.T
    area = numpy.linalg.norm(numpy.cross(co[j] - co[i], co[k] - co[i]), axis=1) / 2
    real = area > 1e-6 * area.mean()  # three points in a line are none
    push = numpy.bincount(tris.ravel(), numpy.repeat(area / 3, 3), n) * free
    ends, pull = [], []
    for a, c, d in ((i, j, k), (j, k, i), (k, i, j)):
        u, v = co[c] - co[a], co[d] - co[a]
        ends.append((c, d))
        pull.append((u * v).sum(axis=1) * real / numpy.where(real, 4 * area, 1))
    (p, q), w = numpy.concatenate(ends, axis=1), numpy.concatenate(pull)
    whole = numpy.bincount(p, w, n) + numpy.bincount(q, w, n)

    def pulled(h):
        return (whole * h - numpy.bincount(p, w * h[q], n) - numpy.bincount(q, w * h[p], n)) * free

    def solved(rest):
        h, to, size = numpy.zeros(n), rest.copy(), rest @ rest
        start = size
        for _ in range(2000):
            if size <= 1e-10 * start or not size:
                break
            back = pulled(to)
            if to @ back <= 0:
                break
            step = size / (to @ back)
            h += step * to
            rest = rest - step * back
            new = rest @ rest
            to, size = rest + new / size * to, new
        return h

    h = solved(push)
    if h.max() <= 0:
        bm.free()
        raise Fail("puff needs a flat side to swell out, like those of a cube")
    # Nor does a narrow one do anything, such as the strips around a cylinder.
    high = {}
    for s, v, inner in zip(of, h, free):
        if inner:
            first = next(iter(s))
            high[first] = max(high.get(first, 0), v)
    free = numpy.array([bool(f) and high[next(iter(s))] > 0.05 * h.max() for s, f in zip(of, free)])
    h *= height / h.max() * free
    # A cover can't stretch: where it rises steeply from an edge, it pulls that in.
    up = numpy.array([f.normal for f in bm.faces])[[t[0].face.index for t in bm.calc_loop_triangles()]]
    rise = sum(h[a][:, None] * numpy.cross(up, co[d] - co[c]) for a, c, d in ((i, j, k), (j, k, i), (k, i, j)))
    steep = numpy.stack([numpy.bincount(tris.ravel(), numpy.repeat(rise[:, x] / 2, 3), n) for x in range(3)], axis=1)
    steep /= numpy.maximum(numpy.bincount(tris.ravel(), numpy.repeat(area, 3), n), 1e-12)[:, None]
    for x in range(3):
        edge = steep[:, x] * ~free * abs(height) / 3
        edge += solved(-pulled(edge))
        co[:, x] += edge
    for v, at, l in zip(bm.verts, co, h):
        v.co = Vector(at) + (v.link_faces[0].normal * float(l) if l else Vector())
    bm.to_mesh(me)
    bm.free()
    put_coords(me, coords(me))
    return me


def shell(me, steps, before, width, own, outline=None):
    """Hollows the part out, leaving a wall, with sides open or none. `before` is the part without its last bevels,
    `outline` finds the space in the outline of a shape that is only turned."""
    insides = []
    for side in steps["open"] or [None]:
        step = {**steps, "open": side}
        inside = why = None
        try:
            inside = shrunk(me, step, width, own)
            if inside is None and before is not None and width < 1.5 * step["wall"]:
                # Behind a small bevel the wall has a plain corner.
                inside = shrunk(before, step, 0, own)
        except Fail as e:
            why = e
        found = [inside] if inside else outline(step) if outline else []
        if not found:
            raise why or Fail("can't hollow this shape with a wall of %s; try a thinner one, or shell before bevel and flute, or cut the inside out" % ("%g" % step["wall"]))
        insides += found
    for inside in insides:
        me = combine(me, inside, "DIFFERENCE")
    return me


def turned_inside(spec, step, own, home, slots):
    """The space inside the walls of a lathe shape, from its outline, where details may be finer than the wall."""
    d, s = spec["data"], spec["solid"]
    much = s["scale"][0]
    if d.get("size") or much <= 0 or not numpy.allclose(s["scale"], much):
        return []
    way = 0
    if step["open"]:
        # Along its axis, as a side of the world or of the shape itself.
        sides = [(own.T @ SIDES[step["open"]])[2], SIDES[step["open"]][2]]
        way = next((round(v) for v in sides if abs(v) > 0.99), 0)
        if not way:
            return []
    points = [tuple(p) for p in d["points"]]
    if points[0] == points[-1]:
        points.pop()
    else:
        points = [(0, points[0][1]), *points, (0, points[-1][1])]
    points = numpy.array([p for i, p in enumerate(points) if p != points[i - 1]], dtype=numpy.float64)
    size = numpy.ptp(points, axis=0).max()
    points /= size
    wall, floor = step["wall"] / much / size, (step["floor"] or step["wall"]) / much / size
    after = numpy.roll(points, -1, axis=0)
    if (points[:, 0] * after[:, 1] - after[:, 0] * points[:, 1]).sum() < 0:
        points = points[::-1]
        after = numpy.roll(points, -1, axis=0)
    along = after - points
    along /= numpy.linalg.norm(along, axis=1)[:, None]
    out = numpy.stack([along[:, 1], -along[:, 0]], axis=1)
    axis = (points[:, 0] < 1e-7) & (after[:, 0] < 1e-7)
    end = (points[:, 1] * way).max() if way else 0
    flat, middle = out[:, 1] * way > 0.9, (points[:, 0] < 1e-7) | (after[:, 0] < 1e-7)
    within = flat & middle & (points[:, 1] * way > end - wall)
    if within.any():
        # A round rim may be a little higher than the flat side inside it.
        end = (points[within, 1] * way).max()
    opened = flat & (abs(points[:, 1] * way - end) < 1e-4) & (abs(after[:, 1] * way - end) < 1e-4) & (way != 0)
    if way and not opened.any():
        return []
    walls = numpy.where(out[:, 1] < -0.9, floor, wall)
    solid = ~axis & ~opened
    # All lines where the space could end: the walls moved in, and around corners that stick into it.
    spots, lines = [], []

    def line(*places, closed=False):
        n = len(spots)
        spots.extend(places)
        lines.extend((n + i, n + i + 1) for i in range(len(places) - 1))
        if closed:
            lines.append((n + len(places) - 1, n))

    line(*points, closed=True)
    # A thick floor is as high everywhere, also above a rounded foot.
    base, under = -math.inf, solid & (out[:, 1] < -0.9)
    if floor > wall and under.any():
        base = points[under, 1].min() + floor
        line((0, base), (1.1 * points[:, 0].max(), base))
    ways = []
    for i in range(len(points)):
        a, b, t, o, w = points[i], after[i], along[i], out[i], walls[i]
        if solid[i]:
            # On through the open side.
            line(a - o * w - t * w * opened[i - 1], b - o * w + t * w * opened[(i + 1) % len(points)])
            if solid[i - 1] and along[i - 1][0] * t[1] - along[i - 1][1] * t[0] < -1e-6:
                r = max(w, walls[i - 1])
                line(*(a + (r * math.cos(v * math.tau / 32), r * math.sin(v * math.tau / 32)) for v in range(32)), closed=True)
        elif opened[i]:
            ways.append((min(a[0], b[0]), max(a[0], b[0]), sorted((a[1], a[1] + 2 * w * way))))
            line(a, b, b + o * 2 * w, a + o * 2 * w, closed=True)
    at, _, faces, *_ = mathutils.geometry.delaunay_2d_cdt([Vector(p) for p in spots], lines, [], 0, 1e-7)
    at = numpy.array(at, dtype=numpy.float64)
    faces = numpy.array([f for f in faces if len(f) == 3])
    middle = at[faces].mean(axis=1)
    # Inside the shape, or in front of its open side ...
    x, y = middle[:, 0, None], middle[:, 1, None]
    crosses = (points[:, 1] > y) != (after[:, 1] > y)
    with numpy.errstate(divide="ignore", invalid="ignore"):
        side = points[:, 0] + (y - points[:, 1]) * (after[:, 0] - points[:, 0]) / (after[:, 1] - points[:, 1])
    room = (crosses & (x < side)).sum(axis=1) % 2 == 1
    for left, right, (low, high) in ways:
        room |= (middle[:, 0] > left) & (middle[:, 0] < right) & (middle[:, 1] > low) & (middle[:, 1] < high)
    # ... and not in a wall.
    a, t = points[solid], along[solid]
    far = numpy.linalg.norm((after - points)[solid], axis=1)
    to = middle[:, None] - a
    by = (to * t).sum(axis=2)
    beside = (by > 0) & (by < far)
    to -= numpy.clip(by, 0, far)[..., None] * t
    # The circles around corners are drawn with 32 sides.
    room &= (numpy.linalg.norm(to, axis=2) > numpy.where(beside, 0.9999, 0.995) * walls[solid]).all(axis=1) & (middle[:, 1] > base)
    then = {}
    for f in faces[room]:
        for a, b in ((f[0], f[1]), (f[1], f[2]), (f[2], f[0])):
            if a in then.get(b, ()):
                then[b].remove(a)
            else:
                then.setdefault(a, []).append(b)
    insides, through = [], not way
    while any(then.values()):
        loop = [next(k for k, v in then.items() if v)]
        while then.get(loop[-1]):
            loop.append(then[loop[-1]].pop())
        p = at[loop[:-1]]
        p[p[:, 0] < 1e-6, 0] = 0
        while True:  # without points in the middle of a line
            b, c = p - numpy.roll(p, 1, axis=0), numpy.roll(p, -1, axis=0) - p
            bend = abs(b[:, 0] * c[:, 1] - b[:, 1] * c[:, 0]) > 1e-4 * numpy.linalg.norm(b, axis=1) * numpy.linalg.norm(c, axis=1)
            if bend.all() or len(p) < 4:
                break
            p = p[[i for i in range(len(p)) if bend[i] or i and not bend[i - 1]]] if not bend.any() else p[bend]
        q = numpy.roll(p, -1, axis=0)
        deep = not way or (p[:, 1] * way).min() < end - 1e-5
        if len(p) < 3 or not deep or abs((p[:, 0] * q[:, 1] - q[:, 0] * p[:, 1]).sum()) < 0.02 * wall * wall:
            continue
        through = through or (p[:, 1] * way).max() > end + 1e-5
        on = numpy.flatnonzero((p[:, 0] == 0) & (q[:, 0] == 0))
        p = numpy.roll(p, -int(on[0]) - 1, axis=0) if len(on) else numpy.concatenate([p, p[:1]])
        data = {**d, "points": (p * size).tolist(), "sides": d.get("sides") or [round_sides("lathe", d)]}
        insides.append(placed_mesh({**spec, "data": data}, home, s["rot"], s["scale"], 0, slots))
    return insides if through else []


def shrunk(me, step, width, own):
    """The space inside the walls of a shape, sticking out on the open side. None if it can't be found."""
    wall, floor = step["wall"], step["floor"] or step["wall"]
    bm = bmesh.new()
    bm.from_mesh(me)
    bm.normal_update()
    bm.faces.ensure_lookup_table()
    opened, rim = set(), set()
    if step["open"]:
        # A side of the world, or else of the shape itself, if it is turned.
        for to in numpy.eye(3), own:
            out = Vector(to @ SIDES[step["open"]])
            far = max(v.co.dot(out) for v in bm.verts)
            below = [far - min(v.co.dot(out) for v in f.verts) for f in bm.faces]
            opened = {f.index for f in bm.faces if below[f.index] < 1e-4 and f.normal.dot(out) > 0.9}
            if opened:
                break
        if not opened:
            bm.free()
            raise Fail("shell found no flat %s to open; add 'closed', or cut the inside out" % step["open"])
        # A bevel around the opening is not a wall.
        rim = {f.index for f in bm.faces if below[f.index] < 1.5 * width and f.normal.dot(out) > 0.02} - opened
        if not rim:
            # Where a wall begins almost in line with the open side, like that of a pill, its inner side
            # would meet the opening far from the edge. There the opening has an edge of its own.
            edges = [l for f in bm.faces if f.index in opened for l in f.loops if l.link_loop_radial_next.face.index not in opened]
            if any(l.link_loop_radial_next.face.normal.dot(out) > 0.9 for l in edges):
                way = way_out(bm, opened, edges, out, far, wall, floor)
                bm.free()
                room = shrunk(me, {**step, "open": None}, 0, own)
                return room and combine(room, way, "UNION")
    inward = [-wall if f.index in opened else floor if f.normal.z < -0.9 else wall for f in bm.faces]
    normals = [numpy.array(f.normal, dtype=numpy.float64) for f in bm.faces]
    inside = None
    if not rim:
        # Every corner moves so that each face around it moves in by its wall.
        moved = {}
        for v in bm.verts:
            rows, by = [], []
            for f in v.link_faces:
                if all(abs(normals[f.index] - r).max() > 1e-3 for r in rows):
                    rows.append(normals[f.index])
                    by.append(-inward[f.index])
            moved[v] = numpy.array(v.co, dtype=numpy.float64) + numpy.linalg.lstsq(numpy.array(rows), numpy.array(by), rcond=1e-3)[0]
        old = [f.normal.copy() for f in bm.faces]
        sizes = [e.calc_length() for e in bm.edges]
        for v, p in moved.items():
            v.co = p
        bm.normal_update()
        # Faces that turned over or ran into each other mean that something is thinner than two walls.
        if all(f.normal.dot(n) > 0.9 for f, n in zip(bm.faces, old)) and all(e.calc_length() > 0.02 * s for e, s in zip(bm.edges, sizes)):
            inside = bpy.data.meshes.new("inside")
            bm.to_mesh(inside)
            put_coords(inside, coords(inside))
            if pierced(inside):
                bpy.data.meshes.remove(inside)
                inside = None
        bm.free()
        bm = bmesh.new()
        bm.from_mesh(me)
        bm.normal_update()
    if inside is None and all(len(e.link_faces) == 2 and e.calc_face_angle_signed(0) > -0.01 for e in bm.edges):
        planes = {}
        for f, n, by in zip(bm.faces, normals, inward):
            if f.index not in rim:
                planes[tuple(numpy.round(n, 3))] = (n, float(n @ numpy.array(f.verts[0].co, dtype=numpy.float64)) - by)
        inside = between(list(planes.values()), box(coords(me)))
        if inside is None:
            bm.free()
            raise Fail("a wall of %s leaves no room inside" % short(wall))
    bm.free()
    if inside:
        inside.polygons.foreach_set("material_index", [0] * len(inside.polygons))
        if not is_closed(inside):
            bpy.data.meshes.remove(inside)
            inside = None
    return inside or None


def way_out(bm, opened, edges, out, far, wall, floor):
    """What leads from a hollow through the open faces to the outside. `edges` are the loops around them."""
    out, planes = numpy.array(out, dtype=numpy.float64), {}
    for l in edges:
        a, b = (numpy.array(v.co, dtype=numpy.float64) for v in (l.vert, l.link_loop_next.vert))
        n = numpy.array(l.link_loop_radial_next.face.normal, dtype=numpy.float64)
        thick = floor if n[2] < -0.9 else wall
        if n @ out > 0.9:
            n = numpy.cross(b - a, out)  # straight in from the edge
            n /= numpy.linalg.norm(n)
        for v in l.vert, l.link_loop_next.vert:
            planes.setdefault(v, []).append((n, n @ a - thick))
    hole = bmesh.new()

    def put(v, height):
        each = [(out, far + height), *planes.get(v, [])]
        rows, p = numpy.array([n for n, _ in each]), numpy.array(v.co, dtype=numpy.float64)
        return hole.verts.new(p + numpy.linalg.lstsq(rows, numpy.array([d for _, d in each]) - rows @ p, rcond=1e-3)[0])

    faces = [f for f in bm.faces if f.index in opened]
    corners = list({v: 0 for f in faces for v in f.verts})
    high, low = ({v: put(v, h) for v in corners} for h in (wall, -1.05 * max(wall, floor)))
    for f in faces:
        hole.faces.new([high[v] for v in f.verts])
        hole.faces.new([low[v] for v in reversed(f.verts)])
    for l in edges:
        a, b = l.vert, l.link_loop_next.vert
        hole.faces.new([low[a], low[b], high[b], high[a]])
    me = bpy.data.meshes.new("way out")
    hole.to_mesh(me)
    hole.free()
    put_coords(me, coords(me))
    if not is_closed(me) or volume(me) <= 0 or pierced(me):
        raise Fail("a wall of %g leaves no opening" % wall)
    return me


def pierced(me):
    """Whether a surface runs through itself."""
    bm = bmesh.new()
    bm.from_mesh(me)
    bmesh.ops.triangulate(bm, faces=bm.faces)
    bm.faces.ensure_lookup_table()
    tree = BVHTree.FromBMesh(bm)
    hit = any(not set(bm.faces[a].verts) & set(bm.faces[b].verts) for a, b in tree.overlap(tree))
    bm.free()
    return hit


def between(planes, b):
    """The closed shape inside all planes, None if there is no room, or False if it can't be found."""
    middle = deepest(planes, b)
    if middle is None:
        return None
    n, d = numpy.array([p[0] for p in planes]), numpy.array([p[1] for p in planes])
    # Where many planes meet in one corner the hull may go wrong. Hardly moved, they don't quite meet.
    for nudge in 0, 2e-7, 5e-7, 1e-6, 2e-6, 4e-6:
        me = space_between(n, d - nudge * numpy.random.default_rng(len(d)).random(len(d)), middle, d)
        if me:
            return me
    return False


def space_between(n, d, middle, goal):
    """The shape inside the planes n, d. None if it isn't what the planes n, goal leave."""
    # Planes and points trade places: around a point inside, the corners of the shape are the faces
    # of the hull of the points n / distance.
    bm = bmesh.new()
    for way, far in zip(n, d):
        bm.verts.new(way / (far - way @ middle))
    hull = bmesh.ops.convex_hull(bm, input=bm.verts)
    corners = []
    for f in hull["geom"]:
        if isinstance(f, bmesh.types.BMFace):
            rows = numpy.array([v.co for v in f.verts], dtype=numpy.float64)
            if abs(numpy.linalg.det(rows)) > 1e-12:
                corners.append(middle + numpy.linalg.solve(rows, numpy.ones(3)))
    bm.free()
    bm = bmesh.new()
    for c in numpy.unique(numpy.round(corners, 6), axis=0):
        bm.verts.new(c)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-5)
    bmesh.ops.convex_hull(bm, input=bm.verts)
    bmesh.ops.delete(bm, geom=[v for v in bm.verts if not v.link_faces], context="VERTS")
    # Right if no corner is outside of a plane and every face lies on one.
    bm.verts.index_update()
    to = numpy.array([v.co for v in bm.verts], dtype=numpy.float64).reshape(-1, 3) @ n.T - goal
    near = 2e-5 + 2e-6 * float(abs(goal).max())
    astray = sum(f.calc_area() for f in bm.faces if not (abs(to[[v.index for v in f.verts]]) < near).all(axis=0).any())
    if not len(bm.faces) or to.max() > near or astray > 1e-4 * sum(f.calc_area() for f in bm.faces):
        bm.free()
        return None
    bmesh.ops.dissolve_limit(bm, angle_limit=math.radians(0.05), verts=bm.verts, edges=bm.edges)
    outward(bm)
    me = bpy.data.meshes.new("inside")
    bm.to_mesh(me)
    bm.free()
    put_coords(me, coords(me))
    return me


def deepest(planes, b):
    """A point well inside all planes, or None."""
    n, d = numpy.array([p[0] for p in planes]), numpy.array([p[1] for p in planes])
    p, best, depth = (b[0] + b[1]) / 2, None, 1e-5
    step = float((b[1] - b[0]).max()) / 4
    for _ in range(400):
        room = d - n @ p
        i = int(room.argmin())
        if room[i] > depth:
            best, depth = p.copy(), float(room[i])
        p = p - n[i] * step  # away from the nearest plane
        step *= 0.97
    return best


NOTES = []
GONE = set()  # names of copies that are part of the first one now


def note(spec, msg):
    NOTES.append({"line": spec["line"], "msg": msg})


def facts(me):
    """What can be checked without a picture: closed or not, pieces, hollows in them, holes through them, volume."""
    bm = bmesh.new()
    bm.from_mesh(me)
    bm.verts.index_update()
    part, pieces = [-1] * len(bm.verts), 0
    for v in bm.verts:
        if part[v.index] >= 0:
            continue
        todo = [v]
        part[v.index] = pieces
        while todo:
            for e in todo.pop().link_edges:
                for w in e.verts:
                    if part[w.index] < 0:
                        part[w.index] = pieces
                        todo.append(w)
        pieces += 1
    open_edges = sum(1 for e in bm.edges if not e.is_manifold)
    holes = pieces - (len(bm.verts) - len(bm.edges) + len(bm.faces)) // 2
    # The skin of a hollow faces inward, so its volume is negative.
    volume = [0.0] * pieces
    for tri in bm.calc_loop_triangles():
        a, b, c = (loop.vert.co for loop in tri)
        volume[part[tri[0].vert.index]] += a.dot(b.cross(c)) / 6
    hollows = 0 if open_edges else sum(1 for v in volume if v < 0)
    out = {"pieces": pieces - hollows, "hollows": hollows, "open_edges": open_edges, "holes": holes, "volume": sum(volume)}
    bm.free()
    return out


# ------------------------------------------------------------ objects


def world_bottom(ob, deps):
    ev = ob.evaluated_get(deps)
    if ob.type in ("EMPTY", "CAMERA", "LIGHT"):
        return ob.matrix_world.translation.z
    x, y, z, w = ob.matrix_world[2]
    if ob.type == "MESH" and len(ev.data.vertices) and (x or y):
        # The real lowest point: a rotated bounding box reaches lower than what is in it.
        co = numpy.empty(len(ev.data.vertices) * 3, dtype=numpy.float32)
        ev.data.vertices.foreach_get("co", co)
        return float((co.reshape(-1, 3) @ numpy.array((x, y, z))).min() + w)
    return min((ob.matrix_world @ Vector(c)).z for c in ev.bound_box)


def surface(ob, target, deps):
    """The height of a surface under an object: a number, or another object's top."""
    if isinstance(target, (int, float)):
        return target
    else:
        t = bpy.data.objects[target]
        ev = t.evaluated_get(deps)
        box = [t.matrix_world @ Vector(c) for c in ev.bound_box]
        top = max(v.z for v in box)
        if t.type == "MESH":
            # Straight down onto the surface, so it works on terrain too.
            inv = t.matrix_world.inverted()
            (x, y, _), down = ob.matrix_world.translation, (inv.to_3x3() @ Vector((0, 0, -1))).normalized()

            def below(dx, dy):
                hit, co, _, _ = ev.ray_cast(inv @ Vector((x + dx, y + dy, top + 1)), down)
                return (t.matrix_world @ co).z if hit else None

            here = below(0, 0)
            for d in 0.003, 0.01, 0.03:
                # It stands across the gap between two boards, not in it.
                for dx, dy in (d, 0), (0, d), (d, d), (d, -d):
                    two = below(dx, dy), below(-dx, -dy)
                    if None not in two and (here is None or min(two) > here + 5e-4):
                        here = min(two)
            top = top if here is None else here
        return top


def drop_on(ob, spec, place, deps):
    """Moves an object up or down so it rests on a height or on another object."""
    steps = spec["solid"]["steps"] if spec.get("solid") else []
    # What a child says counts from its parent, however that stands.
    base = ob.parent.matrix_world @ ob.matrix_parent_inverse if ob.parent else Matrix()
    given, target = (base.to_3x3() @ Vector((0, 0, place["at"][2]))).z, spec.get("rest", spec.get("on"))
    if ob.parent and isinstance(target, (int, float)):
        target = (base @ Vector((ob.location.x, ob.location.y, target))).z
    zero = ob.matrix_world.translation.z - given
    if spec.get("lifted") or spec["kind"] == "tree":
        low = zero  # a height that is given counts from there; and a tree stands in the ground with its roots
    elif "rest" not in spec and any(st["op"] not in ("bevel", "shell", "noise") for st in steps):
        # So do the heights in the steps: the first shape stands there, whatever they did to it.
        low = zero + (spec["first"] @ numpy.array(ob.matrix_world.to_3x3())[2]).min()
    else:
        # Copies can be a step apart, like a stack of plates.
        low = world_bottom(ob, deps) - (0 if "given" in spec else given)
    ground = bpy.data.objects.get(target) if spec["kind"] == "rock" and isinstance(target, str) else None
    if ground and ground.type == "MESH" and (ground.data.name in LAND or ground.data.attributes.get(".under")):
        # A stone on open land has sunk into it.
        low += 0.2 * abs((ob.matrix_world.to_3x3() @ Vector((0, 0, ob.bound_box[1][2] - ob.bound_box[0][2]))).z)
    ob.location += base.to_3x3().inverted_safe() @ Vector((0, 0, surface(ob, target, deps) - low))


def lean(ob, spec, place, deps, there):
    """A pillow that is put on a sofa or a chair stands on the seat and leans at the back, or at the pillows that are
    `there` already. False where nothing is behind it, as on a bed."""
    t = bpy.data.objects[spec["on"]]
    low, high = box(coords(ob.data)) * numpy.abs(place["scale"])
    wide, tall, thick = high - low
    if t.type != "MESH" or thick > 0.6 * min(wide, tall):
        return False
    solid = [(t.evaluated_get(deps), t.matrix_world.copy()), *there]
    b = numpy.array([t.matrix_world @ Vector(c) for c in solid[0][0].bound_box])
    top, frame, home, up = b[:, 2].max() + 1, t.matrix_world.to_3x3().normalized(), ob.matrix_world.translation, Vector((0, 0, 1))

    def height(p, among=solid):
        """How high what is under this point reaches."""
        best = -1e9
        for thing, where in among:
            inv = where.inverted()
            hit, co, _, _ = thing.ray_cast(inv @ Vector((p[0], p[1], top)), (inv.to_3x3() @ -up).normalized())
            best = max(best, (where @ co).z) if hit else best
        return best

    for way in (frame.col[1], -frame.col[1], frame.col[0], -frame.col[0]):
        way = Vector((way.x, way.y, 0))
        if way.length < 0.9:
            continue
        way.normalize()
        side, far = way.cross(up), b @ numpy.array(way)
        far = numpy.linspace(far.min(), far.max(), 82)[1:-1]
        row = lambda x, among=solid: numpy.array([height(side * x + way * float(f), among) for f in far])
        ends = b @ numpy.array(side)
        x, mids = home.dot(side), [row(0.5 * (ends.min() + ends.max()) + o * (ends.max() - ends.min()), solid[:1]) for o in (-0.1, 0.1)]
        seat = max(float(numpy.median(m[12:36])) for m in mids)
        # Low before it and high behind it. The arms of a sofa are high on both sides.
        if max(m[56:].max() for m in mids) < seat + 0.15 or max(m[:12].max() for m in mids) > seat + 0.1 or seat < -1e8:
            continue
        # Beside an arm, not in it.
        low_at = lambda x: -0.3 < height(side * x + way * float(far[24]), solid[:1]) - seat < 0.06
        x = next((x + o for i in range(25) for o in (0.02 * i, -0.02 * i) if all(low_at(x + o + k * wide) for k in (-0.46, 0.46, -0.25, 0.25))), x)
        rows = [row(x + o * wide) for o in (0, -0.3, 0.3)]
        rnd = numpy.random.default_rng(int(spec["data"].get("seed", 0)) + len(there)).random
        tilt = math.radians(68 + 5 * rnd())
        c, s = math.cos(tilt), math.sin(tilt)
        z = seat + 0.5 * tall * s + 0.2 * thick * c - 0.012
        at = numpy.linspace(far[0], far[-1], 300)[:, None]
        points = numpy.array([(f, h) for row in rows for f, h in zip(far, row) if h > seat + 0.04]).T
        along = (points[0] - at) * c + (points[1] - z) * s
        room = (points[0] - at) * s - (points[1] - z) * c - 0.46 * thick * numpy.sqrt(numpy.clip(1 - (2 * along / tall) ** 2, 0, 1))
        free = ((room > 0) | (abs(along) > tall / 2)).all(axis=1)
        if not free[0]:
            return False
        at = float(at[len(free) - 1 if free.all() else int(numpy.argmin(free)) - 1, 0])
        # Its turn counts from how the sofa stands, or from how the room does, whatever is less.
        turned = math.degrees(ob.matrix_world.to_euler().z) if ob.parent else place["rot"][2]
        own = (turned - math.degrees(math.atan2(way.y, way.x)) + 90 + 180) % 360 - 180
        turned = own if abs(own) < abs(turned) else turned
        y, face = way * c + up * s, up * c - way * s
        m = Matrix.Rotation(math.radians(turned), 3, "Z") @ Matrix((way.cross(up), y, face)).transposed() @ Matrix.Rotation(math.radians(7 * rnd() - 3.5), 3, "Z")
        middle = m @ Vector((low + high) / 2)
        ob.matrix_world = Matrix.Translation(side * x + way * at + up * (z + place["at"][2]) - middle) @ m.to_4x4() @ Matrix.Diagonal((*place["scale"], 1))
        there.append((ob.evaluated_get(deps), ob.matrix_world.copy()))
        return True
    return False


def sunk(made):
    """Tells when a copy went into the floor that the original stands on."""
    told, deps = set(), bpy.context.evaluated_depsgraph_get()
    for s, c, ob in made:
        if s["kind"] != "copy" or s["line"] in told or c["at"][2] or ob.parent or ob.type != "MESH" or "on" in s or "rest" in s:
            continue
        src = bpy.data.objects.get(s["data"]["of"])
        if src and not src.parent and src.location.z > 1e-3 and abs(world_bottom(src, deps)) < 1e-3 and world_bottom(ob, deps) < -1e-3:
            told.add(s["line"])
            note(s, "it goes into the floor: 'at' is the middle of the first shape of %s, at height %s; leave out Z to have the copy as high" % (src.name, short(src.location.z)))


def heart(ob):
    """The middle of a thing with all its parts, where one looks at it. Where it was put is often its foot."""
    deps = bpy.context.evaluated_depsgraph_get()
    solid = [o for o in (ob, *ob.children_recursive) if o.type in ("MESH", "FONT", "CURVE") and not o.hide_render]
    pts = [o.matrix_world @ Vector(c) for o in solid for c in o.evaluated_get(deps).bound_box]
    return Vector([(min(p[i] for p in pts) + max(p[i] for p in pts)) / 2 for i in range(3)]) if pts else ob.matrix_world.translation.copy()


def aim_at(ob, target):
    if isinstance(target, str):
        target = heart(bpy.data.objects[target])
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


PATHS = {"at": "location", "rot": "rotation_euler", "scale": "scale"}


def keyed(id_data, path):
    """The curves that animate a property."""
    if not (id_data.animation_data and id_data.animation_data.action):
        return []
    try:
        return [fc for fc in fcurves_of(id_data) if fc.data_path == path]
    except (AttributeError, IndexError):
        return []  # an action without anything for this object


def animate(ob, channels):
    for ch in channels:
        path = PATHS.get(ch["path"], ch["path"])
        head, _, last = path.rpartition(".")
        owner = ob.path_resolve(head) if head else ob
        prop = owner.bl_rna.properties.get(last)
        if prop is None:
            raise Fail("no property '%s' to animate" % ch["path"])
        root = owner.id_data
        where = owner.path_from_id(last) if owner != root else last
        for fc in keyed(root, where):
            fcurves_of(root).remove(fc)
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


def common(ob, spec, old=False):
    """What a line says after the shape: modifiers, constraints, properties."""
    for m in spec.get("mods", []):
        add_modifier(ob, m, old)
    for m in spec.get("constraints", []):
        add_constraint(ob, m, old)
    for k, v in spec.get("props", {}).items():
        x = plain(v)
        if isinstance(x, float) and x.is_integer():
            x = int(x)
        ob[k] = list(x) if isinstance(x, tuple) else x
    for k, v in spec.get("set", {}).items():
        set_path(ob, k, v)


def grown_apart(spec):
    """Different shapes for many copies of something that grows, so that a wood is not one tree many times."""
    d, many = spec["data"], min(len(spec["copies"]) // 3, 3 if len(spec["copies"]) < 30 else 5)
    if spec["kind"] == "books":
        many = min(len(spec["copies"]), 8)  # two shelves with the same row are seen at once
    if many < 2 or spec["kind"] not in ("tree", "bush", "rock", "plant", "branch", "books") or spec.get("solid"):
        return None
    if d.get("sort") in ("spruce", "pine"):
        d.setdefault("leaves", 70000)  # one alone is seen from nearer
    return [make_data({**spec, "data": {**d, "seed": int(d.get("seed", 0)) + 101 * i}}) for i in range(many)]


def build_objects(scene, specs, colls):
    made = []
    datas = {}
    parents = {c["parent"] for s in specs for c in s["copies"]}
    for s in specs:
        if s.get("solid"):
            s["solid"]["holds"] = any(c["name"] in parents for c in s["copies"])

    def add(spec, get_data, src=None, like=False, much=1):
        parent = bpy.data.objects.get(spec["copies"][0]["parent"] or "") if spec["copies"] else None
        # In a file, a copy goes where the original is, and a child where its parent is.
        near = next((ob.users_collection[0] for ob in (src, parent) if EDIT and ob and ob.users_collection), scene.collection)
        coll = near if spec["collection"] is None else colls[spec["collection"]]
        # A wall in a file is often a stretched cube; what hangs on it is not stretched.
        spec["stretched"] = EDIT and parent is not None and parent.type == "MESH" and not any(ob == parent for _, _, ob in made)
        shared = grown_apart(spec) or [get_data()]
        if spec.get("level") and not (like and (src.parent.name if src.parent else None) != spec["copies"][0]["parent"]):
            for c in spec["copies"]:
                c["at"][2] += src.location.z
        for i, c in enumerate(spec["copies"]):
            if c["parent"] in GONE:
                GONE.add(c["name"])
                continue
            data = spec["each"][c["name"]] if "each" in spec else shared[i % len(shared)]
            if data is None and "each" in spec:
                GONE.add(c["name"])
                continue
            ob = src.copy() if like else bpy.data.objects.new(c["name"], data)
            if like:
                ob.name, ob.parent = c["name"], None
            coll.objects.link(ob)
            ob.location = c["at"]
            # A copy is turned and scaled like the original, unless the line says how.
            turned, scaled = spec.get("wrote", (True, True)) if src else (True, True)
            ob.rotation_euler = [math.radians(a) for a in c["rot"]] if turned else src.rotation_euler
            ob.scale = [v * much for v in c["scale"]] if scaled else src.scale
            made.append((spec, c, ob))

    for spec in (s for s in specs if s["kind"] != "copy"):
        with at_line(spec["line"]):
            add(spec, lambda: make_data(spec))
    for spec in (s for s in specs if s["kind"] == "copy"):
        with at_line(spec["line"]):
            src = bpy.data.objects.get(spec["data"]["of"])
            if src is None:
                raise Fail("can't copy '%s'; it is a copy itself or failed to build" % spec["data"]["of"])
            of = next((s for s, _, ob in made if ob == src), None)
            add(spec, lambda: src.data, src, of is None, ((of or {}).get("solid") or {}).get("much", 1))

    first, own = {}, {}
    for spec, c, ob in made:
        first.setdefault(spec["name"], (spec, ob))
        if c["parent"]:
            ob.parent = bpy.data.objects.get(c["parent"])
            if spec["stretched"]:
                ob.matrix_parent_inverse = Matrix.Diagonal([1 / s if s else 1 for s in ob.parent.scale]).to_4x4()
    for spec, c, ob in made:
        with at_line(spec["line"]):
            d = spec["data"]
            if spec["kind"] == "empty":
                set_empty(ob, {"size": [1], **d})
            if "dof" in d:
                set_data(ob.data, {"dof": d["dof"]})
            src = first.get(d["of"], (spec,))[0] if spec["kind"] == "copy" else spec
            if ob.data is not None and hasattr(ob.data, "materials") and spec["kind"] != "copy" and not datas.get(ob.data.name_full):
                datas[ob.data.name_full] = True
                for m in spec.get("mats", []):
                    ob.data.materials.append(material(m))
            elif spec["kind"] == "copy" and "mats" in spec:
                # A copy shares its mesh, so its own materials go on the object, or on another mesh if that one has too few slots.
                if hasattr(ob.data, "materials") and len(spec["mats"]) > len(ob.data.materials):
                    if spec["line"] not in own:
                        own[spec["line"]] = ob.data.copy()
                        own[spec["line"]].materials.clear()
                        for m in spec["mats"]:
                            own[spec["line"]].materials.append(material(m))
                    ob.data = own[spec["line"]]
                else:
                    for slot, m in zip(ob.material_slots, spec["mats"]):
                        slot.link = "OBJECT"
                        slot.material = material(m)
            in_turn(ob, spec, c)
            # Flames and lamps usually have a light inside, which their own surface would block.
            slots = getattr(ob, "material_slots", ())
            if len(slots) and all(s.material and s.material.name in GLOWING for s in slots):
                ob.visible_shadow = False
            # A copy looks like the original, modifiers included.
            for m in src.get("mods", []) if src is not spec else []:
                add_modifier(ob, m)
            common(ob, spec)
            for st in (src.get("solid") or {}).get("steps", []):
                if st["op"] == "pile":
                    grow_hairs(ob, st)
    unlike(made)
    return made


def in_turn(ob, spec, c):
    """`#c33/#3a6`: copies share a mesh, so the materials of the second turn go on the objects."""
    if "turns" not in spec:
        return
    if len(spec["copies"]) < 2 and not c.get("turn"):
        note(spec, "one object takes only the first of the colors in turn")
    mine = spec["turns"][c.get("turn", 0) % len(spec["turns"])]
    for slot, m, usual in zip(ob.material_slots, mine, spec["mats"]):
        if m != usual:
            slot.link = "OBJECT"
            slot.material = material(m)


def set_empty(ob, d):
    if "size" in d:
        ob.empty_display_size = d["size"][0]
    if "display" in d:
        ob.empty_display_type = d["display"].upper()
    if "instancing" in d:
        ob.instance_type = "COLLECTION"
        ob.instance_collection = bpy.data.collections[d["instancing"]]


# ------------------------------------------------------------ changes to a file

EDIT = False  # whether the text changes a file
OPEN = False  # whether it goes into a scene that is open in Blender
FINE = False  # whether it is for Cycles, where the corners of round shapes would show in glass and metal
REPLACED = {}  # objects that are deleted once the new ones with their names are there
LOST = {}  # whether the camera of the scene was deleted


def hang(ob, parent=None):
    """Gives an object another parent, or none, without moving it."""
    above = Matrix()  # what its own location, rotation and scale are in
    if ob.parent and ob.parent_type == "OBJECT":
        above = ob.parent.matrix_world @ ob.matrix_parent_inverse
    elif ob.parent:
        above = ob.matrix_world @ ob.matrix_basis.inverted_safe()
    ob.parent, ob.parent_type, ob.parent_bone = parent, "OBJECT", ""
    if parent:
        ob.matrix_parent_inverse = parent.matrix_world.inverted_safe() @ above
    elif above != Matrix():
        ob.matrix_basis = above @ ob.matrix_basis


def delete(specs, plan):
    """`- Name`: objects, collections with what is in them, materials. Children stay where they are."""
    again = {c["name"] for s in plan["objects"] for c in s["copies"]}
    doomed = Counter(bpy.data.objects[n].data for s in specs for n in s.get("names", []))
    for data, n in doomed.items():
        if data is not None and data.users == n and not data.use_fake_user and not data.library:
            data.name = "replaced " + data.name
    for spec in specs:
        with at_line(spec["line"]):
            if "material" in spec:
                bpy.data.materials.remove(bpy.data.materials[spec["material"]])
                continue
            for name in spec["names"]:
                ob = bpy.data.objects[name]
                if name in again:
                    ob.name = "replaced " + name
                    REPLACED[name] = ob
                    continue
                for child in ob.children:
                    hang(child)
                LOST["camera"] = LOST.get("camera") or ob == bpy.context.scene.camera
                bpy.data.objects.remove(ob)
            coll = bpy.data.collections.get(spec["collection"] or "")
            if coll and coll.name not in [c["name"] for c in plan["collections"]]:
                for c in [*coll.children_recursive, coll]:
                    bpy.data.collections.remove(c)


def take_places(made):
    """What was about a replaced object is about the new one: its place in the file, its children, what points to it.
    Returns the children with the place each one had."""
    kept = []
    for spec, c, ob in made:
        old = REPLACED.pop(c["name"], None)
        if old is None:
            continue
        kept += [(child, child.matrix_world.copy()) for child in old.children]
        if spec["collection"] is None:
            for coll in ob.users_collection:
                coll.objects.unlink(ob)
            for coll in old.users_collection:
                coll.objects.link(ob)
        if not c["parent"] and old.parent:
            ob.parent, ob.matrix_parent_inverse = old.parent, old.matrix_parent_inverse
        if "mats" not in spec and spec["kind"] != "copy" and hasattr(ob.data, "materials") and hasattr(old.data, "materials"):
            for m in old.data.materials:
                ob.data.materials.append(m)
        for coll in old.users_collection:
            coll.objects.unlink(old)
        old.user_remap(ob)
        bpy.data.objects.remove(old)
    for old in REPLACED.values():
        for child in old.children:
            hang(child)
        bpy.data.objects.remove(old)
    REPLACED.clear()
    return kept


def put_back(kept, changed):
    """Children of a replaced object stay where they were, wherever the new one is."""
    bpy.context.view_layer.update()
    for child, world in kept:
        if child.name not in changed and child.parent:
            child.matrix_parent_inverse = child.parent.matrix_world.inverted_safe() @ world @ child.matrix_basis.inverted_safe()
    bpy.context.view_layer.update()


def own_data(ob, targets, copied):
    """The data of an object, apart from that of objects the line isn't about."""
    data = ob.data
    if any(o.data == data and o.name not in targets for o in bpy.data.objects):
        if data.name not in copied:
            copied[data.name] = data.copy()
        ob.data = copied[data.name]
    return ob.data


def paint(ob, mats, targets, copied, alone=False):
    """Replaces the materials of an object in the file. `alone`: not those of others that have the same mesh."""
    if not hasattr(ob.data, "materials"):
        raise Fail("%s has no materials" % a_kind(ob))
    mats = [material(m) for m in mats]
    data = ob.data
    alone = alone and data.users > 1
    while alone and len(data.materials) < len(mats):
        data.materials.append(None)
    if mats and (alone or any(o.data == data and o.name not in targets for o in bpy.data.objects)):
        # Others use the same mesh: the materials go on this object only, or on another mesh if that one has too few slots.
        if len(data.materials) >= len(mats):
            for i, slot in enumerate(ob.material_slots):
                slot.link = "OBJECT"
                slot.material = mats[min(i, len(mats) - 1)]
            return
        data = own_data(ob, targets, copied)
    index = None
    if ob.type == "MESH":
        index = numpy.empty(len(data.polygons), dtype=numpy.int32)
        data.polygons.foreach_get("material_index", index)
    for slot in ob.material_slots:
        slot.link = "DATA"
    data.materials.clear()
    for m in mats:
        data.materials.append(m)
    if index is not None:
        data.polygons.foreach_set("material_index", numpy.minimum(index, max(len(mats) - 1, 0)))


def resize(ob, size, targets, copied):
    """Gives an object this size before its modifiers."""
    mesh = ob.type == "MESH" and not ob.data.shape_keys
    b = box(coords(ob.data)) if mesh else numpy.array([ob.bound_box[0], ob.bound_box[6]])
    now = (b[1] - b[0]) * numpy.abs(numpy.array(ob.scale))
    if now.max() <= 0:
        raise Fail("it has no size that could be changed")
    if len(size) == 1:
        f = numpy.full(3, size[0] / now.max())
    else:
        f = numpy.array([v / n if n > 1e-9 else 1 for v, n in zip([*size, now[2]], now)])
    if not mesh:
        ob.scale = [s * a for s, a in zip(ob.scale, f)]
        return
    # The mesh itself, so that a bevel stays as wide on all sides.
    me = own_data(ob, targets, copied)
    if me.name not in copied.setdefault("sized", set()):
        copied["sized"].add(me.name)
        put_coords(me, coords(me) * f)


def carve(ob, spec, targets, copied):
    """Steps on a mesh that is in the file, in the coordinates its `at` is in."""
    if ob.type != "MESH":
        raise Fail("only a mesh can be cut, added to or beveled; '%s' is %s" % (ob.name, a_kind(ob)))
    if ob.data.shape_keys:
        raise Fail("'%s' has shape keys, which steps would break" % ob.name)
    mats = spec.get("mats", [])
    if mats and mats[0] is not None:
        paint(ob, mats[:1], targets, copied)
    me = own_data(ob, targets, copied)
    if me.name in copied.setdefault("carved", set()):
        return  # another object with this mesh had its steps already
    copied["carved"].add(me.name)
    if not is_closed(me) and any(st["op"] not in ("noise", "pile") for st in spec["solid"]["steps"]):
        note(spec, "'%s' is not a closed shape, so look at the result" % ob.name)
    first = max(len(me.materials), 1)
    for st in spec["solid"]["steps"]:
        if st.get("slot"):
            st["slot"] += first - 1
    part = me.copy()
    part.transform(ob.matrix_basis)
    if ob.matrix_basis.determinant() < 0:
        part.flip_normals()
    own = numpy.array(ob.matrix_basis.to_3x3().normalized())
    part = run_steps(spec, part, numpy.array(ob.location, dtype=numpy.float64), first + len(mats[1:]), own)
    part.transform(ob.matrix_basis.inverted())
    if ob.matrix_basis.determinant() < 0:
        part.flip_normals()
    bm = bmesh.new()
    bm.from_mesh(part)
    bm.to_mesh(me)
    bm.free()
    bpy.data.meshes.remove(part)
    for m in mats[1:]:
        while len(me.materials) < first:
            me.materials.append(None)
        me.materials.append(material(m))
        first += 1
    for st in spec["solid"]["steps"]:
        if st["op"] == "pile":
            grow_hairs(ob, st)


def change(ob, spec, place, colls, targets, copied):
    """Applies a line to one object that is in the file."""
    d = spec["data"]
    if "parent" in spec or spec.get("no_parent"):
        parent = bpy.data.objects.get(spec.get("parent", ""))
        up = parent
        while up is not None:
            if up == ob:
                raise Fail("'%s' can't be a child of what is inside it" % ob.name)
            up = up.parent
        if parent != ob.parent:
            hang(ob, parent)
    for i in range(3):
        ob.location[i] = place["at"][i] + (0 if spec["given"][i] else ob.location[i])
    written = {"location": any(spec["given"]) or any(spec["move"]), "rotation_euler": spec["wrote"][0], "scale": spec["wrote"][1]}
    for path in (p for p, w in written.items() if w):
        if keyed(ob, path) and not any(PATHS.get(ch["path"]) == path for ch in spec.get("keys", [])):
            short = next(k for k, v in PATHS.items() if v == path)
            note(spec, "'%s' is animated: its keys for '%s' win over this; change them with | keys %s 1:(0, 0, 0) ..." % (ob.name, short, short))
    if spec["wrote"][0]:
        rot = Euler([math.radians(a) for a in place["rot"]])
        if ob.rotation_mode == "QUATERNION":
            ob.rotation_quaternion = rot.to_quaternion()
        elif ob.rotation_mode == "AXIS_ANGLE":
            axis, angle = rot.to_quaternion().to_axis_angle()
            ob.rotation_axis_angle = (angle, *axis)
        else:
            ob.rotation_euler = rot
    if spec["wrote"][1]:
        ob.scale = place["scale"]
    if ob.type == "EMPTY":
        set_empty(ob, d)
    elif "size" in d and ob.type not in ("LIGHT", "FONT"):
        resize(ob, d["size"], targets, copied)
    if ob.data is not None and set(d) - {"size", "fit"} or ob.type in ("LIGHT", "FONT") and "size" in d:
        data = own_data(ob, targets, copied)
        if "light" in d and data.type != d["light"].upper():
            data.type = d["light"].upper()
            data = ob.data  # an area light is of another class than a sun
        set_data(data, d)
    if spec["solid"]:
        carve(ob, spec, targets, copied)
    elif "turns" in spec:
        paint(ob, spec["turns"][place["turn"] % len(spec["turns"])], targets, copied, True)
    elif "mats" in spec:
        paint(ob, spec["mats"], targets, copied)
    take_off(ob.modifiers, spec.get("no_mods", []), bpy.types.Modifier, MOD_TYPES, "modifier", spec["by_pattern"])
    take_off(ob.constraints, spec.get("no_constraints", []), bpy.types.Constraint, CON_TYPES, "constraint", spec["by_pattern"])
    common(ob, spec, True)
    if spec.get("visible"):
        if not ob.visible_camera and ob.type != "LIGHT":  # lamps are unseen from the start
            ob.visible_camera = ob.visible_shadow = ob.visible_transmission = True
        ob.hide_render = ob.hide_viewport = False
        ob.hide_set(False)
    if spec["collection"] is not None and ob.name not in colls[spec["collection"]].objects:
        for coll in ob.users_collection:
            coll.objects.unlink(ob)
        colls[spec["collection"]].objects.link(ob)


def change_objects(specs, colls):
    done = []
    for spec in specs:
        targets, copied, failed = {c["name"] for c in spec["copies"]}, {}, []
        with at_line(spec["line"]):
            for i, c in enumerate(spec["copies"]):
                ob = bpy.data.objects[c["name"]]
                try:
                    change(ob, spec, {**c, "turn": i}, colls, targets, copied)
                    done.append(({**spec, "name": ob.name, "copies": [c]}, c, ob))
                except Fail as e:
                    # A pattern may find things that can't have this, like a light among the furniture.
                    if not spec["by_pattern"]:
                        raise
                    failed.append((ob.name, e))
            if failed and len(failed) == len(spec["copies"]):
                raise failed[0][1]
            for name, e in failed:
                note(spec, "%s: %s" % (name, e))
    return done


def rename(changed):
    for spec, _, ob in changed:
        if "rename" in spec:
            with at_line(spec["line"]):
                if spec["rename"] in bpy.data.objects:
                    raise Fail("the file already has '%s'" % spec["rename"])
                if ob.data is not None and ob.data.name == ob.name:
                    ob.data.name = spec["rename"]
                ob.name = spec["rename"]


def settle(made):
    """Placement that depends on other objects: `on`, then `aim`."""
    layer = bpy.context.view_layer
    layer.update()
    todo, leaning = [(s, c, ob) for s, c, ob in made if "on" in s or "rest" in s], {}

    def still(ob, moving):
        """Whether neither this nor what it belongs to will move."""
        return ob is None or ob not in moving and still(ob.parent, moving)

    while todo:
        # First what others stand on, and what they belong to.
        waiting, moving = {s["name"] for s, _, _ in todo}, {ob for _, _, ob in todo}
        ready = []
        for t in todo:
            target = t[0].get("rest", t[0].get("on"))
            if target not in waiting and still(t[2].parent, moving) and still(bpy.data.objects.get(target) if isinstance(target, str) else None, moving):
                ready.append(t)
        if not ready:
            ERRORS.append({"line": todo[0][0]["line"], "msg": "'on' goes in a circle"})
            return
        deps = bpy.context.evaluated_depsgraph_get()
        for s, c, ob in ready:
            with at_line(s["line"]):
                soft = s["kind"] == "pillow" and isinstance(s.get("on"), str) and not any(c["rot"][:2]) and not s.get("solid")
                if not soft or not lean(ob, s, c, deps, leaning.setdefault(s["on"], [])):
                    drop_on(ob, s, c, deps)
        layer.update()
        done = {ob for _, _, ob in ready}
        todo = [t for t in todo if t[2] not in done]
    sunk(made)
    for s, _, ob in made:
        if "aim" in s and not s["data"].get("fit"):
            with at_line(s["line"]):
                aim_at(ob, s["aim"])
    layer.update()


def frame_all(cam, made, spec, place):
    """Places a camera that has no `at` so that it sees what it aims at, or all shapes but the ground."""
    scene, deps = bpy.context.scene, bpy.context.evaluated_depsgraph_get()
    # One that is in the file keeps its direction.
    if not any(place["rot"]) and "wrote" not in spec:
        cam.rotation_euler = Euler((math.radians(68), 0, math.radians(28)))
    target = spec.get("aim") if isinstance(spec.get("aim"), str) else None

    def inside(ob):
        return ob is not None and (ob.name == target or inside(ob.parent))

    solid = [(s, ob) for s, _, ob in made if ob.type in ("MESH", "FONT", "CURVE") and not s.get("hidden")]
    rooms = [(s, ob) for s, ob in solid if s["kind"] == "room" and ob.name != target]
    solid = [p for p in solid if p not in rooms] or solid
    ground = ("plane", "grid", "circle")
    shown = [ob for _, ob in solid if inside(ob)] or [ob for s, ob in solid if s["kind"] not in ground] or [ob for _, ob in solid]
    if shown:
        bpy.context.view_layer.update()
        pts = [ob.matrix_world @ Vector(c) for ob in shown for c in ob.evaluated_get(deps).bound_box]
        co, size = cam.camera_fit_coords(deps, [x for p in pts for x in p])
        back = cam.matrix_world.to_3x3() @ Vector((0, 0, 1))
        middle = sum(pts, Vector()) / len(pts)
        cam.location = co + back * 0.2 * (co - middle).length
        far = (cam.location - middle).length
        for s, ob in rooms:
            # It stays inside of the room, with a wider view instead.
            (x, y, _), here = s["data"]["size"], ob.matrix_world.inverted() @ middle
            if abs(here.x) < x / 2 and abs(here.y) < y / 2:
                eye = ob.matrix_world.inverted() @ cam.location
                way = eye - here
                t = min([1.0] + [(half / 2 - 0.15 - h * math.copysign(1, v)) / abs(v) for half, h, v in ((x, here.x, way.x), (y, here.y, way.y)) if abs(v) > 1e-6])
                cam.location = ob.matrix_world @ (here + way * max(t, 0.1))
                cam.data.lens = max(cam.data.lens * (cam.location - middle).length / far, 16)
        if cam.data.type == "ORTHO":
            cam.data.ortho_scale = size * 1.1
        cam.data.clip_end = max(cam.data.clip_end, 10 * (co - middle).length)
    bpy.context.view_layer.update()


def into_view(scene, made):
    """Places for `scatter view 2..5`: anywhere in the picture where the camera sees them, that far from it."""
    cam, todo = scene.camera, {}
    for s, _, ob in made:
        if "view" in s:
            todo.setdefault(s["name"], (s, []))[1].append(ob)
    if not todo:
        return
    layer = bpy.context.view_layer
    mine = {ob for _, obs in todo.values() for ob in obs}
    for s, obs in todo.values():
        with at_line(s["line"]):
            if cam is None:
                raise Fail("scatter view needs a camera")
            near, far, seed = s["view"]
            put = []
            corners = cam.data.view_frame(scene=scene)
            low, high = (Vector([f(c[i] for c in corners) for i in range(3)]) for f in (min, max))
            for ob in mine:
                ob.hide_viewport = True
            layer.update()
            deps, eye = bpy.context.evaluated_depsgraph_get(), cam.matrix_world.translation
            for i, ob in enumerate(obs):
                # With numbers of its own, so that it stays where it is when another one has to move.
                found, behind, rnd = [], [], random.Random(seed + 7919 * i)
                size = max(ob.dimensions) / 2
                for _ in range(300):
                    # More near ones, which are blurred less: so there are circles of every size.
                    u, v, d = rnd.random(), rnd.random(), 1 / rnd.uniform(1 / far, 1 / max(near, 1e-3))
                    p = Vector((low.x + (high.x - low.x) * u, low.y + (high.y - low.y) * v, low.z))
                    p = p * (d / -low.z) if cam.data.type != "ORTHO" else Vector((p.x, p.y, -d))
                    p = cam.matrix_world @ p
                    start = eye + (p - eye) * min(cam.data.clip_start / d, 1) if cam.data.type != "ORTHO" else p + cam.matrix_world.to_3x3().col[2] * d
                    seen = in_sight(scene, deps, start, p)
                    if seen:
                        # Spread like those that a photographer waits for: not one in front of the other, and with its whole
                        # circle beside what stands in front. Behind glass only if there is no other place: a light there
                        # makes it hard to see the glass.
                        wide = size + blurred(cam, d)
                        r = wide / (d if cam.data.type != "ORTHO" else 1) * (-low.z if cam.data.type != "ORTHO" else 1) / (high.x - low.x)
                        x, y = u, v * (high.y - low.y) / (high.x - low.x)
                        apart = min([math.hypot(x - a, y - b) - 0.8 * (r + c) for a, b, c in put], default=1)
                        turn = cam.matrix_world.to_3x3()
                        rim = [p + turn @ Vector((wide * math.cos(a), wide * math.sin(a), 0)) for a in (k * math.tau / 8 for k in range(8))]
                        clear = sum(in_sight(scene, deps, eye if cam.data.type != "ORTHO" else start + (q - p), q) == 1 for q in rim) if seen == 1 else 0
                        (found if seen == 1 else behind).append((clear, min(apart, 0.06), (x, y, r), p))
                        if sum(f[0] == 8 for f in found) == 6 or len(found) == 60:
                            break
                found = found or behind[:3]
                if not found:
                    raise Fail("the camera sees no free place from %s to %s away from it" % (short(near), short(far)))
                _, _, uv, p = max(found, key=lambda f: f[:2])
                put.append(uv)
                ob.location = ob.parent.matrix_world.inverted() @ p if ob.parent else p
            for ob in mine:
                ob.hide_viewport = False
            layer.update()


def blurred(cam, d):
    """The radius of the circle that a point so far away becomes, where it is."""
    dof = cam.data.dof
    if not dof.use_dof or cam.data.type == "ORTHO":
        return 0
    eye, way = cam.matrix_world.translation, -cam.matrix_world.to_3x3().col[2].normalized()
    focus = (dof.focus_object.matrix_world.translation - eye).dot(way) if dof.focus_object else dof.focus_distance
    scale = bpy.context.scene.unit_settings.scale_length or 1
    return 0.0005 * cam.data.lens / scale / max(dof.aperture_fstop, 0.1) * abs(d - focus) / max(focus, 1e-3)


def airy(ob):
    """Mist: it fills its place, but has no surface that something could stand on or hide behind."""
    ends = [s.material.node_tree.get_output_node("ALL") if s.material and s.material.node_tree else None for s in ob.material_slots]
    return len(ends) > 0 and all(e is not None and e.inputs["Volume"].is_linked and not e.inputs["Surface"].is_linked for e in ends)


def cast(scene, deps, start, way, far):
    """What a ray meets first, but for mist."""
    while True:
        hit, at, normal, i, ob, m = scene.ray_cast(deps, start, way, distance=far)
        if not hit or not airy(ob):
            return hit, at, normal, i, ob, m
        far -= (at - start).length + 1e-4
        start = at + way * 1e-4
        if far <= 0:
            return False, at, normal, -1, None, m


def in_sight(scene, deps, start, p):
    """Whether nothing but glass is between two points, as how many surfaces of it and one more; 0 if something else is."""
    way = p - start
    left, passed = way.length, 1
    way.normalize()
    while left > 1e-4:
        hit, at, _, _, ob, _ = cast(scene, deps, start, way, left)
        if not hit:
            break
        if not len(ob.material_slots) or not all(clear_through(s.material) for s in ob.material_slots):
            return 0
        left -= (at - start).length + 1e-4
        start = at + way * 1e-4
        passed += 1
    return passed


def blocked(scene, made):
    """A camera in or behind a wall sees nothing else. That is said before somebody looks at an empty picture."""
    deps = bpy.context.evaluated_depsgraph_get()
    for s, _, cam in made:
        if cam.type != "CAMERA" or cam.data.type != "PERSP" or "aim" not in s or s["data"].get("fit"):
            continue
        goal = heart(bpy.data.objects[s["aim"]]) if isinstance(s["aim"], str) else Vector(s["aim"])
        eye, turn = cam.matrix_world.translation, cam.matrix_world.to_quaternion()
        corners, seen = cam.data.view_frame(scene=scene), set()
        for u, v in [(0.5, 0.5)] + [(u / 10, v / 10) for u in (1, 3, 7, 9) for v in (1, 3, 7, 9)]:
            p = [min(c[i] for c in corners) * (1 - w) + max(c[i] for c in corners) * w for i, w in ((0, u), (1, v))]
            way = turn @ Vector((*p, corners[0].z)).normalized()
            hit, _, _, _, ob, _ = cast(scene, deps, eye + way * cam.data.clip_start, way, max(0.5 * (goal - eye).length - cam.data.clip_start, 0.01))
            clear = hit and len(ob.material_slots) and all(clear_through(m.material) for m in ob.material_slots)
            seen.add(ob.name if hit and not clear and ob.visible_camera else None)
            if len(seen) > 1 or None in seen:
                break
        else:
            note(s, "it sees nothing but %s, which is right in front of it" % seen.pop())


def shines(mat):
    """Whether a material gives light."""
    for n in mat.node_tree.nodes if mat and mat.node_tree else ():
        power = n.inputs.get("Emission Strength" if n.bl_idname == "ShaderNodeBsdfPrincipled" else "Strength")
        if n.bl_idname in ("ShaderNodeBsdfPrincipled", "ShaderNodeEmission") and (power.is_linked or power.default_value > 0):
            return True
    return False


SOFT = 0.35  # how much of a card's half is its edge


def soft_edges(mat):
    """The same light, but less of it at the edges, as from a softbox. A sharp edge would show in glass and in ice."""
    name = mat.name + " soft"
    if name in bpy.data.materials:
        return bpy.data.materials[name]
    skin = [n for n in mat.node_tree.nodes if n.bl_idname == "ShaderNodeBsdfPrincipled"]
    if len(mat.node_tree.nodes) != 2 or len(skin) != 1 or mat.name.endswith(" soft"):
        return mat
    soft = mat.copy()
    soft.name = name
    tree = soft.node_tree
    power = next(n for n in tree.nodes if n.bl_idname == "ShaderNodeBsdfPrincipled").inputs["Emission Strength"]
    place, parts, both = (tree.nodes.new(n) for n in ("ShaderNodeTexCoord", "ShaderNodeSeparateXYZ", "ShaderNodeMath"))
    tree.links.new(place.outputs["Generated"], parts.inputs[0])
    both.operation = "MULTIPLY"
    last = both
    for i in range(2):
        near, edge = tree.nodes.new("ShaderNodeMath"), tree.nodes.new("ShaderNodeMapRange")
        near.operation, near.inputs[1].default_value = "PINGPONG", 0.5
        edge.interpolation_type, edge.inputs["From Max"].default_value = "SMOOTHSTEP", SOFT / 2
        tree.links.new(parts.outputs[i], near.inputs[0])
        tree.links.new(near.outputs[0], edge.inputs["Value"])
        tree.links.new(edge.outputs[0], both.inputs[i])
    last = tree.nodes.new("ShaderNodeMath")
    last.operation, last.inputs[1].default_value = "MULTIPLY", power.default_value / (1 - SOFT / 2)
    tree.links.new(both.outputs[0], last.inputs[0])
    tree.links.new(last.outputs[0], power)
    return soft


def set_flags(made):
    for s, _, ob in made:
        with at_line(s["line"]):
            if s.get("hide_render"):
                ob.hide_render = True
            if s.get("hide_viewport"):
                ob.hide_viewport = True
            if s.get("hide_select"):
                ob.hide_select = True
            if s.get("unseen"):  # only in mirrors, and what is a card or shines also through glass, but no tree in a window
                shining = any(shines(m.material) for m in ob.material_slots)
                ob.visible_camera = False
                ob.visible_transmission = shining or s["kind"] in ("plane", "grid", "circle")
                ob.visible_shadow = not shining  # a card that shines stands in no light's way
            if ob.type == "MESH" and not ob.visible_camera and len(ob.data.polygons) == 1:
                for m in ob.material_slots:
                    if shines(m.material):
                        m.material = soft_edges(m.material)
            if s.get("hidden"):
                ob.hide_render = True
                ob.hide_set(True)


def layer_collection(root, name):
    for c in root.children:
        hit = c if c.collection.name == name else layer_collection(c, name)
        if hit:
            return hit
    return None


def set_view(view, key, word):
    """The view transform or its look. Blender only lists them when one doesn't fit."""
    try:
        setattr(view, key, word)
        return
    except TypeError as e:
        names = re.findall(r"'([^']*)'", str(e).split(" not found in ")[-1])
    for name in names:
        if norm(word) in (norm(name), norm(name.split(" - ")[-1])):
            setattr(view, key, name)
            return
    what = "there is no view" if key == "view_transform" else "%s has no look" % view.view_transform
    raise Fail("%s '%s'; it can be %s" % (what, word, ", ".join(names)))


def make_scene(scene, spec, made):
    spec = spec or {}
    if "name" in spec:
        scene.name = spec["name"]
    if "frames" in spec:
        scene.frame_start, scene.frame_end = spec["frames"]
    elif not EDIT:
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
        if r.engine == "CYCLES" and not EDIT:
            # Enough to see through ice in a full glass. Light that falls through glass is in its material.
            c = scene.cycles
            c.max_bounces = c.transmission_bounces = c.transparent_max_bounces = 24
            c.caustics_refractive = not any(m.node_tree and m.node_tree.nodes.get("Light through") for m in bpy.data.materials)
    if "samples" in spec:
        if r.engine == "CYCLES":
            scene.cycles.samples = int(spec["samples"])
        else:
            scene.eevee.taa_render_samples = int(spec["samples"])
    view = scene.view_settings
    if spec.get("exposure", "auto") != "auto":
        view.exposure = spec["exposure"]
    new = not EDIT and not OPEN
    if "view" in spec:
        set_view(view, "view_transform", spec["view"])
    elif new:
        with contextlib.suppress(Fail):
            set_view(view, "view_transform", "AgX")  # Filmic, which had to do before it, makes light wood look like wax
    if "look" in spec:
        set_view(view, "look", spec["look"])
    elif new and view.view_transform in ("AgX", "Filmic"):
        set_view(view, "look", "Medium High Contrast")  # deep blacks and full colors, as from a camera
    if "white" in spec:
        if not hasattr(view, "use_white_balance"):
            raise Fail("a white balance needs Blender 4.3 or newer")
        if spec["white"] != "auto":  # see `expose`
            view.use_white_balance, view.white_balance_temperature = True, spec["white"]
    if "lens" in spec:
        lens(scene, spec["lens"])
    if spec.get("caustics"):
        bunch_light(scene)
    for key, v in spec.get("set", {}).items():
        set_path(scene, key, v)
    if spec.get("transparent"):
        r.film_transparent = True
    if "units" in spec:
        scene.unit_settings.system = spec["units"].upper()
    if "unit_scale" in spec:
        scene.unit_settings.scale_length = spec["unit_scale"]
    cams = [ob for _, _, ob in made if ob.type == "CAMERA"]
    if "camera" in spec:
        scene.camera = bpy.data.objects.get(spec["camera"])
    elif scene.camera is None and (cams or LOST.get("camera")):
        # After `- Camera`, the scene looks through another one, if there is one.
        scene.camera = next((ob for ob in (*cams, *scene.objects) if ob.type == "CAMERA"), None)


def build(plan, scene):
    global FINE
    FINE = (plan["scene"] or {}).get("engine", "Cycles" if EDIT and scene.render.engine == "CYCLES" else "") == "Cycles"
    bpy.context.view_layer.update()
    delete(plan["deletes"], plan)
    for spec in plan["node_groups"]:
        with at_line(spec["line"]):
            old = bpy.data.node_groups.get(spec["name"])
            if old and spec.get("keep"):
                continue
            if old:
                old.name = "replaced " + spec["name"]
            tree = bpy.data.node_groups.new(spec["name"], spec["kind"].capitalize() + "NodeTree")
            if old:
                old.user_remap(tree)
                bpy.data.node_groups.remove(old)
            make_interface(tree, spec.get("in", []), "INPUT")
            make_interface(tree, spec.get("out", []), "OUTPUT")
            if spec["kind"] == "geometry":
                tree.is_modifier = True
            elif spec["kind"] == "compositor":
                compose(scene, tree)
    for spec in plan["materials"]:
        with at_line(spec["line"]):
            make_material(spec)
    for spec in plan["node_groups"]:
        with at_line(spec["line"]):
            fill_tree(bpy.data.node_groups[spec["name"]], spec["nodes"], "NodeGroupOutput", spec.get("keep", False))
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
        c = bpy.data.collections.get(spec["name"])
        if c is None:
            c = bpy.data.collections.new(spec["name"])
            (colls[spec["parent"]] if spec["parent"] is not None else scene.collection).children.link(c)
        colls.append(c)
    made = build_objects(scene, plan["objects"], colls)
    kept = take_places(made)
    bpy.context.view_layer.update()
    made += change_objects(plan["changes"], colls)
    if BENCH in bpy.data.scenes:
        bpy.data.scenes.remove(bench())
    if not ERRORS:
        settle(made)
        put_back(kept, {c["name"] for s in plan["changes"] for c in s["copies"]})
        lay_grain()
        fit_grain()
        fit_wear()
        for ob in {ob for _, _, ob in made}:
            loosen_mist(ob)
    for s, _, ob in made:
        if "keys" in s:
            with at_line(s["line"]):
                animate(ob, s["keys"])
    with at_line((plan["scene"] or {}).get("line", 1)):
        make_scene(scene, plan["scene"], made)
    if scene.render.engine == "CYCLES" and not ERRORS:
        if EDIT and "engine" in (plan["scene"] or {}):
            # What was built for EEVEE has its color on the surface.
            COLORED.update(m.name for m in bpy.data.materials if m.node_tree and m.node_tree.nodes.get("Light through"))
        make_room(scene)
        deepen()
    scene.frame_set(scene.frame_current if EDIT else scene.frame_start)
    for s, c, ob in made:
        if s["data"].get("fit"):
            with at_line(s["line"]):
                others = [({"kind": "plane" if min(o.dimensions) < 1e-4 else "mesh"}, None, o) for o in scene.objects] if EDIT else made
                frame_all(ob, others, s, c)
    if not ERRORS:
        into_view(scene, made)
        tend_hairs(scene)
    set_flags(made)
    if not ERRORS:
        blocked(scene, made)
    rename(made)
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
    for group, specs in ((bpy.data.materials, plan["materials"]), (bpy.data.node_groups, plan["node_groups"])):
        for data in filter(None, (group.get(s["name"]) for s in specs)):
            if data.users == 0:
                data.use_fake_user = True
    return made


def optix_is_compiled():
    """Whether OptiX has its large program, the one for worn edges, in its cache. Compiling it takes minutes, and where
    the cache can't be opened, as in Codex's sandbox, it would be compiled again for every picture."""
    folder = os.environ.get("OPTIX_CACHE_PATH")
    if not folder and os.name == "nt":
        folder = os.path.join(os.environ.get("LOCALAPPDATA", ""), "NVIDIA", "OptixCache")
    path = os.path.join(folder or "/var/tmp/OptixCache_" + os.environ.get("USER", ""), "optix7cache.db")
    try:
        import sqlite3

        with contextlib.closing(sqlite3.connect(pathlib.Path(path).as_uri() + "?mode=ro", uri=True, timeout=1)) as cache:
            return cache.execute("SELECT MAX(size) FROM cache_info").fetchone()[0] > 7_000_000
    except Exception:
        return False


def on_graphics_card(scene):
    """Lets Cycles use an NVIDIA card, which is many times as fast. CUDA comes compiled with Blender and starts at once,
    OptiX is faster in scenes with much in them, if it needn't compile first."""
    if scene.render.engine != "CYCLES":
        return False
    try:
        cycles = bpy.context.preferences.addons["cycles"].preferences
        for kind in ("OPTIX", "CUDA") if optix_is_compiled() else ("CUDA",):
            if kind in [k[0] for k in cycles.get_device_types(bpy.context)] and cycles.get_devices_for_type(kind):
                cycles.compute_device_type = kind
                cycles.get_devices()
                for d in cycles.devices:
                    d.use = d.type == kind
                scene.cycles.device = "GPU"
                return True
    except Exception:
        pass
    return False


def draw(scene, path):
    """Renders to a file, on the graphics card if that works."""
    scene.render.filepath = path
    device = scene.cycles.device if scene.render.engine == "CYCLES" else None
    card = on_graphics_card(scene)
    try:
        bpy.ops.render.render(write_still=True)
    except RuntimeError:
        if not card:
            raise
        scene.cycles.device = "CPU"
        bpy.ops.render.render(write_still=True)
    if card:
        scene.cycles.device = device


LUMINANCE = (0.2126, 0.7152, 0.0722)


def light_meter(scene):
    """A picture to measure, with three columns in turn: the light that comes from there, the color of what is there, and
    the light that falls on it. Below 0 where nothing is, or a light itself. The first layer needs `METERED` for it."""
    if not hasattr(scene, "compositing_node_group"):
        return None
    tree = bpy.data.node_groups.new("Light meter", "CompositorNodeTree")
    tree.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    picture = tree.nodes.new("CompositorNodeRLayers")
    image, color, glow, direct, around = (picture.outputs.get(k) for k in ("Image", "Diffuse Color", "Emission", "Diffuse Direct", "Diffuse Indirect"))
    if color is None or glow is None or direct is None:
        bpy.data.node_groups.remove(tree)
        return None

    def node(kind, how, *inputs):
        n = tree.nodes.new("ShaderNode" + kind)
        n.operation = how
        for i, v in enumerate(inputs):
            if isinstance(v, bpy.types.NodeSocket):
                tree.links.new(v, n.inputs[i])
            else:
                n.inputs[i].default_value = v
        return n.outputs["Value" if how == "DOT_PRODUCT" or kind == "Math" else "Vector"]

    bright, own = (node("VectorMath", "DOT_PRODUCT", v, LUMINANCE) for v in (image, glow))
    lit = node("Math", "LESS_THAN", own, node("Math", "MULTIPLY", bright, 0.5))
    there = node("Math", "GREATER_THAN", node("Math", "MULTIPLY", picture.outputs["Alpha"], lit), 0.5)
    place, apart = tree.nodes.new("CompositorNodeImageCoordinates"), tree.nodes.new("ShaderNodeSeparateXYZ")
    tree.links.new(image, place.inputs[0])
    tree.links.new(place.outputs["Pixel"], apart.inputs[0])
    third = node("Math", "MODULO", apart.outputs[0], 3.0)
    first, last = node("Math", "LESS_THAN", third, 0.75), node("Math", "GREATER_THAN", third, 1.75)
    falls = node("VectorMath", "ADD", direct, around) if scene.render.engine == "CYCLES" and around else direct
    all3 = node("VectorMath", "MULTIPLY", image, first)
    all3 = node("VectorMath", "MULTIPLY_ADD", color, node("Math", "SUBTRACT", 1.0, node("Math", "ADD", first, last)), all3)
    all3 = node("VectorMath", "MULTIPLY_ADD", falls, last, all3)
    end = tree.nodes.new("NodeGroupOutput")
    tree.links.new(node("VectorMath", "MULTIPLY_ADD", all3, there, node("Math", "SUBTRACT", there, 1.0)), end.inputs[0])
    return tree


METERED = ("use_pass_diffuse_color", "use_pass_diffuse_direct", "use_pass_diffuse_indirect", "use_pass_emit")


def measured(scene):
    """From a small render without the sky: how much light comes from the places in it, how light the things there are (only
    those that have a color, not glass and metal), and which color the light has that falls on them."""
    r, settings, layer = scene.render, scene.render.image_settings, scene.view_layers[0]
    ours = [(r, "resolution_x", 240), (r, "resolution_y", max(round(240 * r.resolution_y / r.resolution_x), 1)), (r, "resolution_percentage", 100),
            (r, "film_transparent", True), (r, "use_motion_blur", False), (r, "use_border", False), (r, "use_compositing", False), (r, "use_sequencer", False),
            (settings, "file_format", "OPEN_EXR"), (settings, "color_mode", "RGBA"), (settings, "color_depth", "32")]
    ours += [(scene.cycles, "samples", 48)] if r.engine == "CYCLES" else [(scene.eevee, "taa_render_samples", 16)]
    passes = [(layer, p, True) for p in METERED if hasattr(layer, p)]
    kept = [(of, key, getattr(of, key)) for of, key, _ in [*ours, (r, "filepath", ""), *passes]]
    for of, key, value in passes:
        setattr(of, key, value)
    meter = light_meter(scene)
    if meter:
        kept.append((scene, "compositing_node_group", scene.compositing_node_group))
        ours += [(r, "use_compositing", True), (scene, "compositing_node_group", meter)]
    path = os.path.join(bpy.app.tempdir, "light.exr")
    image = None
    try:
        for of, key, value in ours:
            setattr(of, key, value)
        draw(scene, path)
        image = bpy.data.images.load(path)
        wide, pixels = image.size[0], numpy.empty(len(image.pixels), dtype=numpy.float32)
        image.pixels.foreach_get(pixels)
    except (RuntimeError, OSError):
        return None
    finally:
        for of, key, value in kept:
            setattr(of, key, value)
        if image:
            bpy.data.images.remove(image)
        if os.path.exists(path):
            os.remove(path)
        if meter:
            bpy.data.node_groups.remove(meter)
    if not meter:
        pixels = pixels.reshape(-1, 4)
        light = pixels[pixels[:, 3] > 0.5][:, :3].astype(numpy.float64) @ LUMINANCE
        return (light, light[:0], None, None) if len(light) >= 0.02 * len(pixels) else None
    pixels = pixels.reshape(-1, wide, 4)[:, :wide // 3 * 3, :3].astype(numpy.float64)
    light, color, falls = (pixels[:, i::3].reshape(-1, 3) for i in range(3))
    there = light[:, 0] > -0.5
    pale = color @ LUMINANCE
    some = there & (pale > 0.004) & (falls[:, 0] > -0.5)
    light = light[there] @ LUMINANCE
    sky = ~there.reshape(-1, wide // 3)
    return (light, pale[some], pale[some] @ falls[some], sky) if len(light) >= 0.02 * len(there) else None


def sky_light(scene, where):
    """How bright the sky is that the picture shows at these places, from a picture of it alone."""
    alone, eye = bpy.data.scenes.new("Sky alone"), scene.camera.copy()
    path, image = os.path.join(bpy.app.tempdir, "sky.exr"), None
    try:
        eye.constraints.clear()
        eye.animation_data_clear()
        eye.parent = None
        eye.matrix_world = scene.camera.matrix_world
        alone.collection.objects.link(eye)
        alone.camera, alone.world, r = eye, scene.world, alone.render
        r.engine, alone.cycles.samples, alone.cycles.use_denoising = "CYCLES", 4, False
        r.resolution_x, r.resolution_y, r.resolution_percentage = where.shape[1], where.shape[0], 100
        r.image_settings.file_format, r.image_settings.color_depth = "OPEN_EXR", "32"
        r.filepath = path
        bpy.ops.render.render(write_still=True, scene=alone.name)
        image = bpy.data.images.load(path)
        pixels = numpy.empty(len(image.pixels), dtype=numpy.float32)
        image.pixels.foreach_get(pixels)
        return pixels.reshape(*where.shape, -1)[where][:, :3].astype(numpy.float64) @ LUMINANCE
    except (RuntimeError, OSError, ValueError):
        return None
    finally:
        if image:
            bpy.data.images.remove(image)
        if os.path.exists(path):
            os.remove(path)
        bpy.data.scenes.remove(alone)
        bpy.data.objects.remove(eye)


def kelvin(light):
    """The temperature of a color of light, by McCamy's formula, which doesn't hold for a deep blue."""
    x, y, z = numpy.array([(0.4124, 0.3576, 0.1805), LUMINANCE, (0.0193, 0.1192, 0.9505)]) @ light
    n = (x / (x + y + z) - 0.3320) / (0.1858 - y / (x + y + z))
    warmth = min(max(449 * n**3 + 3525 * n**2 + 6823.3 * n + 5520.33, 1500), 20000)
    return 20000 if light[2] > light[0] and warmth < 6000 else warmth


def tint_of(light, warmth):
    """How green, or if it is less than 10 how pink, light of that color is beside daylight of the same temperature."""
    x, y, z = numpy.array([(0.4124, 0.3576, 0.1805), LUMINANCE, (0.0193, 0.1192, 0.9505)]) @ light
    u, v, t = 4 * x / (x + 15 * y + 3 * z), 6 * y / (x + 15 * y + 3 * z), min(warmth, 15000)
    glow = (0.860117757 + 1.54118254e-4 * t + 1.28641212e-7 * t * t) / (1 + 8.42420235e-4 * t + 7.08145163e-7 * t * t)
    line = (0.317398726 + 4.22806245e-5 * t + 4.20481691e-8 * t * t) / (1 - 2.89741816e-5 * t + 1.61456053e-7 * t * t)
    return 3000 * math.copysign(math.hypot(u - glow, v - line), v - line)


def expose(scene, by=None, white=None, look=False):
    """Sets the exposure as a photographer does, so that lights only matter beside each other: very bright parts don't
    count, and light and dark things stay what they are. And which light counts as white, as a camera does by itself; if
    `white` is a number, only how pink or green that is. With `look` also the contrast."""
    view, found = scene.view_settings, {}
    lit = any(o.type == "LIGHT" and not o.hide_render for o in scene.objects) or scene.world
    if scene.camera is None or not lit or scene.render.engine == "BLENDER_WORKBENCH" or by is None and not white:
        return found
    places = measured(scene)
    if places is None:
        return found
    light, pales, falls, sky = places
    counts = in_focus(scene, sky)
    order = numpy.argsort(light)
    light, counts = light[order], (numpy.ones(len(light)) if counts is None else counts[order])
    upto = numpy.cumsum(counts) / counts.sum()
    if by is not None and light[-1] > 1e-5:
        usual, much = (v[:int(numpy.searchsorted(upto, 0.95)) + 1] for v in (light, counts))
        middle = math.exp(numpy.average(numpy.log(numpy.maximum(usual, max(min(0.002, 0.01 * usual[-1]), 1e-6))), weights=much))
        stops = math.log2(0.19 / middle)
        # In much more light than a lamp gives, all of it is darker, and in little light it stays a bit dark. How weak the
        # lights are doesn't matter: a street at night is to be seen too.
        stops = 0.8 * min(stops, 3) + 0.9 * max(stops - 3, 0) if stops > 0 else min(stops * 0.3, stops + 1)
        # A white room is to be white, and a bar of dark wood dark, though a camera would make both of them gray.
        if len(pales) > 0.05 * len(light):
            pale = math.log2(math.exp(numpy.log(pales).mean()) / 0.18)
            stops += min(pale, 1) if pale > 0 else max(0.25 * pale, -0.75)
        # But a large part of it is never burnt out, and where much is dark, nothing glares: a bar in the evening is
        # to look like one. So it is in pictures that look real.
        high, deep = max(light[min(int(numpy.searchsorted(upto, 0.9)), len(light) - 1)], 1e-4), float((light * 2**stops < 0.03).mean())
        stops = min(stops, math.log2(2 / high))
        stops = min(stops, max(math.log2(float(numpy.interp(deep, (0.05, 0.2), (2, 0.5))) / high), stops - 0.6))
        # Nor a large sky: the land under an evening sky is dark. A window may be white, though.
        if sky is not None and sky.mean() > 0.12 and pictured(scene.world) and not indoors(scene):
            above = sky_light(scene, sky)
            if above is not None and len(above):
                # When the sun is down, the sky itself is dim: a bright one would make a pale day of the evening.
                sun = [math.degrees(n.sun_elevation) for n in skies(scene.world)]
                usual = float(numpy.interp(sun[0], (-6, -1, 3), (0.28, 0.4, 0.75))) if sun else 0.8
                burnt = stops - math.log2(usual / max(float(numpy.median(above)), 1e-6))
                stops -= min(max(burnt, 0), 3.5) * min((sky.mean() - 0.12) / 0.15, 1)
        view.exposure = found["exposure"] = round(stops + by, 1)
        if look:
            # Photos have a lot of contrast. But where much is dark already, more of it leaves nothing to see there.
            dark = float((light * 2**view.exposure < 0.03).mean())
            set_view(view, "look", "Medium High Contrast" if dark > 0.1 else "High Contrast")
    if white and hasattr(view, "use_white_balance") and falls is not None and falls.min() > 0:
        # A part of the tint goes, as cameras do it: an evening is to look like one. Little of a blue one, or dusk gets pale.
        # In a room more of it goes: its white walls and the warm light that they pass on to each other look yellow else.
        warm = 1e6 / kelvin(falls) - 154
        part, most = (0.5, 75) if warm > 0 and indoors(scene) else (0.35, 50)
        view.use_white_balance = True
        # Lamps and wood make it pinkish, which cameras take out too, or white walls get mauve. Not so in blue light.
        if hasattr(view, "white_balance_tint"):
            whole = float(numpy.interp(kelvin(falls), (6500, 9000), (1, 0)))
            tint = 10 + min(max(whole * (tint_of(falls, kelvin(falls)) - 10), -30), 15)
            # An evening sky is orange and blue, and lamps in it are yellow; without this all of them get pink.
            if any(n.sun_elevation < math.radians(1) for n in skies(scene.world)):
                tint = min(tint, -4)
            view.white_balance_tint = round(tint, 1)
        if white == "auto":
            view.white_balance_temperature = found["white"] = 50 * round(1e6 / (154 + min(part * warm, most) if warm > 0 else 154 + max(0.15 * warm, -12)) / 50)
    return found


def in_focus(scene, sky):
    """How much each place in the picture counts for its light, but for the sky: what is out of focus counts little."""
    cam = scene.camera.data
    if sky is None or cam.type != "PERSP" or not cam.dof.use_dof or scene.render.engine != "CYCLES":
        return None
    deps, eye, ahead = bpy.context.evaluated_depsgraph_get(), scene.camera.matrix_world.translation, scene.camera.matrix_world.to_quaternion() @ Vector((0, 0, -1))
    focus = cam.dof.focus_object
    sharp = max((focus.matrix_world.translation - eye).dot(ahead) if focus else cam.dof.focus_distance, 0.01)
    far = numpy.array([(at - eye).dot(ahead) if hit else 1e4 for _, hit, at, _, _ in views(scene, deps, sky.shape[1], sky.shape[0])])
    far = numpy.maximum(far.reshape(sky.shape[1], sky.shape[0]).T, 0.01)
    long = cam.lens / 1000 / scene.unit_settings.scale_length
    blur = long * long / cam.dof.aperture_fstop / max(sharp - long, 0.01) * numpy.abs(far - sharp) / far / (cam.sensor_width / 1000 / scene.unit_settings.scale_length)
    return numpy.interp(blur, (0.004, 0.025), (1, 0.15))[~sky]


def views(scene, deps, wide, high):
    """What the camera sees at even places of its picture, through glass: the way there, whether it meets something, where,
    how that faces, and what it is."""
    cam = scene.camera
    corners, turn, eye = cam.data.view_frame(scene=scene), cam.matrix_world.to_quaternion(), cam.matrix_world.translation
    for i in range(wide):
        for j in range(high):
            p = [min(c[k] for c in corners) * (1 - w) + max(c[k] for c in corners) * w for k, w in ((0, (i + 0.5) / wide), (1, (j + 0.5) / high))]
            way, start = turn @ Vector((*p, corners[0].z)).normalized(), eye
            for _ in range(8):
                hit, at, normal, _, ob, _ = cast(scene, deps, start, way, 1000)
                if not hit or not (len(ob.material_slots) and all(clear_through(s.material) for s in ob.material_slots)):
                    break
                start = at + way * 1e-4
            yield way, hit, at, normal, ob


def indoors(scene):
    """Whether there is a roof over the camera, or over most of what it sees: a room may be open where the camera stands."""
    deps, eye = bpy.context.evaluated_depsgraph_get(), scene.camera.matrix_world.translation
    ways = [Vector((0, 0, 1))] + [Vector((0.6 * math.cos(a), 0.6 * math.sin(a), 0.8)) for a in (0.3, 1.9, 3.4, 5.0)]
    if sum(bool(cast(scene, deps, eye, way, 30)[0]) for way in ways) > 2:
        return True
    if scene.camera.data.type != "PERSP":
        return False
    seen = [hit and bool(cast(scene, deps, at - way * 0.004, ways[0], 30)[0]) for way, hit, at, _, _ in views(scene, deps, 9, 5)]
    return sum(seen) > 0.6 * len(seen)


def close_up(scene, name):
    """Only the part of the picture with this object and what belongs to it, as large as the whole would be."""
    from bpy_extras.object_utils import world_to_camera_view

    top, cam, r = bpy.data.objects[name], scene.camera, scene.render
    deps, points = bpy.context.evaluated_depsgraph_get(), []
    for ob in (top, *top.children_recursive):
        if ob.type in ("MESH", "CURVE", "FONT") and ob.visible_camera and not ob.hide_render:
            points += [ob.matrix_world @ Vector(c) for c in ob.evaluated_get(deps).bound_box]
    seen = [world_to_camera_view(scene, cam, p) for p in points]
    low, high = ([lim(max(min(p[i], 1), 0) for p in seen) if seen else 0 for i in (0, 1)] for lim in (min, max))
    if not seen or max(p.z for p in seen) <= 0 or min(high[0] - low[0], high[1] - low[1]) <= 0:
        raise Fail("'%s' isn't in the picture that %s takes" % (name, cam.name))
    part = min(max(1.25 * max(high[0] - low[0], high[1] - low[1]), 0.02), 1)
    r.use_border = r.use_crop_to_border = True
    for i, k in enumerate("xy"):
        wide = getattr(r, "resolution_" + k)
        whole = round(wide / part)
        start = min(max(round((low[i] + high[i]) / 2 * whole - wide / 2), 0), whole - wide)
        setattr(r, "resolution_" + k, whole)
        setattr(r, "border_min_" + k, (start + 0.01) / whole)  # Blender cuts off what is less than a pixel
        setattr(r, "border_max_" + k, (start + wide + 0.01) / whole)
    r.use_compositing = False  # the corners of the lens are not here


def beyond(scene, made):
    """What the picture doesn't show, or only a part of: the names of what there is one of, not the legs of a table."""
    from bpy_extras.object_utils import world_to_camera_view

    bpy.context.view_layer.update()
    deps, gone, cut = bpy.context.evaluated_depsgraph_get(), [], []
    for spec, _, ob in made:
        if ob.type not in ("MESH", "FONT", "CURVE") or ob.hide_render or not ob.visible_camera or len(spec["copies"]) > 1 or airy(ob):
            continue
        seen = [world_to_camera_view(scene, scene.camera, ob.matrix_world @ Vector(c)) for c in ob.evaluated_get(deps).bound_box]
        if min(p.z for p in seen) <= 0:
            if max(p.z for p in seen) <= 0:
                gone.append(ob)
            continue
        sides = [(min(p[i] for p in seen), max(p[i] for p in seen)) for i in (0, 1)]
        if any(high < 0.01 or low > 0.99 for low, high in sides):
            gone.append(ob)
        elif all(high - low < 0.4 for low, high in sides) and any(max(-low, high - 1) > 0.15 * (high - low) for low, high in sides):
            cut.append(ob)
    said = []
    for what, obs in (("not in the picture: ", gone), ("cut off by its edge: ", cut)):
        names = [ob.name for ob in obs if ob.parent not in obs]
        if names:
            said.append(what + ", ".join(names[:5]) + (" +%d" % (len(names) - 5) if len(names) > 5 else ""))
    return "; ".join(said)


def looks(scene, path, silent=False):
    """What can be measured in a picture, so that one knows without looking: how dark it is, and how large the thing is
    that it is about."""
    from bpy_extras.object_utils import world_to_camera_view

    said, image = [], bpy.data.images.load(path)
    try:
        pixels = numpy.empty(len(image.pixels), dtype=numpy.float32)
        image.pixels.foreach_get(pixels)
    finally:
        bpy.data.images.remove(image)
    light = numpy.sort(pixels.reshape(-1, 4)[:, :3] @ numpy.array(LUMINANCE, dtype=numpy.float32))
    part = lambda n: round(100 * n / len(light))
    middle, black, white = 100 * light[len(light) // 2], part(numpy.searchsorted(light, 0.06)), part(len(light) - numpy.searchsorted(light, 0.97))
    if not silent:
        said.append("middle tone %d%%, %d%% black" % (round(middle), black) + (", %d%% burnt out" % white if white > 4 else ""))
    cam = scene.camera
    if cam and cam.data.type == "PERSP" and cam.data.dof.use_dof:
        deps, best, focus, sharp = bpy.context.evaluated_depsgraph_get(), None, cam.data.dof.focus_object, cam.data.dof.focus_distance
        solid = lambda ob: ob.type in ("MESH", "FONT", "CURVE") and not ob.hide_render and ob.visible_camera and not airy(ob)
        corners = lambda ob: [o.matrix_world @ Vector(c) for o in (ob, *ob.children_recursive) if o == ob or solid(o) for c in o.evaluated_get(deps).bound_box]
        middle = sum((focus.matrix_world @ Vector(c) for c in focus.evaluated_get(deps).bound_box), Vector()) / 8 if focus else None
        for ob in scene.objects:
            if ob.type not in ("MESH", "FONT", "CURVE") or ob.hide_render or not ob.visible_camera or min(ob.dimensions) < 0.02 * max(ob.dimensions) or airy(ob):
                continue
            points = corners(ob)
            seen = [world_to_camera_view(scene, cam, p) for p in points]
            # What the focus is on, or the glass that this is in; without one, what is about as far away.
            if focus and any(not min(p[i] for p in points) - 1e-3 <= middle[i] <= max(p[i] for p in points) + 1e-3 for i in range(3)):
                continue
            if min(p.z for p in seen) <= 0 or not focus and not 0.8 * sharp < sum(p.z for p in seen) / len(seen) < 1.25 * sharp:
                continue
            low, high = min(p.y for p in seen), max(p.y for p in seen)
            if max(p.x for p in seen) - min(p.x for p in seen) < 1 and -0.1 < low and high < 1.1 and (best is None or high - low > best[0]):
                best = high - low, ob.name
        if best:
            said.append("%s is %d%% as high as the picture" % (best[1], round(100 * best[0])))
    return "; ".join(said)


def preview(scene, path, size, frame=None, camera=None, near=None):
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
    # A mark by which the next render knows that it may replace this picture.
    r.use_stamp_note, r.stamp_note_text = True, "blendpeek"
    r.image_settings.file_format = "PNG"
    if near:
        bpy.context.view_layer.update()
        close_up(scene, near)
    draw(scene, path)


def run(job):
    """Background mode: start empty or with a file, build, save. Writes nothing if there is any problem."""
    global BASE, EDIT
    BASE, EDIT = job["base"], bool(job["file"])
    if EDIT:
        bpy.ops.wm.open_mainfile(filepath=job["file"], load_ui=True, use_scripts=False)
        if bpy.context.object and bpy.context.object.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")
        if bpy.data.version[:2] > bpy.app.version[:2]:
            newer = ".".join(str(v) for v in bpy.data.version[:2])
            return {"errors": [{"line": 0, "msg": "the file is from Blender %s, newer than this Blender %s, which would lose things" % (newer, bpy.app.version_string)}]}
    else:
        bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    had = {f for f in [*bpy.data.images, *bpy.data.fonts]}
    made = build(job["plan"], scene)
    said = run_code(job["code"]) if job["code"] else []
    scene = bpy.context.scene
    if ERRORS:
        return {"errors": ERRORS}
    in_reach(scene, made)
    if (job["plan"]["world"] or {}).get("onto"):
        with at_line(job["plan"]["world"]["line"]):
            sun_onto(scene, job["plan"]["world"])
        if ERRORS:
            return {"errors": ERRORS}
    asked, white = ((job["plan"]["scene"] or {}).get(k) for k in ("exposure", "white"))
    if asked is None and not EDIT and (job["render"] or scene.render.engine == "CYCLES" and any(o.lower().endswith(".blend") for o in job["outputs"])):
        asked = "auto"
        if white is None and scene.view_settings.view_transform == "AgX":
            white = 6500  # lamps stay as warm as they are, and only what is pink in their light goes
    by = (job["plan"]["scene"] or {}).get("exposure_by", 0)
    # Nobody has to think about what fits by itself.
    silent = asked == "auto" and "exposure" not in (job["plan"]["scene"] or {})
    usual = scene.view_settings.view_transform == "AgX" and scene.view_settings.look.endswith("High Contrast") and "look" not in (job["plan"]["scene"] or {})
    fits = expose(scene, by if asked == "auto" else None, white, usual)
    if asked is not None:
        fit_glow(scene)
    if EDIT and asked is None and scene.camera and scene.render.engine != "BLENDER_WORKBENCH" and (job["plan"]["world"] or any(ob.type == "LIGHT" for _, _, ob in made)):
        NOTES.append({"line": 0, "msg": "the exposure is still %s; scene exposure auto fits it to the light" % short(scene.view_settings.exposure)})
    files = [f for f in [*bpy.data.images, *bpy.data.fonts] if f not in had and os.path.isabs(f.filepath) and not f.filepath.startswith("//")]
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
            moved = EDIT and os.path.normcase(os.path.dirname(out)) != os.path.normcase(os.path.dirname(job["file"]))
            much = not EDIT and sum(len(me.vertices) for me in bpy.data.meshes) > 20000
            bpy.ops.wm.save_as_mainfile(filepath=out, compress=job["compress"] or much, relative_remap=moved)
        else:
            kind = "GLB" if out.lower().endswith(".glb") else "GLTF_SEPARATE"
            undo = show_plain()
            bpy.ops.export_scene.gltf(filepath=out, export_format=kind, export_apply=True, use_renderable=True)
            for back in undo:
                back()
    found, own, out, tone = sorted(report(made), key=beside_the_point(scene, made)), scene.camera, "", ""
    if job["render"]:
        preview(scene, job["render"], job["render_size"], job["render_frame"], job["render_camera"], job["render_near"])
        if own and not job["render_near"]:
            out, tone = beyond(scene, made), looks(scene, job["render"], silent)
            tone += sunlit(scene)[0 if tone else 2:]
    return {"errors": [], "objects": len(made), "shapes": found, "notes": NOTES, "said": said, "exposure_by": by, "beyond": out, "tone": tone, **fits}


def in_reach(scene, made):
    """Blender's cameras see nothing that is farther away than a kilometer: a new one sees all there is."""
    deps = bpy.context.evaluated_depsgraph_get()
    solid = [ob for ob in scene.objects if ob.type in ("MESH", "FONT", "CURVE") and not ob.hide_render]
    for cam in {ob for _, _, ob in made if ob.type == "CAMERA"} | {scene.camera} - {None}:
        eye, end = cam.matrix_world.translation, cam.data.clip_end
        far = [(max((ob.matrix_world @ Vector(c) - eye).length for c in ob.evaluated_get(deps).bound_box), ob.name) for ob in solid]
        far = max(far, default=(0, ""))
        spec = next((s for s, _, ob in made if ob == cam), None)
        if far[0] <= end:
            continue
        if spec and "clip" not in spec["data"]:
            cam.data.clip_end = 1.2 * far[0]
        elif not spec and any(ob.name == far[1] for _, _, ob in made):
            NOTES.append({"line": 0, "msg": "%s goes on for %s m, but %s sees only %s m far; %s: camera clip .1 %s" % (far[1], short(round(far[0])), cam.name, short(end), cam.name, short(math.ceil(1.2 * far[0])))})


def seen_spots(scene, deps, goal, most=60):
    """Points all over an object and its parts, with the way each faces: those that the camera sees, if it sees some."""
    corners = []
    for ob in (goal, *goal.children_recursive):
        if ob.type in ("MESH", "FONT", "CURVE") and not ob.hide_render and ob.visible_camera and not airy(ob):
            ev = ob.evaluated_get(deps)
            me = ev.to_mesh()
            me.calc_loop_triangles()
            tri = numpy.zeros(3 * len(me.loop_triangles), numpy.int32)
            me.loop_triangles.foreach_get("vertices", tri)
            corners.append((coords(me) @ numpy.array(ob.matrix_world.to_3x3()).T + numpy.array(ob.matrix_world.translation))[tri.reshape(-1, 3)])
            ev.to_mesh_clear()
    corners = numpy.concatenate(corners) if corners else numpy.zeros((0, 3, 3))
    face = numpy.cross(corners[:, 1] - corners[:, 0], corners[:, 2] - corners[:, 0])
    area = numpy.linalg.norm(face, axis=1)
    if not area.sum():
        return []
    rnd = numpy.random.default_rng(1)
    at = numpy.minimum(numpy.searchsorted(numpy.cumsum(area), rnd.random(600) * area.sum()), len(area) - 1)
    u, v = rnd.random((2, 600))
    u, v = numpy.where(u + v > 1, 1 - u, u), numpy.where(u + v > 1, 1 - v, v)
    a, b, c = corners[at].transpose(1, 0, 2)
    spots = [(Vector(p), Vector(n)) for p, n in zip(a + (b - a) * u[:, None] + (c - a) * v[:, None], (face[at] / area[at][:, None]))]
    if scene.camera:
        eye = scene.camera.matrix_world.translation
        spots = [(p, n if n.dot(eye - p) > 0 else -n) for p, n in spots]
        seen = [(p, n) for p, n in spots if in_sight(scene, deps, eye, p + n * 0.004)]
        spots = seen if len(seen) > 12 else spots
    return spots[:most]


def sun_onto(scene, spec):
    """Turns the sky so that its sun falls on something, in a room through the window: nobody finds that by trying."""
    name, sky = spec["onto"], skies(scene.world)
    if not sky:
        raise Fail("onto goes with a sky, as in world sky 16 onto %s" % name)
    goal, cam, high = bpy.data.objects[name], scene.camera, math.degrees(sky[0].sun_elevation)
    deps = bpy.context.evaluated_depsgraph_get()
    spots = seen_spots(scene, deps, goal)
    if not spots:
        raise Fail("'%s' has nothing for the sun to fall on" % name)
    front = cam.matrix_world.translation - heart(goal) if cam else Vector((0, -1, 0))
    front = math.degrees(math.atan2(front.y, front.x))

    def best(high):
        lit = []
        for turn in range(0, 360, 5):
            way = Vector((math.cos(math.radians(turn)) * math.cos(math.radians(high)), math.sin(math.radians(turn)) * math.cos(math.radians(high)), math.sin(math.radians(high))))
            faces = [(p, n, n.dot(way)) for p, n in spots]
            lit.append(sum(min(2 * f, 1) for p, n, f in faces if f > 0.05 and in_sight(scene, deps, p + n * 0.004, p + way * 2000)) / len(spots))
        # Not at the edge of a window, and rather from the side: light from where one stands makes things flat.
        side = lambda turn: abs((turn - front + 180) % 360 - 180)
        good = [0.5 * lit[k] + 0.25 * (lit[k - 1] + lit[(k + 1) % 72]) + (0.12 * math.exp(-(((side(5 * k) - 70) / 45) ** 2)) if lit[k] else 0) for k in range(72)]
        k = max(range(72), key=lambda k: good[k])
        return lit[k], 5 * k

    much, turn = best(high)
    was = high
    if much < 0.05:
        for other in sorted((h for h in (4, 7, 10, 13, 16, 20, 25, 30, 36, 43, 50, 60) if abs(h - was) > 1), key=lambda h: abs(h - was)):
            now, there = best(other)
            if now >= 0.1 or now > 2 * much and other == 60:
                much, turn, high = now, there, other
                break
    if much < 0.02:
        note(spec, "no sun reaches %s, wherever it stands: something is in its way on all sides" % name)
        return
    for n in sky:
        n.sun_elevation, n.sun_rotation = math.radians(high), math.radians((90 - turn) % 360)
    set_afterglow(scene.world)
    light_clouds(scene.world)
    where = "it falls on %s from rot %d" % (name, turn) if high == was else "at %s no sun reaches %s; at %s it does, from rot %d, so it stands there" % (short(was), name, short(high), turn)
    note(spec, "%s, on %d%% of what one sees of it" % (where, min(round(100 * much), 100)))


def sunlit(scene):
    """What the sun falls on in a room, or that it doesn't."""
    ways = [Vector((math.sin(n.sun_rotation) * math.cos(n.sun_elevation), math.cos(n.sun_rotation) * math.cos(n.sun_elevation), math.sin(n.sun_elevation)))
            for n in skies(scene.world) if n.sun_disc and n.sun_elevation > 0.02]
    ways += [ob.matrix_world.to_quaternion() @ Vector((0, 0, 1)) for ob in scene.objects if ob.type == "LIGHT" and ob.data.type == "SUN" and ob.data.energy > 0 and not ob.hide_render]
    cam = scene.camera
    if not ways or cam.data.type != "PERSP" or not indoors(scene):
        return ""
    deps, lit = bpy.context.evaluated_depsgraph_get(), {}
    for way, hit, at, normal, ob in views(scene, deps, 32, 18):
        # On the side of it that one sees, and in the room.
        if hit and any(abs(normal.dot(w)) > 0.05 and normal.dot(w) * normal.dot(way) < 0 and in_sight(scene, deps, at - way * 0.004, at + w * 2000) for w in ways):
            if cast(scene, deps, at - way * 0.004, Vector((0, 0, 1)), 30)[0]:
                lit[ob.name] = lit.get(ob.name, 0) + 1
    much = sum(lit.values()) / (32 * 18)
    if much < 0.005:
        return "; no sun falls on what one sees here"
    names = sorted(lit, key=lambda n: -lit[n])
    more = " and %d more" % (len(names) - 5) if len(names) > 5 else ""
    return "; sun on %d%% of it: %s%s" % (max(round(100 * much), 1), ", ".join(names[:5]), more)


def beside_the_point(scene, made):
    """Tells whether a shape has nothing to do with what the picture is about: that and its parts come first in the list."""
    cam = scene.camera
    about = cam.data.dof.focus_object if cam and cam.data.dof.use_dof else None
    aim = next((s.get("aim") for s, _, ob in made if ob == cam), None)
    about = about or (bpy.data.objects.get(aim) if isinstance(aim, str) else None)
    top = about.parent or about if about else None
    names = {ob.name for ob in (top, *top.children_recursive)} if top else ()
    middle = heart(about) if about else Vector(aim) if aim is not None else None

    def away(shape):
        return min((middle - Vector([(a + b) / 2 for a, b in zip(*shape["box"])])).length, 1e9) if middle else 0

    # And how many leaves a plant has, which nobody counts in a picture.
    return lambda shape: (shape["names"][0] not in names, not shape.get("leaves"), away(shape))


def run_code(code):
    """The Python of `blendpeek run`. Gives the lines that it printed; a mistake is told with its line, like one in a text."""
    said, own = io.StringIO(), "<code>"
    names = {"__name__": "__main__", "bpy": bpy, "bmesh": bmesh, "math": math, "random": random, "numpy": numpy, "np": numpy}
    names.update({"mathutils": mathutils, "Vector": Vector, "Matrix": Matrix, "Euler": Euler, "D": bpy.data, "C": bpy.context})
    try:
        with contextlib.redirect_stdout(said):
            exec(compile(code, own, "exec"), names)
    except (Exception, SystemExit) as e:
        if not (isinstance(e, SystemExit) and not e.code):
            lines = [f.lineno for f in traceback.extract_tb(e.__traceback__) if f.filename == own]
            if isinstance(e, SyntaxError) and e.filename == own:
                lines, e = [e.lineno or 0], "%s: %s" % (type(e).__name__, e.msg)
            else:
                e = "%s: %s" % (type(e).__name__, e)
            ERRORS.append({"line": lines[-1] if lines else 0, "msg": " ".join(e.split())[:600]})
    if bpy.context.object and bpy.context.object.mode != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")
    lines = [line.rstrip()[:400] for line in said.getvalue().splitlines() if line.strip()]
    return lines if len(lines) <= 40 else [*lines[:40], "+%d more lines" % (len(lines) - 40)]


def report(made):
    """Size and place of each shape, and whether what the steps made is whole: enough to check it without a picture."""
    deps, seen, out = bpy.context.evaluated_depsgraph_get(), {}, []
    for spec, c, ob in made:
        changed = "by_pattern" in spec and not spec["solid"]
        if changed or ob.type not in ("MESH", "FONT", "CURVE"):
            continue
        place = numpy.array(ob.matrix_world.to_3x3()).T, numpy.array(ob.matrix_world.translation)
        if spec["name"] in seen:
            # All copies together.
            one, points = seen[spec["name"]]
            if "each" in spec:
                points = numpy.array([tuple(p) for p in ob.bound_box])
            b = numpy.array(one["box"])
            b = box(numpy.concatenate([b, points @ place[0] + place[1]]))
            one["box"] = b.tolist()
            one["names"].append(ob.name)
            continue
        ev = ob.evaluated_get(deps)
        me = ev.to_mesh()
        if not len(me.vertices):
            continue
        points = coords(me)
        there = box(points @ place[0] + place[1])
        one = {"names": [ob.name], "box": there.tolist(), "size": (there[1] - there[0]).tolist()}
        if hasattr(ob.data, "materials"):
            one["mats"] = [s.material.name for s in ob.material_slots if s.material]
        if spec["kind"] == "plant":
            one["leaves"] = LEAVES.get(label(spec), 0)
        steps = spec["solid"]["steps"] if spec.get("solid") and "soft" not in spec else []
        # A plant or a floor of boards is many pieces, so only what was cut or joined is told of those.
        if "each" in spec:
            one["size"] = numpy.ptp(box(spec["first"]) @ numpy.abs(place[0]), axis=0).tolist()
        elif spec["kind"] not in ("plane", "grid", "circle", "leaf") and any(spec["kind"] not in GROWN or st["op"] in ("add", "cut", "keep", "hole") for st in steps):
            one.update(facts(me))
        if len(points) > 5000:
            # For many copies the corners have to do.
            b = box(points)
            points = numpy.array([[b[i][0], b[j][1], b[k][2]] for i in (0, 1) for j in (0, 1) for k in (0, 1)])
        seen[spec["name"]] = one, points
        out.append(one)
        ev.to_mesh_clear()
    return out


def run_in_open_blender(plan, base):
    """For `--script`: adds to the open scene and saves nothing."""
    global BASE, OPEN
    BASE, OPEN = base, True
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
