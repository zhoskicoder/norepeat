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
fn the_other_syntax_pages_and_examples_parse() {
    scene::parse(build::MORE).unwrap_or_else(|e| panic!("the second syntax page: {e:?}"));
    scene::parse(build::PHOTO).unwrap_or_else(|e| panic!("the page about photos: {e:?}"));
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
fn builds_the_page_about_photos() {
    if no_blender() {
        return;
    }
    let d = Dir::new("photo-page");
    let s = built(&d, build::PHOTO);
    for want in ["Coffee: mesh", "Books.002: mesh", "mats walnut", "mats porcelain"] {
        assert!(s.contains(want), "no {want:?} in\n{s}");
    }
    // The words that this page has only in its notes.
    let src = "scene cycles 8 samples lens .5 exposure auto -.7 look \"High Contrast\" caustics white 6000\n\
               world image interior .3 seen 4\n\
               Key: light area 20 size .6 spread 60 at -.6 -.2 .7 aim 0 0 .05\n\
               Sun: light sun 3 size 5\n\
               Far x30: sphere r.02 scatter view 2..5 scale .4..1.6 glow #ffa04a 2..9\n\
               Jar: cylinder r.035 h.09 at 0 0 .045 #fff glass 1.5 rough 0 | shell .002 open top | flute 32 .001 from .004 to .047\n  \
                 Drink: fill .05 #d8741a glass 1.36 rough 0\n\
               Ice: cube .03 at 0 0 .04 rot 14 -9 28 glass 1.31 rough .02 | bevel .005 seg 4 | noise .0007 size .012\n\
               Label: cube .07x.0004x.035 at 0 -.035 .04 paper | wrap .035\n\
               Word: text \"JAM\" size .014 extrude .0002 at 0 -.0354 .04 rot x 90 #711 | wrap .0354\n\
               Cam: camera 85 blades 7 shift 0 .1 at 0 -.75 .25 aim Jar dof Jar 2\n\
               Near: camera 85 at 0 -.75 .25 aim Jar dof .7 2.8";
    let s = built(&d, src);
    for want in ["Far .. Far.029 (30 objects", "Room for Ice", "shift 0 0.1", "blades 7", "spread 60", "dof 0.7m 2.8"] {
        assert!(s.contains(want), "no {want:?} in\n{s}");
    }
    let said = text(&blendpeek(&["build", src, "-o", "s.blend", "-f"], &d.0).stdout);
    assert!(said.contains(" fits its light, -0.7 is yours"), "{said}");
}

#[test]
fn a_drink_takes_the_shape_of_its_glass() {
    if no_blender() {
        return;
    }
    let d = Dir::new("fill");
    let glass = "Glass: cylinder r.4 h1 at 0 0 .5 sides 64 | shell .02 open top";
    let made = |src: &str| {
        let out = blendpeek(&["build", src, "-o", "s.blend", "-f"], &d.0);
        assert!(out.status.success(), "{src}: {}", text(&out.stderr));
        text(&out.stdout)
    };
    let line = |s: &str, name: &str| s.lines().find(|l| l.contains(&format!("{name}: "))).unwrap().to_string();
    // Indented under the glass or with its name, before it or after it.
    let first = made(&format!("{glass}\n  Juice: fill .5 juice"));
    assert_eq!(first, made(&format!("{glass}\nJuice: fill Glass .5 juice")));
    assert!(made(&format!("Juice: fill Glass h.5 juice\n{glass}")).contains(&line(&first, "Juice")));
    let (a, b) = span(&line(&first, "Juice"), "x");
    assert!(a < -0.38 && a > -0.385 && b == -a, "a little into the wall, not through it: {first}");
    let (a, b) = span(&line(&first, "Juice"), "z");
    assert!((0.018..0.02).contains(&a) && (0.521..0.523).contains(&b), "higher only at the wall: {first}");
    // Soil is flat, and without a material it is water.
    assert!(line(&made(&format!("{glass}\n  Soil: fill .5 soil")), "Soil").contains("z 0.019..0.52"));
    // A pond is dark, but not the water in a glass.
    for water in ["", " water"] {
        made(&format!("{glass}\n  Water: fill .5{water}"));
        assert!(text(&blendpeek(&["s.blend"], &d.0).stdout).contains("mats clear water"));
    }
    // A drink has its color through so many meters: the loss of whisky is the same in every glass. Ice floats in it.
    for size in ["", ".2"] {
        let small = if size.is_empty() { "" } else { " | scale .2" };
        let said = made(&format!(
            "scene cycles\n{glass}{small}\n  Rye: fill .05 whisky\nCube: ice .03 at 0 0 .05 rot 20 0 9\nFlat: ice .05x.04x.03 at 3 0 0"
        ));
        assert!(line(&said, "Flat").contains("x 2.975..3.025, y -0.02..0.02, z -0.015..0.015"), "{said}");
        let s = text(&blendpeek(&["nodes", "s.blend", "whisky"], &d.0).stdout);
        assert!(s.contains("IOR=1.36") && s.contains("VolumeAbsorption") && s.contains("Density=84"), "{s}");
    }
    // Every copy of the glass is filled, and one that is in a file, whatever its scale.
    assert!(made(&format!("{}\n  Juice: fill .5", glass.replace(':', " x4:").replace(" |", " ring 2 |")))
        .contains("Juice .. Juice.003"));
    made(glass);
    blendpeek(&["edit", "s.blend", "Glass: scale 2"], &d.0);
    let out = text(&blendpeek(&["edit", "s.blend", "Juice: fill Glass .5"], &d.0).stdout);
    let ((left, right), (a, b)) = (span(&line(&out, "Juice"), "x"), span(&line(&out, "Juice"), "z"));
    assert!((-0.763..-0.761).contains(&left) && right == -left, "{out}");
    assert!((-0.465..-0.46).contains(&a) && (0.04..0.043).contains(&b), "{out}");
    for (src, want) in [
        ("Juice: fill .08 juice", "line 1: fill goes under what it is in"),
        ("A: cube\nJuice: fill B .08 juice", "line 2: no 'B' to fill"),
        ("A: cube\n  Juice: fill juice", "line 2: fill needs how deep it is"),
        ("A: cube\n  Juice: fill .1 juice", "line 2: 'A' has no hollow that is open at the top"),
        ("A: cube .1 | shell .01 open top\n  Juice: fill .2", "line 2: 'A' is only 0.09 deep inside"),
        ("A: cube .1 | shell .01 open top bottom\n  Juice: fill .02", "line 2: 'A' has no hollow"),
        ("A: cube .1 | shell .01 open top | fill .02", "what fills it goes on a line of its own"),
    ] {
        let out = blendpeek(&["build", src, "-o", "no.blend"], &d.0);
        assert!(text(&out.stderr).contains(want), "{src}: {}", text(&out.stderr));
    }
}

#[test]
fn a_file_is_rendered_as_it_is() {
    if no_blender() {
        return;
    }
    let d = Dir::new("render");
    built(&d, "scene cycles 1 samples 64x32\nA: cube\nlight sun 3\nNear: camera 35 at 3 -3 2 aim A\nFar: camera 35 at 9 -9 6 aim A");
    let before = std::fs::read(d.0.join("s.blend")).unwrap();
    let size = |name: &str| {
        let b = std::fs::read(d.0.join(name)).unwrap();
        [16, 20].map(|i| u32::from_be_bytes(b[i..i + 4].try_into().unwrap()))
    };
    let out = blendpeek(&["render", "s.blend", "a.png"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(size("a.png"), [64, 32]);
    let out = blendpeek(&["render", "s.blend", "b.png", "40x40", "--camera", "Far"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(size("b.png"), [40, 40]);
    assert!(std::fs::read(d.0.join("s.blend")).unwrap() == before, "the file stays as it is");
    let out = blendpeek(&["render", "s.blend", "c.png", "--camera", "Fra"], &d.0);
    assert!(
        !out.status.success() && text(&out.stderr).contains("no camera 'Fra' in s.blend; it has Far, Near"),
        "{}",
        text(&out.stderr)
    );
    assert!(!d.0.join("c.png").exists());
}

#[test]
fn an_edit_changes_single_nodes() {
    if no_blender() {
        return;
    }
    let d = Dir::new("single-nodes");
    built(
        &d,
        "A: cube Rust\nmaterial Rust:\n  Noise: TexNoise | Scale=8, Detail=3\n  \
           Tint: Mix(RGBA) | Factor<-Noise.Factor, A=#331100, B=#aa5522\n  \
           Skin: BsdfPrincipled | Base Color<-Tint.Result, Roughness=.7",
    );
    let nodes = || text(&blendpeek(&["nodes", "s.blend", "material:Rust"], &d.0).stdout);
    let before = nodes();
    assert_eq!(text(&blendpeek(&["nodes", "s.blend", "Ru*"], &d.0).stdout), before, "a pattern finds it too");
    let none = blendpeek(&["nodes", "s.blend", "wood*"], &d.0);
    assert!(!none.status.success() && text(&none.stderr).contains("wood*"), "{}", text(&none.stderr));
    let out = blendpeek(&["edit", "s.blend", "material Rust:\n  Noise: | Scale=12"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(nodes(), before.replace("Scale=8", "Scale=12"));
    let out =
        blendpeek(&["edit", "s.blend", "material Rust:\n  Noise: TexVoronoi | Scale=4\n  Noice: | Scale=3"], &d.0);
    assert!(text(&out.stderr).contains("no node 'Noice' in this tree"), "{}", text(&out.stderr));
    assert_eq!(nodes(), before.replace("Scale=8", "Scale=12"), "nothing is changed when something is wrong");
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

/// The numbers behind `axis` in a line of the report, like `x -1..1, y 0..2, z -0.5..0`.
fn span(line: &str, axis: &str) -> (f64, f64) {
    let at = line.find(&format!("{axis} ")).unwrap_or_else(|| panic!("no {axis} in {line}")) + axis.len() + 1;
    let word = line[at..].split([',', ';', ' ']).next().unwrap();
    let (a, b) = word.split_once("..").unwrap();
    (a.parse().unwrap(), b.parse().unwrap())
}

#[test]
fn a_camera_behind_a_wall_is_noticed() {
    if no_blender() {
        return;
    }
    let d = Dir::new("behind");
    let room = "Room: room 4x4x2.6\nBox: cube .5 at 0 1 .25\n";
    for (cam, says) in [
        ("Cam: camera 28 at 0 -2.6 1.2 aim Box", true),
        ("Cam: camera 28 at 0 -1.8 1.2 aim 0 1 .4", false),
        ("Cam: camera 28 at 0 -.2 .4 aim Box", false), // close to what it is about
    ] {
        let out = blendpeek(&["build", &format!("{room}{cam}"), "-o", "c.blend", "-f"], &d.0);
        let said = text(&out.stdout) + &text(&out.stderr);
        assert!(out.status.success(), "{said}");
        assert_eq!(said.contains("sees nothing but Room"), says, "{cam}: {said}");
    }
}

#[test]
fn plants_have_their_height_and_leaves() {
    if no_blender() {
        return;
    }
    let d = Dir::new("plants");
    let src = "Pot: plant h1\nTwig: branch h.5 at 2 0 0\nOak: tree h3 at 5 0 0 leaves 500\n\
               Cushion: pillow .5x.5x.16 at 8 0 .08 linen\nFew: plant h1 at 10 0 0 leaves 12\n\
               Bush: bush h1.2 at 12 0 0\nHedge: bush .6x1.5x1.1 at 15 0 0\n\
               Shrub: bush 1.2x1.1x.8 at 18 0 0\nBare: bush h.3 at 20 0 0 leaves 5\n\
               Stone: rock 1x.7x.5 at 22 0 0\nPebble: rock .1 at 24 0 0\nBoulder: boulder r.5 at 26 0 0 granite\n\
               Cliff: rock h3.1 at 30 0 0 | cut cube 9x9x1 at 30 0 -1.5";
    let out = blendpeek(&["build", src, "-o", "s.blend"], &d.0);
    let s = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let sizes = [
        ("Pot", 0.0, 1.0_f64),
        ("Twig", 2.0, 0.5),
        ("Oak", 5.0, 3.0),
        ("Cushion", 8.0, 0.16),
        ("Bush", 12.0, 1.2),
        ("Hedge", 15.0, 1.1),
    ];
    for (name, x, high) in sizes {
        let line = s.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no {name} in\n{s}"));
        let (low, top) = span(line, "z");
        assert!(low.abs() < 0.03 * high.max(1.0) && (top / high - 1.0).abs() < 0.15, "{line}");
        let (a, b) = span(line, "x");
        assert!(a < x && x < b && b - a < 1.5 * high.max(0.4), "{line}");
    }
    let line = |name: &str| s.lines().find(|l| l.starts_with(name)).unwrap();
    for (axis, long) in [("x", 1.2), ("y", 1.1), ("z", 0.8)] {
        let (a, b) = span(line("Shrub"), axis);
        assert!((b - a - long).abs() < 0.08, "as large as was asked for: {}", line("Shrub"));
    }
    let (a, b) = span(line("Bare"), "y");
    assert!(b - a < 0.4, "{}", line("Bare"));
    // House plants with names, each with its own materials.
    let named = "Fig: plant fig h1.6\nMon: plant monstera h1 at 3 0 0\nPalm: plant palm h1.5 at 6 0 0 leaves 9\n\
               Snake: plant sansevieria h.7 at 9 0 0\nOlive: plant olive h1.4 at 12 0 0 #889977\n\
               Rug: plane 2x1 at 0 3 0 wool #eee diamonds #222 .3 | pile .02\nBall: sphere r.1 at 2 3 .1 #eee stripes\n\
               Tile: cube 1x1x.1 at 4 3 0 marble checks .25 #222\nCloth: pillow .4x.4x.1 at 6 3 .1 cotton gingham #c33\n\
               Wall: cube 2x.1x2 at 8 3 1 plaster zigzag\nMug: cylinder r.1 h.2 at 10 3 .1 steel dots\n\
               Kilt: plane 1x1 at 12 3 0 wool #a22 plaid #123 .2\nSpot: light spot 100 angle 40 at 0 0 5";
    let house = blendpeek(&["build", named, "-o", "h.blend"], &d.0);
    let said = text(&house.stdout);
    assert!(house.status.success() && !said.contains("note"), "{said}{}", text(&house.stderr));
    for (name, high) in [("Fig", 1.6), ("Mon", 1.0), ("Palm", 1.5), ("Snake", 0.7), ("Olive", 1.4)] {
        let line = said.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no {name} in\n{said}"));
        let (low, top) = span(line, "z");
        assert!(low > -0.2 * high && (top - high).abs() < 0.01, "{line}");
    }
    let file = text(&blendpeek(&["h.blend"], &d.0).stdout);
    for part in ["mats leaf #48673f, leaf #c3b765", "fabric diamonds{", "marble checks{", "linen gingham{", "stripes{"]
    {
        assert!(file.contains(part), "no {part} in\n{file}");
    }
    // A rock is exactly as large as the text says, and what it leaves out fits the rest.
    let rocks = [
        ("Stone", [1.0, 0.7, 0.5]),
        ("Pebble", [0.1, 0.08, 0.062]),
        ("Boulder", [1.0, 0.8, 0.62]),
        ("Cliff", [5.0, 4.0, 2.55]),
    ];
    for (name, size) in rocks {
        for (axis, long) in ["x", "y", "z"].into_iter().zip(size) {
            let (a, b) = span(line(name), axis);
            assert!((b - a - long).abs() < 0.003, "{axis} of {}", line(name));
        }
    }
    assert!(line("Cliff").ends_with("closed, 1 piece"), "{}", line("Cliff"));
    // The same text gives the same plants.
    let again = blendpeek(&["build", src, "-o", "s.blend", "-f"], &d.0);
    assert_eq!(text(&again.stdout), s);
    let file = text(&blendpeek(&["s.blend"], &d.0).stdout);
    assert!(file.contains("mats leaf, bark") && file.contains("mats linen"), "{file}");
    // Boards of one floor can be of several woods.
    let out = blendpeek(&["build", "Floor: planks 3x2 wide .2 oak/walnut/pine", "-o", "f.blend"], &d.0);
    assert!(out.status.success() && !text(&out.stdout).contains("note"), "{}", text(&out.stdout));
    let used = "print(sorted({f.material_index for f in D.objects['Floor'].data.polygons}))";
    let said = text(&blendpeek(&["run", "f.blend", used], &d.0).stdout);
    assert!(said.starts_with("[0, 1, 2]"), "{said}");
}

#[test]
fn area_lights_are_brightest_in_their_middle() {
    if no_blender() {
        return;
    }
    let d = Dir::new("softbox");
    built(&d, "Key: light area 100 size 2 at 0 0 3\nBulb: light point 10 at 2 0 3\nFloor: plane 5x5");
    let nodes = |name: &str| text(&blendpeek(&["nodes", "s.blend", name], &d.0).stdout);
    assert!(nodes("light:Key").contains("Softbox: MapRange(SMOOTHSTEP)"), "{}", nodes("light:Key"));
    assert!(!nodes("light:Bulb").contains("Softbox"), "{}", nodes("light:Bulb"));
    let before = nodes("light:Key");
    let out = blendpeek(&["edit", "s.blend", "Key: light area 50 size 2x1"], &d.0);
    assert!(text(&out.stdout).contains("light area 100W size 2 -> light area 50W size 2x1"), "{}", text(&out.stdout));
    assert_eq!(nodes("light:Key"), before);
}

#[test]
fn hairs_stand_on_top_or_all_around() {
    if no_blender() {
        return;
    }
    let d = Dir::new("hairs");
    let s = built(&d, "Rug: cube 1x1x.02 fabric #ccc | pile .02\nBear: sphere r.3 at 2 0 0 #753 | fur .05");
    assert!(s.contains("2 particle settings"), "{s}");
    for name in ["Rug", "Bear"] {
        let line = s.lines().find(|l| l.contains(&format!("{name}: mesh"))).unwrap();
        assert!(line.contains("mods Hairs(ParticleSystem)"), "{line}");
    }
    // They do not count as a part of the shape.
    assert!(s.contains("size 1x1x0.02"), "{s}");
}

#[test]
fn a_photo_gets_its_light_and_lens_right() {
    if no_blender() {
        return;
    }
    let d = Dir::new("photo");
    let src = "scene 640x360 cycles 16 samples\nworld #111 .2\nTable: planks 1x1x.04 wood #4a3020\n\
               Glass: lathe 0,0 .04,0 .04,.09 .037,.09 .037,.015 0,.015 glass\n\
               Drink: lathe 0,.0148 .0372,.0148 .0372,.05 0,.05 #d8741a glass 1.36\n\
               Ice: cube .04 at 0 0 .045 rot 10 -8 20 #fff glass 1.31\n\
               Bulb x20: sphere r.02 scatter view 2..5 glow #ffa04a 2..9\n\
               light area 10 size .5 at -.5 .5 .6 aim 0 0 .05\ncamera 50 at 0 -.7 .1 rot 90 0 0";
    let out = blendpeek(&["build", src, "-o", "s.blend"], &d.0);
    let said = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    // The lights far behind are where the camera sees them.
    let line = said.lines().find(|l| l.starts_with("Bulb .. ")).unwrap_or_else(|| panic!("{said}"));
    let (near, far) = span(line, "y");
    assert!(near > 1.2 && far < 4.4 && far - near > 1.0, "{line}");
    let side = 5.1 * 18.0 / 50.0;
    for (axis, middle, most) in [("x", 0.0, side), ("z", 0.1, side * 9.0 / 16.0)] {
        let (a, b) = span(line, axis);
        assert!(a > middle - most && b < middle + most && b - a > most / 2.0, "{axis}: {line}");
    }
    // The exposure follows the light of the scene, unless the text says one.
    assert!(said.contains("fits its light"), "{said}");
    let s = text(&blendpeek(&["s.blend"], &d.0).stdout);
    assert!(s.lines().any(|l| l.starts_with("scene ") && l.contains(", exposure ")), "{s}");
    // The ice takes its place in the drink, not in the glass.
    let of = |name: &str| s.lines().find(|l| l.contains(&format!("    {name}: mesh"))).unwrap().to_string();
    assert!(of("Drink").contains("Room for Ice(GeometryNodes"), "{s}");
    assert!(!of("Glass").contains("Room for"), "{s}");
    let own =
        blendpeek(&["build", &src.replace("16 samples", "16 samples exposure .5 look none"), "-o", "o.blend"], &d.0);
    assert!(!text(&own.stdout).contains("exposure"), "{}{}", text(&own.stdout), text(&own.stderr));
    assert!(text(&blendpeek(&["o.blend"], &d.0).stdout).contains(", exposure 0.5"));
    let out = blendpeek(&["edit", "o.blend", "scene exposure 1"], &d.0);
    assert!(text(&out.stdout).contains("exposure 0.5 -> 1"), "{}", text(&out.stdout));
    // Ice that is taken out leaves no hole behind.
    let out = blendpeek(&["edit", "s.blend", "- Ice"], &d.0);
    assert!(text(&out.stdout).contains("-Room for Ice"), "{}", text(&out.stdout));
    assert!(!text(&blendpeek(&["s.blend"], &d.0).stdout).contains("Room for"));
}

#[test]
fn an_edit_fits_the_exposure_only_when_told_to() {
    if no_blender() {
        return;
    }
    let d = Dir::new("exposure");
    let s = built(&d, "A: cube #333\nlight sun .2\ncamera 35 at 6 -6 4 aim A");
    assert!(!s.contains("exposure"), "{s}");
    let out = text(&blendpeek(&["edit", "s.blend", "A: #444"], &d.0).stdout);
    assert!(!out.contains("exposure"), "{out}");
    let out = text(&blendpeek(&["edit", "s.blend", "scene exposure auto"], &d.0).stdout);
    assert!(out.contains("exposure set 1.6"), "{out}");
}

#[test]
fn the_glow_of_the_lens_follows_the_exposure() {
    if no_blender() {
        return;
    }
    let d = Dir::new("glow");
    built(&d, "scene lens exposure 1\nA: cube #eee\nlight sun 3\ncamera 35 at 6 -6 4 aim A");
    let glows_from = |want: &str| {
        let s = text(&blendpeek(&["nodes", "s.blend", "nodegroup:Lens"], &d.0).stdout);
        assert!(s.contains(&format!("Threshold={want},")), "no {want} in\n{s}");
    };
    glows_from("0.75");
    blendpeek(&["edit", "s.blend", "scene exposure 2"], &d.0);
    glows_from("0.375");
    // What somebody has set by hand stays, unless the exposure is changed.
    let code = "for n in D.node_groups['Lens'].nodes:\n    if 'Threshold' in n.inputs: n.inputs['Threshold'].default_value = 7";
    blendpeek(&["run", "s.blend", code], &d.0);
    blendpeek(&["edit", "s.blend", "A: #c33"], &d.0);
    glows_from("7");
}

/// What Python prints about a file.
fn said(d: &Dir, code: &str) -> String {
    let code = format!("{code}\nraise SystemExit(0)");
    text(&blendpeek(&["run", "s.blend", &code], &d.0).stdout)
}

#[test]
fn hidden_cards_light_without_a_shadow_and_lights_stay_where_they_are() {
    if no_blender() {
        return;
    }
    let d = Dir::new("cards");
    let src = "Card: plane .1 at 0 0 1 glow #fff 2 unseen\nBlock: cube .1 at 1 0 1 #c33 unseen\nFloor: plane 4x4\n\
               Far x8: sphere r.02 scatter view 4..6 glow #ffa04a 2\nlight sun 3\nCam: camera 50 at 0 -5 2 aim 0 4 1";
    built(&d, src);
    let flags = "print([(D.objects[n].visible_camera, D.objects[n].visible_shadow) for n in ('Card', 'Block')])";
    let s = said(&d, flags);
    assert!(s.contains("[(False, False), (False, True)]"), "{s}");
    let at = "print('at', sorted((o.name, *(round(v, 3) for v in o.location)) for o in D.objects if o.name.startswith('Far')))";
    let places = |s: &str| -> Vec<String> {
        let line = s.lines().find(|l| l.contains("at [")).unwrap_or_else(|| panic!("{s}"));
        line.split("), (").map(|p| p.trim_matches(&['a', 't', ' ', '[', ']', '(', ')'][..]).to_string()).collect()
    };
    let before = places(&said(&d, at));
    assert_eq!(before.len(), 8, "{before:?}");
    blendpeek(&["edit", "s.blend", "Card: visible"], &d.0);
    let s = said(&d, flags);
    assert!(s.contains("[(True, True), (False, True)]"), "{s}");
    // A wall before half of the picture moves only the lights that were behind it.
    blendpeek(&["build", &format!("{src}\nWall: cube 3x.1x4 at -1.6 -1 2"), "-o", "s.blend", "-f"], &d.0);
    let after = places(&said(&d, at));
    let same = before.iter().filter(|p| after.contains(p)).count();
    assert!((2..8).contains(&same), "{same} of\n{before:?}\n{after:?}");
}

#[test]
fn a_drink_stands_on_the_thick_base_of_a_glass_with_grooves() {
    if no_blender() {
        return;
    }
    let d = Dir::new("base");
    // Many sides, for the grooves, and a rounded foot that is lower than the base is thick.
    let src = "Glass: lathe 0,0 .0385,0 (.0413,.0012) .0425,.004 .0425,.095 glass | shell .003 open top floor .015 | \
               bevel .0013 seg 4 top | flute 36 .0014 from .005 to .047\n  Rye: fill .03 whisky";
    let s = text(&blendpeek(&["build", src, "-o", "s.blend"], &d.0).stdout);
    assert!(s.contains("Rye: x -0.04..0.04, y -0.04..0.04, z 0.015..0.047"), "{s}");
}

#[test]
fn a_glowing_card_that_is_unseen_has_soft_edges() {
    if no_blender() {
        return;
    }
    let d = Dir::new("soft");
    built(&d, "A: cube .2 at 0 0 .1\nCard: plane .08x.03 at 0 .3 .03 rot 90 0 0 glow #ffd2a0 .8 unseen\nSame: plane .1 at 0 .5 .1 glow #ffd2a0 .8");
    let soft = "print([[m.name, m.node_tree.nodes['Principled BSDF'].inputs['Emission Strength'].is_linked] for n in ('Card', 'Same') for m in [bpy.data.objects[n].active_material]])";
    let s = said(&d, soft);
    assert!(s.contains("soft', True]") && s.contains(", False]"), "{s}");
    // Changed afterwards, it is soft again.
    blendpeek(&["edit", "s.blend", "Card: glow #ffd2a0 .4"], &d.0);
    let s = said(&d, soft);
    assert!(s.contains("', True]"), "{s}");
}

#[test]
fn steps_written_around_an_outline_go_where_it_goes_and_turn_with_it() {
    if no_blender() {
        return;
    }
    let d = Dir::new("around");
    // The steps are written as if the piece stood at 0 0 0; one of them is wrong and must not move the others.
    let piece = "prism y -.012,.011 .009,.011 .003,.036 .0148,.0395 .002,.0605 -.0163,.038 h.006";
    let steps =
        "add sphere r.006 scale 1 .6 1 at .004 ±.0028 .0445 | add lathe 0,0 .0143,0 .0155,.0055 .0126,.0118 0,.0125 | \
                 cut sphere r.0008 at .0137 ±.0028 .0425 | cut x10 sphere r.0021 ring .0114 at 0 0 .09";
    let src = format!("At: {piece} | {steps}\nFar: {piece} at .0665 -.0665 .0113 rot 0 0 90 | {steps}");
    let s = text(&blendpeek(&["build", &src, "-o", "s.blend"], &d.0).stdout);
    assert!(s.contains("At: x -0.016..0.015, y -0.015..0.015, z 0..0.06; closed, 1 piece"), "{s}");
    assert!(s.contains("Far: x 0.051..0.082, y -0.083..-0.051, z 0.011..0.072; closed, 1 piece"), "{s}");
    assert!(!s.contains("first shape"), "{s}");
    assert_eq!(s.matches("is outside the part").count(), 2, "{s}");
}

#[test]
fn a_render_names_what_is_not_in_it() {
    if no_blender() {
        return;
    }
    let d = Dir::new("beyond");
    let src = "scene 160x90 eevee samples 1\nFloor: plane 9\nMid: cube .2 at 0 0 .1\nSide: cube .2 at 3 0 .1\n  Knob: sphere r.02 at 0 0 .12\nHalf: cube .2 at .78 0 .1\n\
               Row x9: cube .1 step 1 0 0 at 2 1 .05\nBack: cube .2 at 0 -9 .1\nCard: plane .1 at 5 0 .1 glow #fff 1 unseen\nLamp: light point 50 at 0 -1 2\nCam: camera 50 at 0 -2 .1 aim 0 0 .1";
    let s = text(&blendpeek(&["build", src, "-o", "s.blend", "--render", "a.png"], &d.0).stdout);
    assert!(s.contains("\nnot in the picture: Side, Back; cut off by its edge: Half"), "{s}");
    let s = text(&blendpeek(&["edit", "s.blend", "Mid: at 0 .1 .1", "--render", "b.png"], &d.0).stdout);
    assert!(s.contains("rendered") && !s.contains("in the picture"), "{s}");
}

#[test]
fn the_sky_can_be_hazy_and_a_part_seen_from_near() {
    if no_blender() {
        return;
    }
    let d = Dir::new("haze");
    built(&d, "scene 320x180 cycles 4 samples\nworld sky 24 haze 2\nA: cube .2 at 0 0 .1 #c33\nBack: cube at 0 -9 0\nCam: camera 35 at 0 -5 1 aim A");
    let sky = "print([round(n.sun_intensity, 2) for n in C.scene.world.node_tree.nodes if 'TexSky' in n.bl_idname])";
    assert!(said(&d, sky).contains("[0.5, 0.5]"), "{}", said(&d, sky));
    blendpeek(&["edit", "s.blend", "world haze 0"], &d.0);
    assert!(said(&d, sky).contains("[1.0, 1.0]"), "{}", said(&d, sky));
    let out = blendpeek(&["render", "s.blend", "near.png", "200x120", "--near", "A"], &d.0);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let png = std::fs::read(d.0.join("near.png")).unwrap();
    let side = |i: usize| u32::from_be_bytes(png[i..i + 4].try_into().unwrap());
    assert_eq!((side(16), side(20)), (200, 120));
    for (name, why) in [("Back", "'Back' isn't in the picture that Cam takes"), ("Nix", "no object 'Nix'")] {
        let out = blendpeek(&["render", "s.blend", "no.png", "--near", name], &d.0);
        assert!(!out.status.success() && text(&out.stderr).contains(why), "{}", text(&out.stderr));
        assert!(!d.0.join("no.png").exists());
    }
    let out = blendpeek(&["build", "world #234 haze 2\nA: cube", "-o", "t.blend"], &d.0);
    assert!(text(&out.stderr).contains("haze goes with a sky"), "{}", text(&out.stderr));
}

#[test]
fn light_things_stay_light_and_warm_light_a_bit_warm() {
    if no_blender() {
        return;
    }
    let d = Dir::new("meter");
    let fits = |color: &str, light: &str| {
        let src = format!(
            "scene cycles 16 samples white auto\nWall: plane 9x9 {color} rough 1\nlight sun 3 {light} rot 30 0 0\n\
             camera 50 at 0 0 5 aim 0 0 0"
        );
        let out = text(&blendpeek(&["build", &src, "-o", "s.blend", "-f"], &d.0).stdout);
        let line = out.lines().find(|l| l.contains(" fit its light")).unwrap_or_else(|| panic!("{out}")).to_string();
        let after = |w: &str| {
            line.split(w)
                .nth(1)
                .and_then(|r| r.split([' ', ';']).next()?.parse::<f64>().ok())
                .unwrap_or_else(|| panic!("{line}"))
        };
        (after("exposure "), after("white "))
    };
    // A wall is 50 times darker than the other one, and not made the same gray.
    let (light, dark, red) = (fits("#eee", "#fff"), fits("#222", "#fff"), fits("#c33", "#fff"));
    assert!(dark.0 > light.0 && dark.0 - light.0 < 2.0, "{light:?} {dark:?}");
    // The color of a wall is not taken for the color of the light.
    for white in [light.1, dark.1, red.1] {
        assert!((white - 6500.0).abs() < 150.0, "{light:?} {dark:?} {red:?}");
    }
    // Most of the tint of a lamp goes.
    let (warm, warm_red) = (fits("#eee", "#ffb46b").1, fits("#c33", "#ffb46b").1);
    assert!(warm > 4000.0 && warm < 5200.0 && (warm - warm_red).abs() < 150.0, "{warm} {warm_red}");
}

#[test]
fn the_sky_has_its_sun_where_it_is_told() {
    if no_blender() {
        return;
    }
    let d = Dir::new("sky");
    built(&d, "A: cube wood\nworld sky 30 rot 90");
    let sky = || text(&blendpeek(&["nodes", "s.blend", "world:World"], &d.0).stdout);
    assert_eq!(sky().matches("sun_elevation=0.524").count(), 2, "{}", sky());
    // At 90 it stands above +Y, which Blender calls 0.
    assert!(!sky().contains("sun_rotation"), "{}", sky());
    let out = blendpeek(&["edit", "s.blend", "world sky 10 .08 rot 0"], &d.0);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(sky().matches("sun_elevation=0.175").count(), 2, "{}", sky());
    assert_eq!(sky().matches("sun_rotation=1.571").count(), 2, "{}", sky());
    assert!(sky().contains("Strength=0.08"), "{}", sky());
    // Without a number it is an ordinary day, and one that is there stays as it is.
    let out = blendpeek(&["edit", "s.blend", "world sky"], &d.0);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(sky().matches("sun_elevation=0.175").count(), 2, "{}", sky());
    built(&d, "A: cube wood\nworld sky rot 45");
    assert_eq!(sky().matches("sun_elevation=0.524").count(), 2, "{}", sky());
    assert_eq!(sky().matches("sun_rotation=0.785").count(), 2, "{}", sky());
    // An image takes its place.
    blendpeek(&["edit", "s.blend", "world image studio .5 rot 20"], &d.0);
    assert!(sky().contains("studio"), "{}", sky());
}

#[test]
fn no_grass_under_a_path() {
    if no_blender() {
        return;
    }
    let d = Dir::new("path");
    let lawn = "Lawn: plane 40x40 grass | pile .06\ncamera 35 at 0 -9 2 aim 0 0 0";
    let s = built(&d, lawn);
    assert!(s.contains("Lawn"), "{s}");
    let groups = || text(&blendpeek(&["s.blend"], &d.0).stdout);
    assert!(groups().contains("Hairs") && !groups().contains("some bare"), "{}", groups());
    let out = blendpeek(&["edit", "s.blend", "Path: cube 1x8x.05 at 0 0 .02 concrete"], &d.0);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(groups().contains("Hairs, some bare"), "{}", groups());
    let out = blendpeek(&["edit", "s.blend", "- Path"], &d.0);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(!groups().contains("some bare"), "{}", groups());
}

#[test]
fn half_transparent_materials_have_both_halves() {
    if no_blender() {
        return;
    }
    let d = Dir::new("halves");
    built(&d, "L: leaf .3x.1\nC: cube 1 at 2 0 0 linen #ddd");
    for name in ["leaf", "linen #ddd"] {
        let s = text(&blendpeek(&["nodes", "s.blend", &format!("material:{name}")], &d.0).stdout);
        let mix = s.lines().find(|l| l.contains("MixShader")).unwrap_or_else(|| panic!("{name}: {s}"));
        assert!(mix.contains("<-Skin.BSDF") && mix.contains("<-Through.BSDF"), "{mix}");
    }
}

#[test]
fn mistakes_in_the_new_words_are_explained() {
    for (line, want) in [
        ("P: plant", "needs its height"),
        ("R: room 3x3", "needs its size inside"),
        ("V: cylinder r.1 h1 | flute 2 .1", "3 to 400 grooves"),
        ("T: tree h2 leaves many", "needs a number"),
        ("P: tube 0,0,0 1,0,0 r.1x", "r.1x"),
        ("C: cube 1 | cube 2", "needs to be a step, like add cube"),
    ] {
        let e = scene::parse(line).unwrap_err();
        assert!(e.iter().any(|p| p.msg.contains(want)), "{line}: {e:?}");
    }
    if no_blender() {
        return;
    }
    let d = Dir::new("mistakes");
    for (line, want) in [
        ("V: cylinder r.1 h1 | flute 12 .2", "deeper than the shape"),
        ("K: cylinder r.1 h1 | flute 12 .02 from 2 to 3", "no part of the shape is between 2 and 3"),
        ("S: cube 1 | flute 12 .1", "need a round shape"),
        ("W x3: sphere r.1 scatter view 2..5", "needs a camera"),
        ("A: cube\nscene look wow", "AgX has no look 'wow'"),
    ] {
        let out = blendpeek(&["build", line, "-o", "s.blend"], &d.0);
        assert!(text(&out.stderr).contains(want), "{line}: {}", text(&out.stderr));
    }
}

#[test]
fn a_long_list_of_sizes_says_where_the_rest_is() {
    if no_blender() {
        return;
    }
    let d = Dir::new("more");
    let rows: Vec<_> = (1..=22).map(|i| format!("Box_{i}: cube .1 at {i} 0 0")).collect();
    let out = blendpeek(&["build", &rows.join("\n"), "-o", "many.blend"], &d.0);
    let said = text(&out.stdout);
    assert!(said.contains("Box_20: ") && !said.contains("Box_21: "), "{said}");
    assert!(said.contains("\n+2 more; all: blendpeek many.blend\n"), "{said}");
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
