# Generates the test .blend files for blendpeek.
#
#   blender -b --factory-startup --python fixtures/make_fixtures.py -- fixtures
#
# Written for Blender 5.x; API differences with older versions are handled
# where they were met. Every saved file is scrubbed of absolute paths that
# Blender leaves in UI data and in stale path buffers, so the fixtures carry
# nothing from the machine that made them.
import io
import os
import struct
import sys
import zlib

import bpy

out = os.path.abspath(sys.argv[sys.argv.index("--") + 1])
os.makedirs(out, exist_ok=True)
bpy.context.preferences.filepaths.save_version = 0  # no .blend1 backups

ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
# Strings to scrub: the user name and the distinctive folder names of the
# paths involved. Matching parts rather than whole paths also catches stale
# tails, e.g. a path buffer that held "C:\Users\me\..." before Blender wrote
# "//lib.blend" over its start.
home = os.path.expanduser("~").rstrip("\\/")
NEEDLES = {b"AppData"}
user = os.path.basename(home)
if len(user) >= 4:
    NEEDLES.add(user.encode())
for p in (home, out, os.getcwd()):
    for part in p.replace("\\", "/").split("/"):
        if len(part) >= 8 and part not in ("blendpeek", "fixtures"):
            NEEDLES.add(part.encode())


def scrub_bytes(data):
    """Zero every printable path-like string that contains a needle."""
    data = bytearray(data)
    count = 0
    for needle in NEEDLES:
        i = data.find(needle)
        while i != -1:
            s = i
            while s > 0 and 32 <= data[s - 1] < 127:
                s -= 1
            e = i
            while e < len(data) and 32 <= data[e] < 127:
                e += 1
            run = bytes(data[s:e])
            if b"/" in run or b"\\" in run or run == needle:
                data[s:e] = bytes(e - s)
                count += 1
            i = data.find(needle, e)
    return bytes(data), count


def zstd_frames(raw, chunk=1 << 18):
    """Compress like Blender does: independent frames, then a skippable frame."""
    import zstandard

    c = zstandard.ZstdCompressor(level=3)
    frames = b"".join(c.compress(raw[i:i + chunk]) for i in range(0, len(raw), chunk))
    seek_table = struct.pack("<II", 0x184D2A5E, 8) + b"\0" * 8
    return frames + seek_table


def scrub(path):
    with open(path, "rb") as f:
        data = f.read()
    compressed = data[:4] == ZSTD_MAGIC
    if compressed:
        import zstandard

        reader = zstandard.ZstdDecompressor().stream_reader(io.BytesIO(data), read_across_frames=True)
        raw = reader.read()
    else:
        raw = data
    clean, count = scrub_bytes(raw)
    if count:
        with open(path, "wb") as f:
            f.write(zstd_frames(clean) if compressed else clean)
    left = [n for n in NEEDLES if n in clean]
    assert not left, f"{path}: private paths left: {left}"
    print(f"scrubbed {os.path.basename(path)}: {count} strings")


def save(name, compress=False):
    path = os.path.join(out, name)
    bpy.ops.wm.save_as_mainfile(filepath=path, compress=compress, copy=True)
    scrub(path)


def new_material(name):
    m = bpy.data.materials.new(name)
    if m.node_tree is None:
        m.use_nodes = True
    return m


def reset():
    bpy.ops.wm.read_factory_settings(use_empty=True)


def tiny_png(w=2, h=2):
    rows = b"".join(b"\x00" + b"\xff\x80\x00" * w for _ in range(h))

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def move_to(ob, coll):
    for c in list(ob.users_collection):
        c.objects.unlink(ob)
    coll.objects.link(ob)


# 1. The untouched factory default scene.
bpy.ops.wm.read_factory_settings()
save("default.blend")

# 2. A small library to link from.
reset()
bpy.ops.mesh.primitive_cone_add()
bpy.context.object.name = "Tree"
forest = bpy.data.collections.new("Forest")
bpy.context.scene.collection.children.link(forest)
bpy.ops.mesh.primitive_ico_sphere_add(location=(2, 0, 0))
bpy.context.object.name = "Rock"
move_to(bpy.context.object, forest)
bpy.ops.mesh.primitive_cylinder_add(location=(-2, 0, 0))
bpy.context.object.name = "Boulder"
save("lib.blend")

