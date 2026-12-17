//! Summaries of the files in `fixtures/` (written by Blender 5.3, see
//! `fixtures/make_fixtures.py`) and of the same data in other containers:
//! gzip, multi-frame zstd and the legacy pre-5.0 block layout.

use std::io::Write;
use std::path::{Path, PathBuf};

use blendpeek::file::BlendFile;
use blendpeek::model::{Builder, Summary};
use blendpeek::text::{render, TextOpts};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name)
}

fn open(name: &str) -> BlendFile {
    let f = BlendFile::open(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert!(f.warnings.is_empty(), "{name}: {:?}", f.warnings);
    f
}

fn summarize(f: &BlendFile) -> Summary {
    Builder::new(f, true).build()
}

fn text(s: &Summary) -> String {
    render(s, &TextOpts { full: false, max_objects: 100 })
}

/// Summary text without its first line (file name, size, compression).
fn body(s: &Summary) -> String {
    text(s).split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default()
}

fn assert_has(haystack: &str, needles: &[&str]) {
    for n in needles {
        assert!(haystack.contains(n), "missing {n:?} in:\n{haystack}");
    }
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixture(""))
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".blend"))
        .collect();
    names.sort();
    assert!(names.len() >= 7, "fixtures missing: {names:?}");
    names
}

#[test]
fn every_fixture_summarizes_cleanly() {
    for name in fixture_names() {
        let f = open(&name);
        let s = summarize(&f);
        let t = text(&s);
        assert!(t.starts_with(&format!("{name}: Blender 5.3")), "{t}");
        let full = render(&s, &TextOpts { full: true, max_objects: usize::MAX });
        assert!(full.len() >= t.len());
        let json = serde_json::to_string(&s).unwrap();
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back["file"]["blender"], "5.3");
        blendpeek::check::check(&s);
        assert!(blendpeek::diff::diff(&s, &s).is_empty(), "{name} differs from itself");
    }
}

#[test]
fn scene_fixture() {
    let s = summarize(&open("scene.blend"));
    assert_has(
        &text(&s),
        &[
            "contains: 2 scenes, 1 library, 10 objects, 2 collections, 4 meshes,",
            "scene Main (active): frames 1-120 @24fps, 1280x720, EEVEE 64 samples, camera Camera",
            "scene Alt: frames 1-48 @24fps, 1920x1080, EEVEE 64 samples, no camera",
            "    Hero: mesh Cube 8v 6f 12tris, size 2x2x2, at (0, 0, 3) | mods Subdivision(levels 2), Bevel(width 0.1, segments 1) | mats RedPaint | action HeroAction",
            "    Ground: mesh Plane 4v 1f 2tris, size 10x10x0 | mods GeoNodes(GeometryNodes, -> nodegroup:Scatter)",
            "    Tree: linked from lib.blend",
            "    ForestInst: empty instancing Forest, at (-6, 0, 0)",
            "    Boulder: mesh Cylinder from lib.blend (override of object:Boulder from lib.blend), at (-2, 0, 0)",
            "    Props/\n      Ball: mesh Sphere 482v 512f 960tris, size 2x2x2, at (3, 0, 1) | parent Hero | mods Array(count 4)",
            "  RedPaint: BsdfPrincipled{Roughness<-Image Texture.Color, Base Color=(0.8, 0.05, 0.05)}; images wood; 3 nodes <- Hero",
            "  Scatter (geometry): in [Geometry] out [Geometry]; nodes DistributePointsOnFaces <- object:Ground",
            "  wood: file //textures/wood.png MISSING <- material:RedPaint",
            "  lib.blend: //lib.blend -> collection:Forest, object:Boulder, object:Tree, mesh:Cylinder",
            "  HeroAction: location[0-2]; 6 keys on 3 curves, frames 1-60 <- object:Hero",
            "texts: rig_tools.py (3 lines)",
            "MISSING FILES (1):\n  image wood: //textures/wood.png",
        ],
    );
}

