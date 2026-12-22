//! `blendpeek edit`, and the words of the short page. Reading a text against a file is tested
//! everywhere; the tests that change files need Blender and are skipped (with a note) without it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use blendpeek::build;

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
        let p = std::env::temp_dir().join(format!("blendpeek-edit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }

    /// Runs a command that should work; returns what it prints.
    fn ok(&self, args: &[&str]) -> String {
        let out = blendpeek(args, &self.0);
        assert!(out.status.success(), "{args:?}: {}{}", text(&out.stdout), text(&out.stderr));
        text(&out.stdout)
    }

    /// Runs a command that should be refused; returns what it says.
    fn no(&self, args: &[&str]) -> String {
        let out = blendpeek(args, &self.0);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}{}", text(&out.stdout), text(&out.stderr));
        text(&out.stderr)
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap()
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

#[track_caller]
fn has(s: &str, wants: &[&str]) {
    for w in wants {
        assert!(s.contains(w), "no {w:?} in\n{s}");
    }
}

const ROOM: &str = "material Wood: #8a5a2b rough .6
Furniture/
  Table: cube 2x1x.1 at 0 0 .75 Wood
    Leg_{1}: cube .1x.1x.7 at ±.9 ±.4 -.4 Wood
  Chair_{1}: cube .4x.4x.5 at ±1.5 0 .25 #c22
Vase: lathe 0,0 .1,0 .15,.2 .06,.3 at .5 0 on Table
Key: light sun 3
Cam: camera 35 at 4 -4 3 aim Table";

#[test]
fn every_word_of_the_short_page() {
    if no_blender() {
        return;
    }
    let d = Dir::new("words");
    // What each line makes is measured by Blender, so these are the sizes and places it should have.
    let lines = [
        (
            "Box: cube 4x2x1 at 0 0 .5 | hole r.2 at ±1 0 | hole y r.1 at 0 0 .5 | bevel .1 vertical",
            "x -2..2, y -1..1, z 0..1; closed, 1 piece, 3 holes through",
        ),
        ("Hull: cube 2x2x2 at 10 0 1 | shell .1 open top", "x 9..11, y -1..1, z 0..2; closed, 1 piece"),
        (
            "Hex: cylinder r1 h.5 sides 6 at 0 5 .25 | cut cylinder r.3 h1 at 0 5 0",
            "x -1..1, y 4.134..5.866, z 0..0.5; closed, 1 piece, 1 hole through",
        ),
        ("Bar: cylinder r.05 from 0 0 3 to 2 0 3", "x 0..2, y -0.05..0.05, z 2.95..3.05"),
        ("Pot: lathe .5,0 (.8,.5) .5,1 at 5 5 0", "x 4.201..5.799, y 4.201..5.799, z 0..1"),
        ("Sign: prism 0,0 2,0 2,1 0,1 h.2 at 5 8 0", "x 5..7, y 8..9, z -0.1..0.1"),
        ("Pipe: tube 0,0,0 1,0,0 1,0,1 r.05 at 0 8 0", "x 0..1.05, y 7.95..8.05, z -0.05..1"),
        ("Tire: torus r.3 .05 x at 3 3 1", "x 2.95..3.05, y 2.65..3.35, z 0.65..1.35"),
        ("Dome: sphere r1 at 8 8 0 | keep cube 4x4x2 at 8 8 1", "x 7..9, y 7..9, z 0..1; closed, 1 piece"),
        (
            "Slot: cube 2x1x.5 at 12 0 .25 | hole 1x.4 depth .2 | mirror x",
            "x -13..13, y -0.5..0.5, z 0..0.5; closed, 2 pieces",
        ),
        (
            "Leg_{1}: cube .1x.1x1 at ±1 ±.5 2",
            "Leg_1 .. Leg_4: 4 of 0.1x0.1x1 within x -1.05..1.05, y -0.55..0.55, z 1.5..2.5",
        ),
        (
            "Tile_{row}_{col}: cube .4x.4x.1 x3x2 step .5 .5 centered at -5 0 .05",
            "Tile_0_0 .. Tile_1_2: 6 of 0.4x0.4x0.1 within x -5.7..-4.3, y -0.45..0.45, z 0..0.1",
        ),
        ("Row: cube 1 x3 step 2 at 0 20 0", "3 of 1x1x1 within x -0.5..4.5, y 19.5..20.5, z -0.5..0.5"),
        ("Post: cube .2 x4 ring 2 at 20 0 0 on 0", "4 of 0.2x0.2x0.2 within x 17.9..22.1, y -2.1..2.1, z 0..0.2"),
        ("Nut: cone r.3 .1 h1 from 0 0 5 to 0 1 5", "y 0..1"),
        ("Gear: cylinder r1 h.2 at 30 0 0 | add cube .4x.2x.2 at 30 0 0 x8 ring 1.1", "x 28.7..31.3, y -1.3..1.3"),
        ("Tree: cone r.3 0 h1 x12 scatter 6x6 gap .8 scale .7..1.3 rot 0..360 at -20 0 on 0 #2f6b3a", "12 of"),
        ("text \"Hi\" 1 extrude .1 at 0 -9 0", "z -0.1..0.1"),
    ];
    // Eight shapes at most are listed one by one, so the lines go in parts.
    for part in lines.chunks(6) {
        let src = part.iter().map(|l| l.0).collect::<Vec<_>>().join("\n");
        let out = d.ok(&["build", &src, "-o", "w.blend", "-f"]);
        for (line, want) in part {
            assert!(out.contains(want), "{line}\nshould be {want:?}, in\n{out}");
        }
    }
}

#[test]
fn changes_a_file_in_place_and_says_what_is_different() {
    if no_blender() {
        return;
    }
    let d = Dir::new("change");
    d.ok(&["build", ROOM, "-o", "r.blend"]);
    let first = d.bytes("r.blend");
    let out = d.ok(&[
        "edit",
        "r.blend",
        "Table: at 0 0 .85 size 2x1.2x.1 | hole r.1
Chair_*: move 0 0 .05 | mods Bevel(width .02)
Wood: rough .3
- Vase
Lamp: cylinder r.1 h.4 at .5 0 on Table #fda
Key: strength 5",
    ]);
    has(
        &out,
        &[
            "saved r.blend\n",
            "Table: x -1..1, y -0.6..0.6, z 0.8..0.9; closed, 1 piece, 1 hole through",
            "+ Lamp: x 0.4..0.6, y -0.1..0.1, z 0.9..1.3 | fda",
            "- Vase\n",
            "+Bevel(width 0.02, segments 1)",
            "Key: light sun strength 3 -> light sun strength 5",
            "Roughness 0.6 -> 0.3",
        ],
    );
    // The file as it was is next to it, as Blender does it.
    assert_eq!(d.bytes("r.blend1"), first);
    let s = d.ok(&["r.blend"]);
    has(&s, &["Furniture/", "Chair_1: mesh", "| mods Bevel(width 0.02, segments 1)", "parent Table", "Lamp: mesh"]);
    assert!(!s.contains("Vase"), "{s}");

    // To another file, the first one stays the same.
    let now = d.bytes("r.blend");
    let out = d.ok(&["edit", "r.blend", "- Furniture/", "-o", "empty.blend"]);
    has(&out, &["saved empty.blend", "- collection Furniture, Chair_1, Chair_2, Leg_1 .. Leg_4, Table"]);
    assert_eq!(d.bytes("r.blend"), now);
    assert!(!d.ok(&["empty.blend"]).contains("Table"));
}

#[test]
fn mistakes_change_nothing_and_say_what_there_is() {
    if no_blender() {
        return;
    }
    let d = Dir::new("mistakes");
    d.ok(&["build", ROOM, "-o", "r.blend"]);
    let first = d.bytes("r.blend");
    for (src, want) in [
        ("Tabel: at 0 0 1", "line 1: the file has no object 'Tabel'; did you mean 'Table'?"),
        ("- Vse", "line 1: the file has no object 'Vse'; did you mean 'Vase'?"),
        ("Vase: cube 1", "the file already has Vase; use another name, or write '- Vase' before it to replace it"),
        ("Leg_{1}: cube 1 at ±1 ±1 0", "already has Leg_1 .. Leg_4; use another name, or write '- Leg_*' before it"),
        ("Chair_*: at 0 0 0", "'at' would put all 2 in one place; 'move X Y Z' moves them together"),
        ("Vase: r.5", "a shape that is in the file has only its size, like size 1x1x.5"),
        ("Chair_*: Wod", "line 1: unknown word 'Wod'; did you mean 'Wood'?"),
        ("Table: | mods Bevl(width 1)", "line 1: unknown modifier 'Bevl'; did you mean Bevel"),
        ("", "no changes; write them after the file"),
    ] {
        let err = d.no(&["edit", "r.blend", src]);
        assert!(err.contains(want), "{src:?} should say {want:?}:\n{err}");
        assert_eq!(d.bytes("r.blend"), first, "{src:?} changed the file");
    }
    assert!(!d.0.join("r.blend1").exists());
}

#[test]
fn a_deleted_name_written_again_is_another_shape() {
    if no_blender() {
        return;
    }
    let d = Dir::new("again");
    d.ok(&["build", ROOM, "-o", "r.blend"]);
    let out = d.ok(&["edit", "r.blend", "- Table\nTable: cylinder r1 h.1 at 0 0 .75"]);
    has(&out, &["Table: x -1..1, y -1..1, z 0.7..0.8 | Wood"]);
    // The legs are still its children, in the same folder and place.
    let s = d.ok(&["r.blend"]);
    let legs = "Leg_1 .. Leg_4 (4 objects): mesh 8v 6f 12tris, size 0.1x0.1x0.7, at x -0.9..0.9, y -0.4..0.4, z -0.4";
    has(&s, &[&format!("{legs} | parent Table | mats Wood")]);
    assert!(s.find("Furniture/") < s.find("Table: mesh"), "{s}");
}

#[test]
fn a_camera_line_without_a_name_is_about_the_camera_there_is() {
    if no_blender() {
        return;
    }
    let d = Dir::new("camera");
    d.ok(&["build", ROOM, "-o", "r.blend"]);
    let out = d.ok(&["edit", "r.blend", "camera 50 at 3 -3 2 aim Table"]);
    has(&out, &["Cam: location (4, -4, 3) -> (3, -3, 2)", "camera 35mm -> camera 50mm"]);
    let out = d.ok(&["edit", "r.blend", "Top: camera 24 at 0 0 9"]);
    has(&out, &["+ Top: camera 24mm", "the scene still looks through Cam; to change that: scene camera Top"]);
    let out = d.ok(&["edit", "r.blend", "- Cam"]);
    has(&out, &["- Cam\n", "scene Scene: camera Cam -> Top"]);
    let out = d.ok(&["edit", "r.blend", "- Top\ncamera 35 aim Table\nlight point 50 at 0 0 3"]);
    has(&out, &["- Top\n", "+ Camera: camera 35mm", "scene Scene: camera Top -> Camera", "+ Point: light point 50W"]);
}

#[test]
fn python_for_what_the_text_has_no_words_for() {
    if no_blender() {
        return;
    }
    let d = Dir::new("python");
    let file = || std::fs::read(d.0.join("s.blend")).unwrap();
    assert!(blendpeek(
        &["build", "Table: cube 2x1x.1 at 0 0 1\nLamp: light point 100 at 0 0 3", "-o", "s.blend"],
        &d.0
    )
    .status
    .success());
    let ran = |args: &[&str]| {
        let out = blendpeek(&[&["run", "s.blend"], args].concat(), &d.0);
        (out.status.success(), text(&out.stdout) + &text(&out.stderr))
    };
    // It says what the code printed and what is different.
    let (ok, said) = ran(&["D.objects['Table'].location.x = 1\nprint('there are', len(D.objects))"]);
    assert!(ok, "{said}");
    has(&said, &["there are 2", "saved s.blend", "Table: location (0, 0, 1) -> (1, 0, 1)"]);
    // A mistake has its line and changes nothing, and that line alone can be sent again.
    let before = file();
    let (ok, said) = ran(&["import math\nfor o in D.objects:\n    o.nope = 2\n    o.location.z += 1"]);
    assert!(!ok && said.contains("line 3: AttributeError: 'Object' object has no attribute 'nope'"), "{said}");
    assert!(said.contains("blendpeek run s.blend --fix '3: ") && file() == before, "{said}");
    let (ok, said) = ran(&["--fix", "3: o.location.y = 2"]);
    assert!(ok, "{said}");
    has(&said, &["Lamp: location (0, 0, 3) -> (0, 2, 4)", "Table: location (1, 0, 1) -> (1, 2, 2)"]);
    let before = file();
    let (ok, said) = ran(&["x = (1"]);
    assert!(!ok && said.contains("line 1: SyntaxError: '(' was never closed") && file() == before, "{said}");
    let (ok, said) = ran(&[""]);
    assert!(!ok && said.contains("no code; write it after the file"), "{said}");
    // Code without a space is no file name. With -o the file stays as it is.
    let (ok, said) = ran(&["D.objects['Lamp'].data.energy=5", "-o", "t.blend"]);
    assert!(ok && file() == before, "{said}");
    has(&said, &["saved t.blend", "Lamp: light point 100W size 0.05 -> light point 5W size 0.05"]);
    // What the camera doesn't see is said, and can be taken back.
    let out = blendpeek(&["edit", "s.blend", "Table: unseen"], &d.0);
    assert!(text(&out.stdout).contains("unseen"), "{}", text(&out.stdout));
    let (_, said) = ran(&["print(D.objects['Table'].visible_camera, D.objects['Table'].visible_glossy)"]);
    assert!(said.starts_with("False True"), "{said}");
    blendpeek(&["edit", "s.blend", "Table: visible"], &d.0);
    let (_, said) = ran(&["print(D.objects['Table'].visible_camera)"]);
    assert!(said.starts_with("True"), "{said}");
    // From a file, with another mode left on.
    let code = "arm = D.armatures.new('Rig')\nob = D.objects.new('Rig', arm)\nC.collection.objects.link(ob)\n\
                C.view_layer.objects.active = ob\nbpy.ops.object.mode_set(mode='EDIT')\n\
                for i in range(3):\n    b = arm.edit_bones.new('Bone')\n    b.head, b.tail = (0, 0, i), (0, 0, i + 1)\n";
    std::fs::write(d.0.join("rig.py"), code).unwrap();
    let (ok, said) = ran(&["rig.py"]);
    assert!(ok && said.contains("+ Rig: armature 3 bones"), "{said}");
    // A text is never run.
    let out = blendpeek(&["edit", "s.blend", "import os"], &d.0);
    assert!(!out.status.success(), "{}", text(&out.stdout));
}

#[test]
fn a_new_picture_may_replace_the_last_one_but_no_other_file() {
    if no_blender() {
        return;
    }
    let d = Dir::new("picture");
    let size = ["--render-size", "64x36"];
    d.ok(&["build", ROOM, "-o", "r.blend", "--render", "a.png", size[0], size[1]]);
    let one = d.bytes("a.png");
    let out = d.ok(&["edit", "r.blend", "Table: #f00", "--render", "a.png", size[0], size[1]]);
    has(&out, &["saved r.blend", "Table: materials Wood -> f00", "rendered a.png"]);
    assert_ne!(one, d.bytes("a.png"));
    // Only a picture: the file stays as it is.
    let now = d.bytes("r.blend");
    has(&d.ok(&["edit", "r.blend", "", "--render", "b.png", size[0], size[1]]), &["rendered b.png\nmiddle tone"]);
    assert_eq!(d.bytes("r.blend"), now);
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/table.png"), d.0.join("mine.png")).unwrap();
    let mine = d.bytes("mine.png");
    let err = d.no(&["edit", "r.blend", "Table: #0f0", "--render", "mine.png", size[0], size[1]]);
    assert!(err.contains("mine.png already exists; add --force"), "{err}");
    assert_eq!((d.bytes("mine.png"), d.bytes("r.blend")), (mine, now));
}

#[test]
fn other_objects_with_the_same_mesh_stay_as_they_are() {
    if no_blender() {
        return;
    }
    let d = Dir::new("shared");
    d.ok(&["build", "Tile_{row}_{col}: cube 1 x3x3 step 2 2 centered", "-o", "t.blend"]);
    let out = d.ok(&["edit", "t.blend", "Tile_0_*: #c22 | hole r.2"]);
    has(&out, &["Tile_0_2: x 1.5..2.5, y -2.5..-1.5, z -0.5..0.5; closed, 1 piece, 1 hole through | c22"]);
    assert!(!out.contains("Tile_1") && !out.contains("Tile_2"), "{out}");
    let s = d.ok(&["t.blend"]);
    has(&s, &["Tile_1_0 .. Tile_2_2 (6 objects): mesh 8v 6f 12tris, size 1x1x1, at x -2..2, y 0..2, z 0\n"]);
    let out = d.ok(&["edit", "t.blend", "Tile_{row}_{col}: move 1 0 .5"]);
    assert_eq!(out, "saved t.blend\nTile_0_0 .. Tile_2_2: moved by (1, 0, 0.5)\n");
}

#[test]
fn a_text_that_failed_is_kept_so_that_only_its_wrong_lines_are_sent_again() {
    let d = Dir::new("fix");
    let room = "Desk: cube 1x.6x.05 at 0 0 .7\nLamp: cylindr r.1 h.3 at .3 0 .9\n  Bulb: sphere r.05 at 0 0 .2\nCup: cylinder r.04 h.1 | shel .005";
    let err = d.no(&["build", room, "-o", "r.blend"]);
    has(
        &err,
        &[
            "line 2: unknown kind 'cylindr'; did you mean 'cylinder'?",
            "line 4: unknown section 'shel'; did you mean 'shell'?",
            "corrected lines: blendpeek build --fix '2: Lamp: ...\n4: Cup: ...' -o r.blend",
        ],
    );
    // One is right now, the other is still there.
    let err = d.no(&["build", "-o", "r.blend", "--fix", "2: Lamp: cylinder r.1 h.3 at .3 0 .9"]);
    has(&err, &["line 4: unknown section 'shel'", "1 problem", "corrected line: blendpeek build --fix '4: Cup: ...'"]);
    has(&d.no(&["build", "-o", "r.blend", "--fix", "9: Cup: cube 1"]), &["there is no line 9; the text has 4"]);
    has(&d.no(&["build", "-o", "r.blend", "--fix", "Cup: cube 1"]), &["a corrected line starts with its number"]);
    has(&d.no(&["build", "-o", "other.blend", "--fix", "4: Cup: cube 1"]), &["that just failed for the same file"]);
    has(&d.no(&["build", "Cup: cube 1", "-o", "r.blend", "--fix", "4: Cup: cube 1"]), &["leave out the new one"]);
    // A text in a file is corrected there.
    std::fs::write(d.0.join("room.txt"), room).unwrap();
    assert!(!d.no(&["build", "room.txt", "-o", "f.blend"]).contains("--fix"));
    if no_blender() {
        return;
    }
    let out = d.ok(&[
        "build",
        "-o",
        "r.blend",
        "--fix",
        "line 4: Cup: cylinder r.04 h.1 at -.2 0 .78\nBook: cube .2x.3x.03 at 0 0 .74",
    ]);
    has(&out, &["Bulb: x 0.25..0.35, y -0.05..0.05, z 1.05..1.15", "Cup: x -0.24..-0.16", "Book: x -0.1..0.1"]);
    has(&d.no(&["build", "-o", "r.blend", "--fix", "4: Cup: cube 1"]), &["and there is none"]);

    // The same for a file that is there already, and for a change.
    let err = d.no(&["build", "Desk: cube 1", "-o", "r.blend"]);
    has(&err, &["already exists; add --force", "to use it again: blendpeek build --fix -o r.blend"]);
    d.ok(&["build", "--fix", "-o", "r.blend", "--force"]);
    let err = d.no(&["edit", "r.blend", "Desk: at 0 0 1\nLamp: cube 1 | mods Bevl(width .1)"]);
    has(&err, &["line 2: unknown modifier 'Bevl'", "blendpeek edit r.blend --fix '2: Lamp: ...'"]);
    let out = d.ok(&["edit", "r.blend", "--fix", "2:"]);
    assert_eq!(out, "saved r.blend\nDesk: location set (0, 0, 1)\n");
}

#[test]
fn only_the_objects_asked_for() {
    if no_blender() {
        return;
    }
    let d = Dir::new("only");
    d.ok(&["build", ROOM, "-o", "r.blend"]);
    let out = d.ok(&["r.blend", "Table", "Chair_*"]);
    let chair = "mats c22\nChair_2: mesh Chair_1 8v 6f 12tris, size 0.4x0.4x0.5, at (-1.5, 0, 0.25) | mats c22\n";
    has(&out, &["Table: mesh 8v 6f 12tris, size 2x1x0.1, at (0, 0, 0.75) | mats Wood\n", chair]);
    assert_eq!(out.lines().count(), 3, "{out}");
    assert_eq!(d.ok(&["r.blend", "Furniture/*"]).lines().count(), 7);
    has(&d.ok(&["r.blend", "Wood"]), &["material Wood: BsdfPrincipled{", "Roughness=0.6"]);
    // With a wrong name, the names that are there are what helps.
    let out = blendpeek(&["r.blend", "Tabel"], &d.0);
    has(&text(&out.stderr), &["the file has no object 'Tabel'; did you mean 'Table'?", "the whole file"]);
    assert_eq!(out.status.code(), Some(1));
    has(&text(&out.stdout), &["contains: 1 scene", "Leg_1 .. Leg_4"]);
    let out = blendpeek(&["r.blend", "Lamp*", "Table"], &d.0);
    assert!(out.status.success());
    assert!(text(&out.stdout).starts_with("Table: mesh"), "{}", text(&out.stdout));
    has(&text(&out.stderr), &["no object fits 'Lamp*'"]);
}

#[test]
fn copies_of_any_size_stand_on_the_ground() {
    if no_blender() {
        return;
    }
    let d = Dir::new("stand");
    let balls = "Ball_{1} x4: sphere r.5 step 3 0 0 scale .5..2 on 0 | add cylinder r.1 h1 at 0 0 1.2
Stone_{1} x4: cylinder r.5 h1 at 0 5 step 3 0 0 scale .5..2 on 0 | bevel .05
Plate_{1} x3: cylinder r.2 h.02 at 0 9 step 0 0 .02 on 1";
    d.ok(&["build", balls, "-o", "s.blend"]);
    let s = d.ok(&["s.blend", "Ball_*", "Stone_*"]);
    assert_eq!(s.lines().count(), 8, "{s}");
    for l in s.lines() {
        let number = |from: &str, to: &str| -> f64 {
            l.split_once(from).unwrap().1.split(to).next().unwrap().trim().parse().unwrap()
        };
        let z: f64 =
            l.split_once("at (").unwrap().1.split(')').next().unwrap().split(", ").nth(2).unwrap().parse().unwrap();
        let scale = number("scale ", " ");
        assert!((z - scale / 2.0).abs() < 0.002, "{l}");
    }
    has(&d.ok(&["s.blend", "Plate_*"]), &["at (0, 9, 1.01)", "at (0, 9, 1.03)", "at (0, 9, 1.05)"]);
}

#[test]
fn copies_are_as_high_as_the_original() {
    if no_blender() {
        return;
    }
    let d = Dir::new("level");
    // A part that was built around 0 0 0 and moved is placed by that point.
    let text = "Chair_1: cube .4x.4x.05 at 0 0 .45 | add cube .05x.05x.425 at ±.17 ±.17 .2125 | move -1 0 0
Chair_2: copy Chair_1 at 0 0 0
Chair_3: copy Chair_1 at 1 0
Stool_1: cube .4x.4x.05 at 0 3 .45 | add cube .05x.05x.425 at ±.17 3 .2125
Stool_2: copy Stool_1 at 1 3
Stool_3: copy Stool_1 at 2 3 0
Table: cube 2x1x.1 at 0 6 .75
Cup_1: cylinder r.04 h.1 at 0 6 on Table
Cup_2: copy Cup_1 at .5 6
Log_{1} x3: cylinder x r.05 h.8 ring .2 at 0 9 on 0";
    let s = d.ok(&["build", text, "-o", "l.blend"]);
    let stands = "y -0.2..0.2, z 0..0.475";
    has(&s, &[&format!("Chair_2: x -0.2..0.2, {stands}"), &format!("Chair_3: x 0.8..1.2, {stands}")]);
    has(&s, &["Stool_2: x 0.8..1.2, y 2.8..3.2, z 0..0.475", "Stool_3: x 1.8..2.2, y 2.8..3.2, z -0.45..0.025"]);
    has(
        &s,
        &["note, line 6: it goes into the floor: 'at' is the middle of the first shape of Stool_1, at height 0.45"],
    );
    has(&s, &["Cup_2: x 0.46..0.54, y 5.96..6.04, z 0.8..0.9"]);
    has(&s, &["Log_1, Log_2, Log_3: 3 of 0.8x0.1x0.1 within x ", ", z 0..0.1"]);
}

#[test]
fn the_report_of_an_edit_is_complete_and_short() {
    if no_blender() {
        return;
    }
    let d = Dir::new("report");
    let text = "Body: cube 1 at 0 0 1
  Head: cube .5 at 0 0 .77 | keys rot 1:(0,0,0) 30:(0,12,0)
Arm: cube .3 at 2 0 1 | keys loc 1:(2,0,1) 30:(2,0,2)
Pane_{1} x12: cube .1 at 4 0 0 step .2 0 0
PaneBack_{1} x12: cube .1 at 4 1 0 step .2 0 0
Key: light sun 3
light point 50 at 0 0 3";
    d.ok(&["build", text, "-o", "r.blend"]);
    // Only what the keys say is not told.
    let out = d.ok(&["edit", "r.blend", "Head: at 0 0 .74\nArm: at 2 0 1.5 scale 2"]);
    has(
        &out,
        &[
            "Head: location (0, 0, 0.77) -> (0, 0, 0.74)",
            "Arm: dimensions (0.3, 0.3, 0.3) -> (0.6, 0.6, 0.6); scale set (2, 2, 2)",
        ],
    );
    assert!(!out.contains("Arm: location"), "{out}");
    has(&out, &["'Arm' is animated: its keys for 'at' win over this"]);
    let out = d.ok(&["edit", "r.blend", "- Pane_*\n- PaneBack_*\nLight*: energy 9"]);
    has(
        &out,
        &["- PaneBack_1 .. PaneBack_12, Pane_1 .. Pane_12\n", "Key: light sun strength 3 -> light sun strength 9"],
    );
    // By kind, where nothing is called that.
    let out = d.ok(&["r.blend", "lights"]);
    has(&out, &["Key: light sun", "Point: light point 9W"]);
    assert_eq!(out.lines().count(), 2, "{out}");
}

#[test]
fn lights_and_colors_have_the_names_one_expects() {
    if no_blender() {
        return;
    }
    let d = Dir::new("names");
    let room = "Cup: cylinder r.1 h.2 #c22 rough .4 Red
Mug: cylinder r.1 h.2 at 1 0 0 Red
light sun 3
light point 100 at 0 0 3
light point 100 at 3 0 3";
    d.ok(&["build", room, "-o", "n.blend"]);
    let s = d.ok(&["n.blend"]);
    has(
        &s,
        &["Sun: light sun strength 3", "Point: light point 100W", "Point.001: light point", "Cup: mesh", "| mats Red"],
    );
    has(&s, &["  Red: BsdfPrincipled{Base Color=(0.604, 0.016, 0.016), Roughness=0.4}; 2 nodes <- Cup, Mug\n"]);
    let out = d.ok(&["edit", "n.blend", "Point*: energy 400\nSun: power 5\nMug: #3a6 | material Green\nCup: Green"]);
    has(
        &out,
        &[
            "Point, Point.001: light point 100W size 0.05 -> light point 400W size 0.05",
            "Sun: light sun strength 3 -> light sun strength 5",
        ],
    );
    has(&out, &["+ material Green", "Cup, Mug: materials Red -> Green"]);
    let two = d.no(&["build", "A: cube 1 #c22 Paint\nB: cube 1 #22c Paint", "-o", "two.blend"]);
    has(&two, &["line 2: material 'Paint' is #c22 and #22c here; to use the first, write only Paint"]);
}

#[test]
fn copies_take_colors_in_turn() {
    if no_blender() {
        return;
    }
    let d = Dir::new("turn");
    d.ok(&[
        "build",
        "material Oak: #8a5a2b rough .6
Ball_{1} x5: sphere r.2 step 1 0 0 #c33/Oak/#36c
Tile_{row}_{col} x4x3: cube .4x.4x.1 step .5 .5 0 at 0 3 0 #fff/#222
Car_{1} x3: cube 1x.5x.3 step 2 0 0 at 0 6 0
  Roof_{1}: cube .5x.5x.2 at 0 0 .25 #c33/#3a6
  Wheel: cylinder y r.1 h.1 at ±.3 ±.25 -.15 #111",
        "-o",
        "t.blend",
    ]);
    let s = d.ok(&["t.blend", "Ball_*", "Tile_*", "Roof_*"]);
    let mats: Vec<&str> = s.lines().map(|l| l.rsplit("mats ").next().unwrap()).collect();
    assert_eq!(mats[..5], ["c33", "Oak", "36c", "c33", "Oak"]);
    // Like a chessboard.
    assert_eq!(mats[5..17], ["fff", "222", "fff", "222", "222", "fff", "222", "fff", "fff", "222", "fff", "222"]);
    assert_eq!(mats[17..], ["c33", "3a6", "c33"]);
    has(&d.ok(&["t.blend"]), &["Tile_0_0 .. Tile_2_3 (12 objects)", "| mats fff / 222\n"]);
    let out = d.ok(&["edit", "t.blend", "Ball_*: #0f0/#00f"]);
    has(&out, &["Ball_1: materials c33 -> 0f0", "Ball_3: materials 36c -> 0f0", "Ball_4: materials c33 -> 00f"]);
    // A surface may stand before the colors or after them.
    d.ok(&["build", "Cup_{1} x3: cube 1 step 2 0 0 velvet #a33/#3a6\nTin_{1} x2: cube 1 step 2 0 0 at 0 3 0 metal #a33/#3a6 rough .2", "-o", "c.blend"]);
    let s = d.ok(&["c.blend", "Cup_*", "Tin_*"]);
    let mats: Vec<&str> = s.lines().map(|l| l.rsplit("mats ").next().unwrap()).collect();
    assert_eq!(mats, ["velvet #a33", "velvet #3a6", "velvet #a33", "metal #a33 rough .2", "metal #3a6 rough .2"]);
}

#[test]
fn a_drink_is_as_deep_when_an_edit_takes_it_to_cycles() {
    if no_blender() {
        return;
    }
    let d = Dir::new("deep");
    let glass = "G: cylinder r.04 h.09 at 0 0 .045 glass | shell .003 open top\n  Rye: fill .035 whisky";
    d.ok(&["build", glass, "-o", "a.blend"]);
    d.ok(&["edit", "a.blend", "scene cycles"]);
    d.ok(&["build", &format!("scene cycles\n{glass}"), "-o", "b.blend"]);
    let depth = |file| {
        let nodes = d.ok(&["nodes", file, "whisky"]);
        nodes.lines().find(|l| l.contains("VolumeAbsorption")).map(String::from)
    };
    assert!(depth("a.blend").is_some());
    assert_eq!(depth("a.blend"), depth("b.blend"));
}

#[test]
fn keys_that_are_different_are_said() {
    if no_blender() {
        return;
    }
    let d = Dir::new("keys");
    d.ok(&["build", "Fan: cube 1x.1x.1 | keys rot 1:0 61:360 linear loop", "-o", "f.blend"]);
    let out = d.ok(&["edit", "f.blend", "Fan: | keys rot 1:20 61:380 linear loop"]);
    has(&out, &["rotation_euler[2] 1:0 61:360 -> 1:20 61:380"]);
}

#[test]
fn files_made_by_an_edit_have_no_path_of_this_computer() {
    if no_blender() {
        return;
    }
    let d = Dir::new("private");
    d.ok(&["build", ROOM, "-o", "r.blend", "--render", "a.png", "--render-size", "64x36"]);
    let png = d.bytes("a.png");
    let name: &[u8] = b"blendpeek-edit-private";
    assert!(!png.windows(name.len()).any(|w| w == name), "the picture names the folder it was made in");
}