# 3. A small but realistic scene.
reset()
scene = bpy.context.scene
scene.name = "Main"
scene.frame_start, scene.frame_end = 1, 120
scene.render.resolution_x, scene.render.resolution_y = 1280, 720

bpy.ops.mesh.primitive_cube_add(location=(0, 0, 1))
cube = bpy.context.object
cube.name = "Hero"
cube.modifiers.new("Subdivision", "SUBSURF").levels = 2
cube.modifiers.new("Bevel", "BEVEL")

mat = new_material("RedPaint")
bsdf = mat.node_tree.nodes.get("Principled BSDF")
bsdf.inputs["Base Color"].default_value = (0.8, 0.05, 0.05, 1.0)
tex = mat.node_tree.nodes.new("ShaderNodeTexImage")
img = bpy.data.images.new("wood", 8, 8)
img.source = "FILE"
img.filepath = "//textures/wood.png"  # intentionally missing
tex.image = img
mat.node_tree.links.new(tex.outputs["Color"], bsdf.inputs["Roughness"])
cube.data.materials.append(mat)

cube.keyframe_insert("location", frame=1)
cube.location.z = 3
cube.keyframe_insert("location", frame=60)
cube.animation_data.action.name = "HeroAction"

props = bpy.data.collections.new("Props")
scene.collection.children.link(props)
bpy.ops.mesh.primitive_uv_sphere_add(location=(3, 0, 1))
sphere = bpy.context.object
sphere.name = "Ball"
move_to(sphere, props)
sphere.parent = cube
sphere.modifiers.new("Array", "ARRAY").count = 4