#[test]
fn features_fixture() {
    let s = summarize(&open("features.blend"));
    assert_has(
        &text(&s),
        &[
            "camera OrthoCam, world Sky, unit scale 0.01",
            "HiddenRender: mesh Cube 8v 6f 12tris, size 2x2x2, at (0, 3, 0) | hide_render",
            "HiddenViewport: mesh Cube.001 8v 6f 12tris, size 2x2x2, at (0, 6, 0) | hide_viewport",
            "EyeHidden: mesh Cube.003 8v 6f 12tris, size 2x2x2, at (0, 12, 0) | hidden",
            "Quat: empty, at (5, 0, 0), quat (0.707, 0.707, 0, 0), scale (-1, 2, 1)",
            "Rig: armature Armature 3 bones, at (-5, 0, 0) | action RigWave",
            "Label: text Text \"Hello World\" extrude 0.1",
            "OrthoCam: camera Camera ortho scale 6, at (10, -10, 10) | constraints Track To(-> object:Quat)",
            "Area: light area 10W color (1, 0.5, 0.25) size 2",
            "Bool: mesh Cube.004 8v 6f 12tris, size 2x2x2, at (8, 0, 0) | mods Boolean(difference), Wireframe(thickness 0.02, render only)",
            "uv UVMain+Lightmap colors Col attrs [weight (float point)] shapekeys Basis+Smile vgroups Head+Body",
            "mats Packed, (empty slot) | props health=100, speed=2.5, tag=\"enemy\", tint=[1, 0.5, 0], flag=true, meta={level=3}",
            "Geo: mesh Plane 4v 1f 2tris, size 2x2x0, at (0, 0, -10) | mods GeometryNodes(Amount=2.5, -> nodegroup:Scale It)",
            "Loose: empty, at (-8, 0, 0.1) | constraints Copy Location(NO TARGET), Limit Rotation(muted) | 1 driver",
            "a_bool (boolean edge), a_int8 (int8 point), a_int16x2 (int16_2d edge), a_int (int face), a_int32x2 (int32_2d face), a_float (float corner), a_vector (float_vector point), a_float4 (float4 point), a_quat (quaternion face), a_matrix (float4x4 point), a_string (string point)",
            "| mods ParticleSystem | particles Fuzz",
            "Blob: metaball Mball 1 element",
            "Cage: lattice 3x3x2 points",
            "Box: empty cube size 0.5",
            "Fur: hair 3 curves 12 points attrs [stiffness (float curve)]",
            "p_color (float_color point), p_byte_color (byte_color point)",
            "Sketch: greasepencil layers Lines+Fill",
            "Fog: volume //cache/fog.vdb",
            "Kit/ [hide_render]",
            "Excluded/ [exclude]",
            "EyeOff/ [hidden]",
            "Disabled/ [hide_viewport]",
            "NoSelect/ [hide_select]",
            "Shot: image ch2 frame 1 //footage/shot_0001.png",
            "Fill: color ch3 frames 1-10 (muted)",
            "Spare: (fake user) BsdfPrincipled; 2 nodes",
            "PackedTex: file //textures/packed.png (packed) <- material:Packed",
            "RigWave: pose.bones[Head].location, pose.bones[Spine].rotation_euler; 9 keys on 6 curves, frames 1-24 <- object:Rig",
            "MISSING FILES (2):\n  strip Features/Shot: //footage/shot_0001.png\n  volume Fog: //cache/fog.vdb",
        ],
    );
}

