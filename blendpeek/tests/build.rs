//! `blendpeek build`. Parsing and refusals are tested everywhere; the tests that
//! make files need Blender and are skipped (with a note) where it isn't installed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use blendpeek::{build, scene};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn blendpeek(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_blendpeek")).args(args).current_dir(dir).output().expect("run blendpeek")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

/// A fresh folder for one test, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("blendpeek-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }

    fn write(&self, name: &str, s: &str) {
        std::fs::write(self.0.join(name), s).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn no_blender() -> bool {
    let missing = build::find_blender(None).is_err();
    if missing {
        eprintln!("skipped: Blender is not installed here");
    }
    missing
}

/// Builds `src` and returns the new file's summary.
fn built(d: &Dir, src: &str) -> String {
    d.write("s.txt", src);
    let out = blendpeek(&["build", "s.txt", "-o", "s.blend", "--force"], &d.0);
    assert!(out.status.success(), "{}{}", text(&out.stdout), text(&out.stderr));
    text(&blendpeek(&["s.blend"], &d.0).stdout)
}

#[test]
fn the_second_syntax_page_and_examples_parse() {
    scene::parse(build::MORE).unwrap_or_else(|e| panic!("the second syntax page: {e:?}"));
    let mut n = 0;
    for f in std::fs::read_dir(root().join("examples")).unwrap() {
        let p = f.unwrap().path();
        if p.extension().is_some_and(|e| e == "txt") {
            let src = std::fs::read_to_string(&p).unwrap();
            scene::parse(&src).unwrap_or_else(|e| panic!("{}: {e:?}", p.display()));
            n += 1;
        }
    }
    assert!(n >= 1);
}

#[test]
fn the_readme_shows_the_real_example() {
    let readme = std::fs::read_to_string(root().join("README.md")).unwrap().replace("\r\n", "\n");
    let example = std::fs::read_to_string(root().join("examples/table.txt")).unwrap().replace("\r\n", "\n");
    assert!(readme.contains(&format!("```text\n{example}```")), "README.md and examples/table.txt differ");
}

#[test]
fn problems_are_listed_and_nothing_is_written() {
    let d = Dir::new("problems");
    d.write("s.txt", "A: cub\nB: cube | mats Nope\n");
    let out = blendpeek(&["build", "s.txt", "-o", "s.blend"], &d.0);
    assert_eq!(out.status.code(), Some(2));
    let err = text(&out.stderr);
    assert!(err.starts_with("line 1: unknown kind 'cub'; did you mean 'cube'?"), "{err}");
    assert!(err.contains("\nline 2: material 'Nope': no such material\n"), "{err}");
    assert!(err.ends_with("blendpeek: 2 problems in s.txt; nothing was written\n"), "{err}");
    assert!(!d.0.join("s.blend").exists());
}

#[test]
fn long_problem_lists_are_cut() {
    let d = Dir::new("many");
    d.write("s.txt", &"A: cub\n".repeat(50));
    let err = text(&blendpeek(&["build", "s.txt", "-o", "s.blend"], &d.0).stderr);
    assert_eq!(err.lines().count(), 22, "{err}");
    assert!(err.contains("\n+30 more\n"));
}

#[test]
fn refuses_before_starting_blender() {
    let d = Dir::new("refuses");
    d.write("s.txt", "A: cube\n");
    d.write("old.blend", "precious");
    for (args, want) in [
        (&["build", "s.txt"][..], "nothing to write"),
        (&["build", "s.txt", "-o", "a.obj"], "use .blend, .glb or .gltf"),
        (&["build", "s.txt", "-o", "old.blend"], "already exists; add --force"),
        (&["build", "s.txt", "-o", "no/such/a.blend"], "no folder"),
        (&["build", "gone.txt", "-o", "a.blend"], "gone.txt"),
        (&["build", "s.txt", "--render", "a.jpg"], "use .png"),
        (&["build", "s.txt", "-o", "a.blend", "--blender", "nowhere"], "no Blender program at nowhere"),
    ] {
        let out = blendpeek(args, &d.0);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(text(&out.stderr).contains(want), "{args:?}: {}", text(&out.stderr));
    }
    assert_eq!(std::fs::read_to_string(d.0.join("old.blend")).unwrap(), "precious");
}

#[test]
fn scripts_need_no_blender() {
    use std::io::Write;
    let d = Dir::new("script");
    let mut c = Command::new(env!("CARGO_BIN_EXE_blendpeek"))
        .args(["build", "-", "--script", "a.py"])
        .current_dir(&d.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all("Café \"x\": cube".replace("\"x\"", "x").as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let py = std::fs::read_to_string(d.0.join("a.py")).unwrap();
    assert!(py.contains("run_in_open_blender(json.loads("));
}

#[test]
fn builds_the_example() {
    if no_blender() {
        return;
    }
    let d = Dir::new("example");
    let s = built(&d, &std::fs::read_to_string(root().join("examples/table.txt")).unwrap());
    for want in [
        "scene Breakfast (active):",
        "960x540, EEVEE 64 samples, camera Camera, world World",
        "Table: mesh 96v 98f 188tris, size 2x1x0.08, at (0, 0, 0.72) | mats Wood",
        "Leg .. Leg.003 (4 objects",
        "Stool .. Stool.005 (6 objects",
        // Resting on the table: its top is at 0.76.
        "Vase: mesh 1024v 964f 2044tris 3ngons, size 0.244x0.244x0.3, at (0.5, 0.1, 0.76) | mats 3366aa",
        "Candle .. Candle.002 (3 objects",
        "Pebble .. Pebble.059 (60 objects",
        "Moss: BsdfPrincipled{Base Color<-Ramp.Result, Roughness=0.9}; 4 nodes",
    ] {
        assert!(s.contains(want), "no {want:?} in\n{s}");
    }
    let out = blendpeek(&["check", "s.blend", "--strict"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stdout));
}

/// What `nodes` prints can be built again, and prints the same.
#[test]
fn node_text_goes_both_ways() {
    if no_blender() {
        return;
    }
    let d = Dir::new("nodes");
    let fixture = root().join("fixtures/nodes.blend");
    let print = |file: &str| -> String {
        let t = ["nodegroup:Grime", "nodegroup:Ops", "material:Glass", "material:Mixed"];
        t.iter().map(|t| text(&blendpeek(&["nodes", file, t], &d.0).stdout)).collect()
    };
    let before = print(fixture.to_str().unwrap());
    assert!(before.contains("Math(MULTIPLY clamp)") && before.contains("(muted)"), "{before}");
    built(&d, &before);
    let sorted = |s: &str| {
        let mut v: Vec<String> = s.lines().map(str::to_string).collect();
        v.sort();
        v
    };
    assert_eq!(sorted(&before), sorted(&print("s.blend")));
}

#[test]
fn node_types_and_modes_follow_the_links() {
    if no_blender() {
        return;
    }
    let d = Dir::new("types");
    let s = built(
        &d,
        "nodegroup G (geometry): in [Geometry, On=true] out [Geometry]\n  \
           Points: DistributePointsOnFaces | Mesh<-Group Input.Geometry, Distance Min=0.5, Density Max=8\n  \
           Size: RandomValue | Min=(0.1, 0.1, 0.1), Max=(0.3, 0.3, 0.6)\n  \
           Pick: RandomValue | Probability=0.5\n  \
           Box: MeshCube\n  \
           Inst: InstanceOnPoints | Points<-Points.Points, Instance<-Box.Mesh, Scale<-Size.Value, Selection<-Pick.Value\n  \
           Switch: Switch | Switch<-Group Input.On, True<-Inst.Instances\n\
         P: plane size 4 | mods GeometryNodes(G, On=true)\n",
    );
    assert!(s.contains("P: mesh 4v 1f 2tris, size 4x4x0 | mods GeometryNodes(-> nodegroup:G)"), "{s}");
    let n = text(&blendpeek(&["nodes", "s.blend", "nodegroup:G"], &d.0).stdout);
    assert!(n.contains("Distance Min=0.5, Density Max=8"), "{n}");
    assert!(n.contains("Group Output: GroupOutput (active) | Geometry<-Switch.Output"), "{n}");
}

#[test]
fn problems_only_blender_knows_have_lines_too() {
    if no_blender() {
        return;
    }
    let d = Dir::new("inblender");
    d.write(
        "s.txt",
        "A: cube | mods Bevl(width 1)\nB: cube | mods Bevel(widht 1)\nmaterial M:\n  P: BsdfPrincpled\n\
         C: camera | mods Bevel(width 1)\nmaterial I: image \"no.png\"\n",
    );
    let out = blendpeek(&["build", "s.txt", "-o", "s.blend"], &d.0);
    assert_eq!(out.status.code(), Some(2));
    let err = text(&out.stderr);
    for want in [
        "line 1: unknown modifier 'Bevl'; did you mean Bevel",
        "line 2: Bevel Modifier has no setting 'widht'; did you mean width",
        "line 4: unknown node type 'BsdfPrincpled'",
        "line 5: a camera can't have a Bevel modifier",
        "line 6: image file not found",
    ] {
        assert!(err.contains(want), "no {want:?} in\n{err}");
    }
    assert!(!d.0.join("s.blend").exists());
}

#[test]
fn animation_keys_are_counted_once() {
    if no_blender() {
        return;
    }
    let d = Dir::new("keys");
    let s = built(&d, "A: cube | keys at 1:(0,0,0) 30:(0,0,2) 60:(0,0,0), rot 1:0 60:360 linear loop\n");
    assert!(s.contains("location[0-2], rotation_euler[0-2]; 15 keys on 6 curves, frames 1-60 <- object:A"), "{s}");
    assert!(s.contains("frames 1-60 @24fps"), "{s}");
}

#[test]
fn rebuilding_keeps_the_old_file_as_a_backup() {
    if no_blender() {
        return;
    }
    let d = Dir::new("backup");
    std::fs::copy(root().join("docs/table.png"), d.0.join("pic.png")).unwrap();
    built(&d, "Old: cube\n");
    let s = built(&d, "New: plane | mats P\nmaterial P: image \"pic.png\"\n");
    assert!(s.contains("pic.png: file //pic.png <- material:P"), "{s}");
    std::fs::rename(d.0.join("s.blend1"), d.0.join("old.blend")).unwrap();
    let old = text(&blendpeek(&["ids", "old.blend", "-t", "object"], &d.0).stdout);
    assert_eq!(old, "objects (1): Old\n");
}

#[test]
fn builds_the_second_syntax_page() {
    if no_blender() {
        return;
    }
    let d = Dir::new("syntax");
    let s = built(&d, build::MORE);
    for want in ["Tree .. Tree.039 (40 objects", "Wall: mesh", "FanAction: location[0-2], rotation_euler[0-2]"] {
        assert!(s.contains(want), "no {want:?} in\n{s}");
    }
}

#[test]
fn color_ramps_and_options_written_as_inputs() {
    if no_blender() {
        return;
    }
    let d = Dir::new("ramp");
    built(
        &d,
        "material M:\n  \
           Pos: TexCoord\n  \
           Len: VectorMath | operation=LENGTH, Vector<-Pos.Object\n  \
           Ramp: ValToRGB(CONSTANT, stops 0:#000, 0.25:(1, 0.5, 0), 0.5:(0, 0, 1, 0.5)) | Fac<-Len.Value\n  \
           Skin: BsdfPrincipled | Base Color<-Ramp.Color\n",
    );
    let n = text(&blendpeek(&["nodes", "s.blend", "M"], &d.0).stdout);
    assert!(n.contains("Len: VectorMath(LENGTH) | Vector<-Pos.Object"), "{n}");
    assert!(n.contains("Ramp: ValToRGB(CONSTANT stops 0:(0, 0, 0) 0.25:(1, 0.5, 0) 0.5:(0, 0, 1, 0.5))"), "{n}");
}

#[test]
fn panels_with_a_switch_go_both_ways() {
    if no_blender() {
        return;
    }
    let d = Dir::new("panel");
    let iface = "in [Geometry:Geometry, Merge{toggle:Bool=true, Distance:Float=0.1}] out [Geometry:Geometry]";
    built(
        &d,
        &format!(
            "nodegroup G (geometry): {iface}\n  Weld: MergeByDistance | Geometry<-Group Input.Geometry, \
             Distance<-Group Input.Distance, Selection<-Group Input.Merge\n"
        ),
    );
    let n = text(&blendpeek(&["nodes", "s.blend", "nodegroup:G"], &d.0).stdout);
    assert!(n.contains(&format!("interface: {iface}")), "{n}");
    assert!(n.contains("Selection<-Group Input.Merge"), "{n}");
}

#[test]
fn a_light_inside_something_glowing_gets_out() {
    if no_blender() {
        return;
    }
    let d = Dir::new("glow");
    built(
        &d,
        "material G: emission #fff 3\nFlame: cone | mats G\nSame: copy Flame, at (3, 0, 0)\n\
         Solid: cone | mats G | set visible_shadow=true\nPlain: cone | mats #f00\nBoth: cone | mats G, #f00\n",
    );
    let shadow = |name: &str| {
        let out = text(&blendpeek(&["show", "s.blend", &format!("object:{name}")], &d.0).stdout);
        let l = out.lines().find(|l| l.trim().starts_with("restrictflag")).unwrap_or("").trim().to_string();
        l
    };
    assert_eq!(shadow("Flame"), shadow("Same"));
    assert_ne!(shadow("Flame"), shadow("Plain"));
    assert_eq!(shadow("Solid"), shadow("Plain"));
    assert_eq!(shadow("Both"), shadow("Plain"));
}

#[test]
fn texts_copies_and_render_options() {
    if no_blender() {
        return;
    }
    let d = Dir::new("misc");
    let s = built(
        &d,
        "T: text \"Hi\" size 2 extrude 0.1\nA: cube | mats #f00\nB: copy A, at (3, 0, 0) | mats #0f0\n\
         Cam: camera, at (0, -9, 1), aim A | set lens=80\n",
    );
    for want in [
        "T: text \"Hi\" size 2 extrude 0.1",
        "A: mesh 8v 6f 12tris, size 2x2x2 | mats f00",
        "| mats 0f0",
        "camera 80mm",
    ] {
        assert!(s.contains(want), "no {want:?} in\n{s}");
    }
    let cam = |c: &str| {
        blendpeek(
            &[
                "build",
                "s.txt",
                "--render",
                "a.png",
                "--render-size",
                "64x36",
                "--render-frame",
                "9",
                "--render-camera",
                c,
            ],
            &d.0,
        )
    };
    assert!(text(&cam("Nope").stderr).contains("no camera 'Nope' in s.txt; it has Cam"));
    let out = cam("Cam");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let png = std::fs::read(d.0.join("a.png")).unwrap();
    let path: &[u8] = b"blendpeek-test-misc";
    assert!(!png.windows(path.len()).any(|w| w == path), "the picture names the folder it was made in");
}

/// Every option of a node survives: printed if it isn't the default, and read back.
#[test]
fn node_options_go_both_ways() {
    if no_blender() {
        return;
    }
    let d = Dir::new("options");
    let lines = [
        "Wave: TexWave(RINGS rings_direction=Z SAW)",
        "Bands: TexWave(DIAGONAL)",
        "Noise: TexNoise(4D RIDGED_MULTIFRACTAL normalize=false)",
        "Range: MapRange(STEPPED clamp=false)",
        "Sky: TexVoronoi(MANHATTAN F2)",
        "Grad: TexGradient(SPHERICAL)",
        "Bsdf: BsdfPrincipled(",
    ];
    let src: Vec<String> = lines[..6].iter().map(|l| format!("  {l}\n")).collect();
    built(&d, &format!("material M:\n{}  Skin: BsdfPrincipled\n", src.concat()));
    let n = text(&blendpeek(&["nodes", "s.blend", "M"], &d.0).stdout);
    for l in &lines[..6] {
        assert!(n.contains(l), "no {l:?} in\n{n}");
    }
    assert!(!n.contains(lines[6]), "a new node prints no options: {n}");
}

#[test]
fn one_word_makes_a_real_material() {
    if no_blender() {
        return;
    }
    let d = Dir::new("ready");
    let words = ["wood", "fabric", "linen", "leather", "plaster", "concrete", "marble", "stone", "leaf", "brushed"];
    let mut src =
        String::from("material Oak: wood 2 #b98a56 rough .3 coat .2\nOaks x3: cube .1x1x.02 step .11 0 0 Oak\n");
    for (i, w) in words.iter().enumerate() {
        src += &format!("P{i}: cube .5 at {i} 2 0 {w}\n");
    }
    src += "Red: sphere r.3 at 0 4 0 #c22 leather rough .2\nPipe: tube 0,0,0 0,0,1 r.1 at 2 4 0 wood #765\n";
    let s = built(&d, &src);
    assert!(s.contains("Oak: wood{Color=(0.485, 0.254, 0.093), Coat Weight=0.2}"), "{s}");
    for w in words {
        assert!(s.contains(&format!("  {w}: {w}{{Color=")), "{w}: {s}");
    }
    assert!(s.contains("leather{Color=(0.604, 0.016, 0.016)"), "{s}");
    assert!(!s.contains("attrs"), "{s}");
    // Another color later keeps the texture.
    let out = blendpeek(&["edit", "s.blend", "material Oak: #333 rough .6"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let s = text(&blendpeek(&["s.blend"], &d.0).stdout);
    assert!(s.contains("Oak: wood{Color=(0.033, 0.033, 0.033), Roughness=0.6, Coat Weight=0.2}"), "{s}");
    // glTF has no nodes; there it is the plain color.
    d.write("t.txt", "Box: cube 1 wood #b98a56 rough .4\nCup: sphere r.2 at 2 0 0 glass #c73");
    let out = blendpeek(&["build", "t.txt", "-o", "t.glb"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let glb = std::fs::read(d.0.join("t.glb")).unwrap();
    let json = String::from_utf8_lossy(&glb);
    assert!(json.contains("\"baseColorFactor\":[0.485"), "{}", &json[..2000.min(json.len())]);
    assert!(json.contains("KHR_materials_transmission"));
}

#[test]
fn light_and_glass_behave_like_real_ones() {
    if no_blender() {
        return;
    }
    let d = Dir::new("light");
    let s = built(
        &d,
        "scene cycles 32 samples\nworld image sunset .4 rot 90\nLamp: light point 40 at 0 0 2\n\
         Pane: cube 1x.01x1 glass\nDrink: cylinder r.1 h.2 at 2 0 0 glass 1.36 #d07a1c\nCup: sphere r.1 at 3 0 0 \"Ice\"\n\
         material Ice: glass 1.31 rough .05",
    );
    assert!(s.contains("strength 0.4") && s.contains("sunset.exr"), "{s}");
    assert!(s.contains("IOR=1.36") && s.contains("IOR=1.31") && s.contains("Roughness=0.05"), "{s}");
    assert!(s.contains("mixed with BsdfTransparent"), "{s}");
    let world = || text(&blendpeek(&["nodes", "s.blend", "world:World"], &d.0).stdout);
    let w = world();
    assert!(w.contains("Rotation=(0, 0, 1.571)") || w.contains("90"), "{w}");
    // Blender's own light images go into the file, so that it can be moved to another computer.
    assert!(s.contains("sunset.exr: file //sunset.exr (packed)") && !s.contains("MISSING"), "{s}");
    // Another image takes the place of the first, with its turn, and nothing of the first stays.
    let out = blendpeek(&["edit", "s.blend", "world image night .7"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(world(), w.replace("sunset", "night").replace("Strength=0.4", "Strength=0.7"));
    let now = text(&blendpeek(&["s.blend"], &d.0).stdout);
    assert!(now.contains("images (1):") && now.contains("night.exr (packed)"), "{now}");
    let out = blendpeek(&["edit", "s.blend", "world rot 45"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(world().lines().count(), w.lines().count(), "{}", world());
    // A drink has its color in depth: what is 20 cm thick lets through the color that was given.
    let deep = |color: &str| {
        let src = format!(
            "material Rum: glass 1.36 {color}\nscene cycles\nDrink: cube .2 Rum\nPane: cube 1x.01x1 at 2 0 0 glass"
        );
        let s = built(&d, &src);
        let s = s.lines().find(|l| l.starts_with("  Rum:")).unwrap().to_string();
        assert!(s.contains("Base Color=(1, 1, 1)") && s.contains("volume VolumeAbsorption{Color=("), "{s}");
        s
    };
    let first = deep("#d07a1c");
    assert!(!text(&blendpeek(&["nodes", "s.blend", "material:clear glass"], &d.0).stdout).contains("VolumeAbsorption"));
    let out = blendpeek(&["edit", "s.blend", "material Rum: #c22"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let now = text(&blendpeek(&["s.blend"], &d.0).stdout);
    let second = deep("#c22");
    assert_ne!(first, second);
    assert!(now.contains(&second), "{now}");
}

#[test]
fn cushions_and_leaves() {
    if no_blender() {
        return;
    }
    let d = Dir::new("cushion");
    d.write(
        "s.txt",
        "Pillow: cube .5x.02x.5 at 0 0 .25 | puff .07\nSeat: cube .8x.6x.16 at 2 0 0 | bevel .03 seg 4 | puff .03\n\
         Leaf: leaf .3x.1 at 4 0 0",
    );
    let out = blendpeek(&["build", "s.txt", "-o", "s.blend"], &d.0);
    let s = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    // The corners of a pillow stay where they were, its sides swell by 7 cm each.
    assert!(s.contains("Pillow: x -0.25..0.25, y -0.08..0.08, z 0..0.5; closed, 1 piece"), "{s}");
    assert!(s.contains("z -0.11..0.11; closed, 1 piece"), "{s}");
    // It points along +X from its stem, as wide as asked for.
    assert!(s.contains("Leaf: x 4..4.2") && s.contains("y -0.05..0.05"), "{s}");
    let bad = blendpeek(&["build", "B: cube 1 | puff .1 soft", "-o", "b.blend"], &d.0);
    assert!(text(&bad.stderr).contains("puff can't use 'soft'"), "{}", text(&bad.stderr));
    let round = blendpeek(&["build", "B: sphere r1 | puff .1", "-o", "b.blend"], &d.0);
    assert!(text(&round.stderr).contains("needs a flat side"), "{}", text(&round.stderr));
    // Only the ends of a cylinder are flat sides, not the strips around it.
    let stool = blendpeek(&["build", "B: cylinder r.3 h.4 | puff .05", "-o", "b.blend"], &d.0);
    assert!(text(&stool.stdout).contains("z -0.25..0.25; closed, 1 piece"), "{}", text(&stool.stdout));
}