ng = bpy.data.node_groups.new("Scatter", "GeometryNodeTree")
ng.interface.new_socket(name="Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
ng.interface.new_socket(name="Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
gi = ng.nodes.new("NodeGroupInput")
go = ng.nodes.new("NodeGroupOutput")
dist = ng.nodes.new("GeometryNodeDistributePointsOnFaces")
ng.links.new(gi.outputs[0], dist.inputs["Mesh"])
ng.links.new(dist.outputs["Points"], go.inputs[0])
bpy.ops.mesh.primitive_plane_add(size=10)
ground = bpy.context.object
ground.name = "Ground"
ground.modifiers.new("GeoNodes", "NODES").node_group = ng

bpy.ops.object.camera_add(location=(7, -7, 5))
scene.camera = bpy.context.object
bpy.ops.object.light_add(type="SUN", location=(4, 4, 8))
bpy.context.object.data.energy = 3.0
bpy.ops.object.empty_add(location=(0, 0, 4))
bpy.context.object.name = "Target"

bpy.data.texts.new("rig_tools.py").write("import bpy\nprint('hello')\n")

lib_path = os.path.join(out, "lib.blend")
with bpy.data.libraries.load(lib_path, link=True) as (src, dst):
    dst.objects = ["Tree", "Boulder"]
    dst.collections = ["Forest"]
tree, boulder = dst.objects
forest = dst.collections[0]
scene.collection.objects.link(tree)
inst = bpy.data.objects.new("ForestInst", None)
inst.instance_type = "COLLECTION"
inst.instance_collection = forest
inst.location = (-6, 0, 0)
scene.collection.objects.link(inst)
scene.collection.objects.link(boulder)
boulder.override_hierarchy_create(scene, bpy.context.view_layer)
if boulder.name in scene.collection.objects:
    scene.collection.objects.unlink(boulder)

alt = bpy.data.scenes.new("Alt")
alt.frame_end = 48

save("scene.blend")

# 4. An edited version of the same scene, for diff tests.
cube.location.x = 2
cube.modifiers.remove(cube.modifiers["Bevel"])
cube.modifiers.new("Mirror", "MIRROR")
bsdf.inputs["Base Color"].default_value = (0.05, 0.2, 0.8, 1.0)
bpy.data.objects.remove(bpy.data.objects["Target"])
bpy.ops.mesh.primitive_torus_add(location=(-3, 0, 1))
bpy.context.object.name = "Donut"
scene.frame_end = 250
save("scene_v2.blend")

# 5. Less common data, every visibility flag, attribute types and so on.
reset()
scene = bpy.context.scene
scene.name = "Features"
scene.render.engine = "CYCLES"
scene.cycles.samples = 128
scene.unit_settings.scale_length = 0.01
world = bpy.data.worlds.new("Sky")
if world.node_tree is None:
    world.use_nodes = True
scene.world = world
world.node_tree.nodes["Background"].inputs["Color"].default_value = (0.1, 0.2, 0.3, 1.0)


def cube(name, **kw):
    bpy.ops.mesh.primitive_cube_add(**kw)
    ob = bpy.context.object
    ob.name = name
    return ob


cube("HiddenRender", location=(0, 3, 0)).hide_render = True
cube("HiddenViewport", location=(0, 6, 0)).hide_viewport = True
cube("Unselectable", location=(0, 9, 0)).hide_select = True
cube("EyeHidden", location=(0, 12, 0)).hide_set(True)

bpy.ops.object.empty_add(location=(5, 0, 0))
quat = bpy.context.object
quat.name = "Quat"
quat.rotation_mode = "QUATERNION"
quat.rotation_quaternion = (0.7071068, 0.7071068, 0, 0)
quat.scale = (-1, 2, 1)

bpy.ops.object.armature_add(location=(-5, 0, 0))
rig = bpy.context.object
rig.name = "Rig"
bpy.ops.object.mode_set(mode="EDIT")
eb = rig.data.edit_bones
b1 = eb[0]
b1.name = "Root"
b2 = eb.new("Spine")
b2.head, b2.tail, b2.parent = (0, 0, 1), (0, 0, 2), b1
b3 = eb.new("Head")
b3.head, b3.tail, b3.parent = (0, 0, 2), (0, 0, 2.5), b2
bpy.ops.object.mode_set(mode="OBJECT")
pb = rig.pose.bones["Spine"]
pb.rotation_mode = "XYZ"
pb.keyframe_insert("rotation_euler", frame=1)
pb.rotation_euler.x = 0.5
pb.keyframe_insert("rotation_euler", frame=24)
rig.pose.bones["Head"].keyframe_insert("location", frame=1)
rig.animation_data.action.name = "RigWave"

bpy.ops.object.text_add(location=(0, -4, 0))
label = bpy.context.object
label.name = "Label"
label.data.body = "Hello World"
label.data.extrude = 0.1

bpy.ops.curve.primitive_bezier_curve_add(location=(0, -8, 0))
path = bpy.context.object
path.name = "Path"
path.data.bevel_depth = 0.05

bpy.ops.object.camera_add(location=(10, -10, 10))
cam = bpy.context.object
cam.name = "OrthoCam"
cam.data.type = "ORTHO"
cam.data.ortho_scale = 6
cam.constraints.new("TRACK_TO").target = quat
scene.camera = cam

bpy.ops.object.light_add(type="SPOT", location=(3, 3, 3))
bpy.context.object.name = "Spot"
bpy.context.object.data.energy = 500
bpy.context.object.data.spot_size = 0.785398
bpy.ops.object.light_add(type="AREA", location=(-3, 3, 3))
bpy.context.object.name = "Area"
bpy.context.object.data.size = 2
bpy.context.object.data.color = (1.0, 0.5, 0.25)

bool_ob = cube("Bool", location=(8, 0, 0))
bool_ob.modifiers.new("Boolean", "BOOLEAN")  # no cutter object: broken on purpose
bool_ob.modifiers.new("Wireframe", "WIREFRAME").show_viewport = False

props = cube("Props", location=(8, 4, 0))
props["health"] = 100
props["speed"] = 2.5
props["tag"] = "enemy"
props["tint"] = [1.0, 0.5, 0.0]
props["flag"] = True
props["meta"] = {"level": 3}
me = props.data
me.uv_layers[0].name = "UVMain"
me.uv_layers.new(name="Lightmap")
me.color_attributes.new("Col", "BYTE_COLOR", "CORNER")
me.attributes.new("weight", "FLOAT", "POINT")
props.shape_key_add(name="Basis")
props.shape_key_add(name="Smile")
props.vertex_groups.new(name="Head")
props.vertex_groups.new(name="Body")

packed = bpy.data.images.new("PackedTex", 2, 2)
packed.source = "FILE"
packed.filepath = "//textures/packed.png"  # does not exist, but the pixels are packed
png = tiny_png()
packed.pack(data=png, data_len=len(png))
assert packed.packed_file is not None, "packing failed"
pmat = new_material("Packed")
ptex = pmat.node_tree.nodes.new("ShaderNodeTexImage")
ptex.image = packed
pmat.node_tree.links.new(ptex.outputs["Color"], pmat.node_tree.nodes["Principled BSDF"].inputs["Base Color"])
props.data.materials.append(pmat)
props.data.materials.append(None)  # an empty slot

spare = bpy.data.materials.new("Spare")
spare.use_fake_user = True

kit = bpy.data.collections.new("Kit")
scene.collection.children.link(kit)
kit.hide_render = True
bpy.ops.mesh.primitive_monkey_add(location=(0, 0, -5))
part = bpy.context.object
part.name = "KitPart"
move_to(part, kit)
bpy.ops.object.collection_instance_add(collection="Kit", location=(12, 0, 0))
bpy.context.object.name = "Inst"

ng = bpy.data.node_groups.new("Scale It", "GeometryNodeTree")
ng.interface.new_socket(name="Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
amount = ng.interface.new_socket(name="Amount", in_out="INPUT", socket_type="NodeSocketFloat")
amount.default_value = 1.0
ng.interface.new_socket(name="Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
gi = ng.nodes.new("NodeGroupInput")
go = ng.nodes.new("NodeGroupOutput")
tr = ng.nodes.new("GeometryNodeTransform")
ng.links.new(gi.outputs["Geometry"], tr.inputs["Geometry"])
ng.links.new(tr.outputs["Geometry"], go.inputs["Geometry"])
bpy.ops.mesh.primitive_plane_add(location=(0, 0, -10))
geo = bpy.context.object
geo.name = "Geo"
mod = geo.modifiers.new("GeometryNodes", "NODES")
mod.node_group = ng
if hasattr(mod, "properties") and hasattr(mod.properties, "inputs"):
    getattr(mod.properties.inputs, amount.identifier).value = 2.5  # Blender 5.3+
else:
    mod[amount.identifier] = 2.5

se = scene.sequence_editor_create()
strips = se.strips if hasattr(se, "strips") else se.sequences
strips.new_image(name="Shot", filepath="//footage/shot_0001.png", channel=2, frame_start=1)
try:
    fill = strips.new_effect(name="Fill", type="COLOR", channel=3, frame_start=1, length=10)
except TypeError:  # before Blender 5.0 effects took frame_end
    fill = strips.new_effect(name="Fill", type="COLOR", channel=3, frame_start=1, frame_end=11)
fill.mute = True

# Collections with view-layer flags.
for cname in ("Excluded", "EyeOff", "Disabled", "NoSelect"):
    c = bpy.data.collections.new(cname)
    scene.collection.children.link(c)
    c.objects.link(bpy.data.objects.new("In" + cname, None))
bpy.data.collections["Disabled"].hide_viewport = True
bpy.data.collections["NoSelect"].hide_select = True
bpy.data.collections["NoSelect"].color_tag = "COLOR_04"
layer = bpy.context.view_layer.layer_collection
layer.children["Excluded"].exclude = True
layer.children["EyeOff"].hide_viewport = True

# A constraint without a target, a disabled one and a driver.
bpy.ops.object.empty_add(location=(-8, 0, 0))
loose = bpy.context.object
loose.name = "Loose"
loose.constraints.new("COPY_LOCATION")
loose.constraints.new("LIMIT_ROTATION").enabled = False
drv = loose.driver_add("location", 2).driver
drv.expression = "frame / 10"

# Every attribute type, on different domains.
bpy.ops.mesh.primitive_plane_add(location=(-8, 4, 0))
attrs = bpy.context.object
attrs.name = "Attrs"
for aname, kind, domain in [
    ("a_bool", "BOOLEAN", "EDGE"),
    ("a_int8", "INT8", "POINT"),
    ("a_int16x2", "INT16_2D", "EDGE"),
    ("a_int", "INT", "FACE"),
    ("a_int32x2", "INT32_2D", "FACE"),
    ("a_float", "FLOAT", "CORNER"),
    ("a_float2", "FLOAT2", "CORNER"),
    ("a_vector", "FLOAT_VECTOR", "POINT"),
    ("a_float4", "FLOAT4", "POINT"),
    ("a_quat", "QUATERNION", "FACE"),
    ("a_matrix", "FLOAT4X4", "POINT"),
    ("a_string", "STRING", "POINT"),
]:
    attrs.data.attributes.new(aname, kind, domain)
attrs.data.color_attributes.new("Paint", "FLOAT_COLOR", "POINT")
bpy.context.view_layer.objects.active = attrs
bpy.ops.object.particle_system_add()
attrs.particle_systems[0].name = "Fuzz"

# Object types not covered above.
bpy.ops.object.speaker_add(location=(-12, 0, 0))
bpy.context.object.name = "Speaker"
bpy.ops.object.lightprobe_add(type="SPHERE", location=(-12, 4, 0))
bpy.context.object.name = "Probe"
bpy.ops.object.metaball_add(type="BALL", location=(-12, 8, 0))
bpy.context.object.name = "Blob"
bpy.ops.surface.primitive_nurbs_surface_sphere_add(location=(-12, 12, 0))
bpy.context.object.name = "Nurbs"
lattice = bpy.data.lattices.new("Cage")
lattice.points_u, lattice.points_v, lattice.points_w = 3, 3, 2
lat_ob = bpy.data.objects.new("Cage", lattice)
scene.collection.objects.link(lat_ob)
bpy.ops.object.empty_add(type="CUBE", location=(-16, 0, 0))
bpy.context.object.name = "Box"
bpy.context.object.empty_display_size = 0.5

hair = bpy.data.hair_curves.new("Fur")
hair.add_curves([4, 4, 4])
hair.attributes.new("stiffness", "FLOAT", "CURVE")
scene.collection.objects.link(bpy.data.objects.new("Fur", hair))
points = bpy.data.pointclouds.new("Dust")
for aname, kind in [("p_int8", "INT8"), ("p_float4", "FLOAT4"), ("p_quat", "QUATERNION"), ("p_bool", "BOOLEAN"),
                    ("p_color", "FLOAT_COLOR"), ("p_byte_color", "BYTE_COLOR"), ("p_int32x2", "INT32_2D")]:
    points.attributes.new(aname, kind, "POINT")
scene.collection.objects.link(bpy.data.objects.new("Dust", points))
gp = bpy.data.grease_pencils.new("Sketch")
gp.layers.new("Lines")
gp.layers.new("Fill")
scene.collection.objects.link(bpy.data.objects.new("Sketch", gp))
fog = bpy.data.volumes.new("Fog")
fog.filepath = "//cache/fog.vdb"  # missing on purpose
scene.collection.objects.link(bpy.data.objects.new("Fog", fog))

save("features.blend")

# 6. Node trees: shader features, geometry ops, world and compositor.
reset()
scene = bpy.context.scene
scene.name = "Nodes"
mat = new_material("Mixed")
nt = mat.node_tree
bsdf = nt.nodes["Principled BSDF"]
bsdf.inputs["Metallic"].default_value = 1.0
bsdf.inputs["Roughness"].default_value = 0.25
noise = nt.nodes.new("ShaderNodeTexNoise")
math = nt.nodes.new("ShaderNodeMath")
math.operation = "MULTIPLY"
math.use_clamp = True
math.inputs[1].default_value = 2.0
mix = nt.nodes.new("ShaderNodeMix")
mix.data_type = "RGBA"
mix.blend_type = "MULTIPLY"
vmath = nt.nodes.new("ShaderNodeVectorMath")
vmath.operation = "CROSS_PRODUCT"
mrange = nt.nodes.new("ShaderNodeMapRange")
mrange.interpolation_type = "STEPPED"
bump = nt.nodes.new("ShaderNodeBump")
bump.mute = True
reroute = nt.nodes.new("NodeReroute")
frame = nt.nodes.new("NodeFrame")
frame.label = "Wear"
nt.links.new(noise.outputs["Fac"], math.inputs[0])
nt.links.new(math.outputs[0], reroute.inputs[0])
nt.links.new(reroute.outputs[0], bsdf.inputs["Roughness"])
nt.links.new(noise.outputs["Color"], mix.inputs["A"])
nt.links.new(mix.outputs["Result"], bsdf.inputs["Base Color"])
nt.links.new(noise.outputs["Fac"], bump.inputs["Height"])
muted_link = nt.links.new(bump.outputs["Normal"], bsdf.inputs["Normal"])
muted_link.is_muted = True
nt.links.new(noise.outputs["Color"], vmath.inputs[0])
nt.links.new(noise.outputs["Fac"], mrange.inputs["Value"])

grp = bpy.data.node_groups.new("Grime", "ShaderNodeTree")
grp.interface.new_socket(name="Amount", in_out="INPUT", socket_type="NodeSocketFloat")
grp.interface.new_socket(name="Fac", in_out="OUTPUT", socket_type="NodeSocketFloat")
g_in = grp.nodes.new("NodeGroupInput")
g_out = grp.nodes.new("NodeGroupOutput")
g_math = grp.nodes.new("ShaderNodeMath")
g_math.operation = "POWER"
grp.links.new(g_in.outputs["Amount"], g_math.inputs[0])
grp.links.new(g_math.outputs[0], g_out.inputs["Fac"])
gnode = nt.nodes.new("ShaderNodeGroup")
gnode.node_tree = grp
gnode.inputs["Amount"].default_value = 0.3
nt.links.new(gnode.outputs["Fac"], bsdf.inputs["Coat Weight"])

glass = new_material("Glass")
gb = glass.node_tree.nodes["Principled BSDF"]
gb.inputs["Transmission Weight"].default_value = 1.0
gb.inputs["Roughness"].default_value = 0.0
glass.surface_render_method = "BLENDED"

bpy.ops.mesh.primitive_cube_add()
bpy.context.object.name = "Crate"
bpy.context.object.data.materials.append(mat)
bpy.context.object.data.materials.append(glass)

ops = bpy.data.node_groups.new("Ops", "GeometryNodeTree")
ops.interface.new_socket(name="Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
thr = ops.interface.new_socket(name="Threshold", in_out="INPUT", socket_type="NodeSocketFloat")
thr.default_value = 0.5
ops.interface.new_socket(name="Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
o_in = ops.nodes.new("NodeGroupInput")
o_out = ops.nodes.new("NodeGroupOutput")
pos = ops.nodes.new("GeometryNodeInputPosition")
sep = ops.nodes.new("ShaderNodeSeparateXYZ")
cmp = ops.nodes.new("FunctionNodeCompare")
cmp.data_type = "FLOAT"
cmp.operation = "GREATER_THAN"
bmath = ops.nodes.new("FunctionNodeBooleanMath")
bmath.operation = "XOR"
delete = ops.nodes.new("GeometryNodeDeleteGeometry")
setpos = ops.nodes.new("GeometryNodeSetPosition")
setpos.mute = True
store = ops.nodes.new("GeometryNodeStoreNamedAttribute")
store.data_type = "FLOAT_VECTOR"
store.domain = "FACE"
store.inputs["Name"].default_value = "rest"
ops.links.new(pos.outputs["Position"], sep.inputs[0])
ops.links.new(sep.outputs["Z"], cmp.inputs[0])
ops.links.new(o_in.outputs["Threshold"], cmp.inputs[1])
ops.links.new(cmp.outputs[0], bmath.inputs[0])
ops.links.new(bmath.outputs[0], delete.inputs["Selection"])
ops.links.new(o_in.outputs["Geometry"], delete.inputs["Geometry"])
ops.links.new(delete.outputs[0], setpos.inputs["Geometry"])
ops.links.new(setpos.outputs[0], store.inputs["Geometry"])
ops.links.new(store.outputs[0], o_out.inputs["Geometry"])
bpy.ops.mesh.primitive_grid_add(location=(4, 0, 0))
bpy.context.object.name = "Field"
bpy.context.object.modifiers.new("Ops", "NODES").node_group = ops

world = bpy.data.worlds.new("Studio")
if world.node_tree is None:
    world.use_nodes = True
scene.world = world
env = world.node_tree.nodes.new("ShaderNodeTexEnvironment")
hdri = bpy.data.images.new("studio.exr", 4, 4)
hdri.source = "FILE"
hdri.filepath = "//hdri/studio.exr"  # missing on purpose
env.image = hdri
world.node_tree.links.new(env.outputs["Color"], world.node_tree.nodes["Background"].inputs["Color"])
world.node_tree.nodes["Background"].inputs["Strength"].default_value = 2.0

comp = bpy.data.node_groups.new("Comp", "CompositorNodeTree")
comp.interface.new_socket(name="Image", in_out="OUTPUT", socket_type="NodeSocketColor")
rl = comp.nodes.new("CompositorNodeRLayers")
glare = comp.nodes.new("CompositorNodeGlare")
c_out = comp.nodes.new("NodeGroupOutput")
comp.links.new(rl.outputs["Image"], glare.inputs["Image"])
comp.links.new(glare.outputs["Image"], c_out.inputs["Image"])
scene.compositing_node_group = comp

save("nodes.blend")

# 7. The same features file, compressed the way Blender compresses.
bpy.ops.wm.open_mainfile(filepath=os.path.join(out, "features.blend"))
save("features_zstd.blend", compress=True)

print("FIXTURES_OK", out)