#[test]
fn nodes_fixture() {
    let s = summarize(&open("nodes.blend"));
    assert_has(
        &text(&s),
        &[
            "Field: mesh Grid 121v 100f 200tris, size 2x2x0, at (4, 0, 0) | mods Ops(GeometryNodes, -> nodegroup:Ops)",
            "  compositor: node group Comp",
            "  Glass: BsdfPrincipled{Roughness=0, Transmission Weight=1}; 2 nodes; blended <- Crate",
            "  Mixed: BsdfPrincipled{Roughness<-Math.Value, Base Color<-Mix.Result, Normal<-Bump.Normal (muted), Coat Weight<-Group.Fac, Metallic=1}; groups Grime; 1 muted; 9 nodes <- Crate",
            "  Comp (compositor): out [Image]; nodes RLayers[Nodes], Glare <- scene:Nodes",
            "  Grime (shader): in [Amount] out [Fac]; nodes Math(POWER) <- material:Mixed",
            "  Ops (geometry): in [Geometry, Threshold] out [Geometry]; nodes InputPosition, SeparateXYZ, Compare(FLOAT GREATER_THAN), BooleanMath(XOR), DeleteGeometry, SetPosition (muted), StoreNamedAttribute(FLOAT_VECTOR FACE) <- object:Field",
            "  Studio: strength 2 environment image studio.exr",
            "  studio.exr: file //hdri/studio.exr MISSING <- world:Studio",
        ],
    );
}

#[test]
fn diff_between_versions() {
    let a = summarize(&open("scene.blend"));
    let b = summarize(&open("scene_v2.blend"));
    let changes = blendpeek::diff::diff(&a, &b);
    let out = blendpeek::diff::render(&changes, &a, &b);
    assert_has(
        &out,
        &[
            "~ collection Main/Scene Collection: objects -Target +Donut",
            "~ material RedPaint: input Principled BSDF.Base Color (0.8, 0.05, 0.05) -> (0.05, 0.2, 0.8)",
            "+ object Donut: mesh Torus 576v 576f 1152tris, size 2.5x2.5x0.5, at (-3, 0, 1)",
            "~ object Hero: location (0, 0, 3) -> (2, 0, 3); modifiers -\"Bevel(width 0.1, segments 1)\" +\"Mirror(axis X)\"",
            "- object Target: empty, at (0, 0, 4)",
            "~ scene Main: frames 1-120 -> 1-250",
            "1 added, 1 removed, 4 changed",
        ],
    );
    assert_eq!(changes.len(), 6, "{out}");
}

#[test]
fn checks_find_planted_problems() {
    let s = summarize(&open("features.blend"));
    let issues = blendpeek::check::check(&s);
    let out = blendpeek::check::render(&issues, "features.blend");
    assert_has(
        &out,
        &[
            "error strip:Features/Shot: file not found: //footage/shot_0001.png",
            "error volume:Fog: file not found: //cache/fog.vdb",
            "warning object:Bool: modifier Boolean has no",
            "warning object:Loose: constraint Copy Location has no target",
            "warning object:Props: has an empty material slot",
            "warning object:Quat: negative scale (-1, 2, 1)",
            "note object:Bool: modifier Wireframe is render only",
            "note object:EyeHidden: hidden in the viewport but still renders",
        ],
    );
    let clean = blendpeek::check::check(&summarize(&open("default.blend")));
    assert!(clean.is_empty(), "{clean:?}");
}

#[test]
fn zstd_fixture_matches_uncompressed() {
    let raw = summarize(&open("features.blend"));
    let zst_file = open("features_zstd.blend");
    assert!(matches!(zst_file.compression, blendpeek::file::Compression::Zstd));
    let zst = summarize(&zst_file);
    // Blender on Windows rewrote the relative paths with backslashes when it
    // saved the compressed copy; everything else is the same.
    assert_eq!(body(&raw), body(&zst).replace('\\', "/"));
}

fn summary_of_bytes(bytes: Vec<u8>, name: &str) -> (BlendFile, Summary) {
    let len = bytes.len() as u64;
    let f = BlendFile::from_bytes(bytes, fixture(name), len).unwrap();
    assert!(f.warnings.is_empty(), "{:?}", f.warnings);
    let s = summarize(&f);
    (f, s)
}

#[test]
fn gzip_container() {
    let raw = std::fs::read(fixture("scene.blend")).unwrap();
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(&raw).unwrap();
    let (f, s) = summary_of_bytes(enc.finish().unwrap(), "scene.blend");
    assert!(matches!(f.compression, blendpeek::file::Compression::Gzip));
    assert_eq!(body(&s), body(&summarize(&open("scene.blend"))));
}

#[test]
fn multi_frame_zstd_with_skippable_frames() {
    use ruzstd::encoding::{compress_to_vec, CompressionLevel};
    let raw = std::fs::read(fixture("nodes.blend")).unwrap();
    let skippable = |n: usize| {
        let mut v = 0x184D2A5Eu32.to_le_bytes().to_vec();
        v.extend((n as u32).to_le_bytes());
        v.extend(std::iter::repeat_n(0xAB, n));
        v
    };
    // A skippable frame first, three data frames, then a seek table like Blender's.
    let mut packed = skippable(5);
    for chunk in raw.chunks(raw.len() / 3 + 1) {
        packed.extend(compress_to_vec(chunk, CompressionLevel::Fastest));
    }
    packed.extend(skippable(16));
    let (f, s) = summary_of_bytes(packed, "nodes.blend");
    assert!(matches!(f.compression, blendpeek::file::Compression::Zstd));
    assert_eq!(f.data, raw);
    assert_eq!(body(&s), body(&summarize(&open("nodes.blend"))));
}

/// Rewrites a Blender 5 file (17-byte header, LargeBHead8 blocks) in the
/// layout every earlier version used: a 12-byte header and SmallBHead8 blocks.
fn to_legacy_layout(data: &[u8], version: &str) -> Vec<u8> {
    assert_eq!(&data[..9], b"BLENDER17");
    let mut out = format!("BLENDER-v{version}").into_bytes();
    let mut pos = 17;
    loop {
        let h = &data[pos..pos + 32];
        let code = &h[0..4];
        let sdna = i32::from_le_bytes(h[4..8].try_into().unwrap());
        let old = u64::from_le_bytes(h[8..16].try_into().unwrap());
        let len = i64::from_le_bytes(h[16..24].try_into().unwrap()) as usize;
        let nr = i64::from_le_bytes(h[24..32].try_into().unwrap());
        out.extend(code);
        out.extend((len as i32).to_le_bytes());
        out.extend(old.to_le_bytes());
        out.extend(sdna.to_le_bytes());
        out.extend((nr as i32).to_le_bytes());
        out.extend(&data[pos + 32..pos + 32 + len]);
        pos += 32 + len;
        if code == b"ENDB" {
            return out;
        }
    }
}

#[test]
fn legacy_block_layout() {
    let modern = open("features.blend");
    let (f, s) = summary_of_bytes(to_legacy_layout(&modern.data, "503"), "features.blend");
    assert_eq!((f.header.format_version, f.header.ptr_size, f.header.version), (0, 8, 503));
    assert_eq!(body(&s), body(&summarize(&modern)));

    // As a 4.5 file: the same scene; add-on style property groups are dropped
    // because before 5.0 they shared the custom property storage.
    let (_, old) = summary_of_bytes(to_legacy_layout(&modern.data, "405"), "features.blend");
    let t = text(&old);
    assert_has(
        &t,
        &["features.blend: Blender 4.5", "props health=100, speed=2.5, tag=\"enemy\", tint=[1, 0.5, 0], flag=true\n"],
    );
    assert!(!t.contains("meta="), "{t}");
}

#[test]
fn fixtures_hold_no_private_paths() {
    // The fixture generator scrubs the author's home directory out of the
    // files (Blender stores recent folders and absolute paths in UI data).
    for name in fixture_names() {
        let f = open(&name);
        for needle in [&b"\\Users\\"[..], b"/Users/", b"/home/", b"AppData"] {
            assert!(
                !f.data.windows(needle.len()).any(|w| w == needle),
                "{name} contains {:?}",
                String::from_utf8_lossy(needle)
            );
        }
    }
}
