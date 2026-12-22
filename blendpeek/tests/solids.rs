//! Parts made of steps: `add`, `cut`, `keep`, `hole`, `bevel`, `shell`, `mirror`. Each line is built
//! and compared with what the report says about its size, pieces and holes. Needs Blender.

use std::path::PathBuf;
use std::process::Command;

use blendpeek::build;

/// Builds all lines at once and returns the notes and the report.
fn built(test: &str, lines: &[(&str, &str)]) -> Option<String> {
    if build::find_blender(None).is_err() {
        eprintln!("skipped: Blender is not installed here");
        return None;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("blendpeek-solids-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = lines.iter().map(|l| l.0).collect::<Vec<_>>().join("\n");
    let out = Command::new(env!("CARGO_BIN_EXE_blendpeek"))
        .args(["build", src.as_str(), "-o", "s.blend", "--force"])
        .current_dir(&dir)
        .output()
        .expect("run blendpeek");
    let _ = std::fs::remove_dir_all(&dir);
    let said = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).replace("\r\n", "\n")).concat();
    assert!(out.status.success(), "{said}");
    Some(said)
}

#[test]
fn ready_made_shapes_keep_the_size_they_are_given() {
    check(
        "ready",
        &[
            // The tops of the boards are at height 0, so that things stand on them.
            ("A: planks 2x1x.04 wide .2 gap .004", "x -1..1, y -0.5..0.5, z -0.04..0"),
            ("B: planks y 1x2 at 3 0 0 wide .25 long 2", "x 2.5..3.5, y -1..1, z -0.02..0"),
            (
                "C: planks 1x1x.05 at 5 0 0 wide .5 long 5 | cut cylinder r.2 h1 at 5 .25 0",
                "x 4.5..5.5, y -0.5..0.5, z -0.05..0; closed, 3 pieces, 1 hole through",
            ),
            ("D: book .16x.23x.03 at 7 0 .015", "x 6.92..7.08, y -0.115..0.115, z 0..0.03"),
            // The size of a room is the space in it; its walls go a bit below the floor.
            (
                "E: room 4x3x2.5 at 11 0 0 | cut cube .6x1x1 at 9 0 1.2",
                "x 8.85..13.15, y -1.65..1.65, z -0.1..2.65; closed, 1 piece, 1 hole through",
            ),
            ("F: room 4x3x2.5 at 17 0 0 wall .1 skirt 0", "x 14.9..19.1, y -1.6..1.6, z -0.1..2.6"),
            ("G: towel .26x.36x.05 at 20 0 0", "x 19.87..20.13, y -0.18..0.18, z 0..0.05"),
            ("H: napkin .2x.3 at 21 0 0", "x 20.9..21.1, y -0.15..0.15, z 0..0.01"),
        ],
    );
}

#[test]
fn pipes_get_thicker_and_thinner() {
    check(
        "taper",
        &[
            ("A: tube 0,0,0 2,0,0 r.1,.3,.05", "x 0..2, y -0.3..0.3, z -0.3..0.3"),
            // A corner is as thick as the pipe beside it.
            ("B: tube 0,0,0 1,0,0 1,1,0 r.1,.1 at 4 0 0", "x 4..5.1, y -0.1..1, z -0.1..0.1"),
            (
                "C: tube 0,0,0 1,0,0 r.05 .2 .05 at 8 0 0 | cut cube 1 at 8.5 0 .5",
                "x 8..9, y -0.2..0.2, z -0.2..0; closed, 1 piece",
            ),
            (
                "D: cube 1 at 0 5 0 | cut tube 0,0,-1 0,0,1 r.1,.3 at 0 5 0",
                "x -0.5..0.5, y 4.5..5.5, z -0.5..0.5; closed, 1 piece, 1 hole through",
            ),
        ],
    );
}

#[test]
fn flat_and_bent_things_keep_their_size() {
    check(
        "flat",
        &[
            ("A: tube 0,0,0 1,0,0 r.1x.02", "x 0..1, y -0.1..0.1, z -0.02..0.02"),
            ("B: tube 0,0,0 .5,0,0 1,0,0 r.02x.01,.1x.02,.02x.01 at 2 0 0", "x 2..3, y -0.1..0.1, z -0.02..0.02"),
            // Around an upright axis .4 behind it: its middle stays and its ends go back.
            (
                "C: cube .6x.01x.3 at 4 -.4 0 | wrap .4",
                "x 3.724..4.276, y -0.405..-0.289, z -0.15..0.15; closed, 1 piece",
            ),
            (
                "D: cube .6x.01x.3 at 6 .4 0 | wrap -.4",
                "x 5.724..6.276, y 0.289..0.405, z -0.15..0.15; closed, 1 piece",
            ),
            // It lies on the table, its handle to the left.
            ("E: spoon .14 at 8 0 0", "x 7.93..8.07, y -0.015..0.015, z 0..0.011"),
            ("F: fork .19 at 9 0 0", "x 8.905..9.095, y -0.012..0.012, z 0..0.014"),
            ("G: knife .22 at 10 0 0", "x 9.89..10.11, y -0.009..0.011, z 0..0.006"),
        ],
    );
}

#[test]
fn grooves_go_around_round_shapes() {
    check(
        "flute",
        &[
            ("A: cylinder r.2 h1 | flute 12 .02", "x -0.2..0.2, y -0.2..0.2, z -0.5..0.5; closed, 1 piece"),
            (
                "B: lathe 0,0 .1,0 .1,.3 .09,.3 .09,.01 0,.01 at 1 0 0 | flute 24 .003 from .05 to .2",
                "x 0.9..1.1, y -0.1..0.1, z 0..0.3; closed, 1 piece",
            ),
            // Many sides, and still no seam.
            ("D: sphere r.7 at 6 0 0 | flute 48 .05", "x 5.3..6.7, y -0.7..0.7, z -0.7..0.7; closed, 1 piece"),
            // Less than nothing: ribs.
            (
                "C: cylinder x r.2 h1 at 3 0 0 | flute 12 -.02",
                "x 2.5..3.5, y -0.214..0.214, z -0.214..0.214; closed, 1 piece",
            ),
        ],
    );
}

/// Every line of `lines` is a part and what the report has to say about it.
fn check(test: &str, lines: &[(&str, &str)]) {
    // The report has a line for each part only if there are few.
    for (i, some) in lines.chunks(8).enumerate() {
        let Some(said) = built(&format!("{test}{i}"), some) else { return };
        for (text, want) in some {
            let name = text.split([':', ' ', '{']).next().unwrap();
            let line = said.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no {name} in\n{said}"));
            assert_eq!(line.split_once(": ").unwrap().1, *want, "{text}\n{said}");
        }
    }
}

/// A size, closed and one piece, says little about walls: here the volume does.
#[test]
fn walls_and_drinks_have_the_right_volume() {
    if build::find_blender(None).is_err() {
        eprintln!("skipped: Blender is not installed here");
        return;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("blendpeek-volumes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let blendpeek = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_blendpeek")).args(args).current_dir(&dir).output().unwrap();
        let said = [&out.stdout, &out.stderr].map(|b| String::from_utf8_lossy(b).replace("\r\n", "\n")).concat();
        assert!(out.status.success(), "{said}");
        said
    };
    // A wall as thick as the rounding: many planes meet in one corner of the space inside.
    let text = "Box: prism -1.5,-1 1.5,-1 1,1 -1,1 h1.4 | bevel .1 seg 5 | shell .1 open top\n\
                Pot: lathe 0,0 .16,0 .2348,.1249 .146,.2498 at 72 .0815 .1543 scale .97 | bevel .0017 seg 3 bottom | shell .0055 open top\n\
                \x20 Drink: fill .2322\n\
                Bowl: lathe 0,0 1.2,0 (1.4571,.6702) 1.1545,1.3403 1.3253,2.0105 .8397,2.6807 at 8 0 0 | shell .1482 open top | noise .0222 size 1.5";
    blendpeek(&["build", text, "-o", "s.blend"]);
    let code = "for o in D.objects:\n    b = bmesh.new()\n    b.from_mesh(o.data)\n    \
                print(o.name, round(b.calc_volume(signed=True), 4), sum(len(e.link_faces) != 2 for e in b.edges))";
    let said = blendpeek(&["run", "s.blend", code]);
    let _ = std::fs::remove_dir_all(&dir);
    for (name, want) in [("Box", 1.58), ("Pot", 0.0024), ("Drink", 0.0268), ("Bowl", 4.35)] {
        let line = said.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no {name} in\n{said}"));
        let numbers: Vec<f64> = line.split(' ').skip(1).map(|n| n.parse().unwrap()).collect();
        assert!((numbers[0] / want - 1.0).abs() < 0.03 && numbers[1] == 0.0, "{name} should have {want}:\n{said}");
    }
}

#[test]
fn steps_make_what_they_say() {
    check(
        "steps",
        &[
            (
                "A: cube 2x1x.2 at 0 0 .1 | hole r.1 at ±.8 ±.3",
                "x -1..1, y -0.5..0.5, z 0..0.2; closed, 1 piece, 4 holes through",
            ),
            ("B: cube 1x1x1 at 3 0 .5 | shell .1 open top", "x 2.5..3.5, y -0.5..0.5, z 0..1; closed, 1 piece"),
            (
                "C: cube 1x1x1 at 6 0 .5 | shell .1 closed",
                "x 5.5..6.5, y -0.5..0.5, z 0..1; closed, 1 piece, 1 hollow inside",
            ),
            (
                "D: cylinder r.5 h1 at 9 0 .5 | keep cube 2x2x.5 at 9 0 .5",
                "x 8.5..9.5, y -0.5..0.5, z 0.25..0.75; closed, 1 piece",
            ),
            ("E: cube .5x1x1 at 12.5 0 .5 | mirror x 12", "x 11.25..12.75, y -0.5..0.5, z 0..1; closed, 2 pieces"),
            ("F: cube 1x1x1 at 15 0 .5 | hole r.1 depth .3", "x 14.5..15.5, y -0.5..0.5, z 0..1; closed, 1 piece"),
            // Turned and moved after a step, it is mirrored where it stands by then.
            (
                "I: cube 1x1x.1 at 24 0 0 | add cube .1x1x.1 at 0 0 .05 | rot 90 0 0 | move 0 -1 .5 | mirror y",
                "x 23.5..24.5, y -1.1..1.1, z 0..1; closed, 2 pieces",
            ),
            (
                "J: cube 1x1x1 at 27 1 .5 | cut cube .2x2x.2 at 0 0 .5 | mirror y | move 0 0 1",
                "x 26.5..27.5, y -1.5..1.5, z 1..2; closed, 2 pieces, 2 holes through",
            ),
            (
                "G: cube 1x1x1 at 18 0 .5 | bevel .1 seg 3 vertical",
                "x 17.5..18.5, y -0.5..0.5, z 0..1; closed, 1 piece",
            ),
            (
                "H: cube 1x1x.2 on 0 at 21 0 | add cylinder r.2 h1 on .2",
                "x 20.5..21.5, y -0.5..0.5, z 0..1.2; closed, 1 piece",
            ),
        ],
    );
}

#[test]
fn outlines_stand_up() {
    let gable = "x -0.5..0.5, y 0..1, z 0..1.5; closed, 1 piece, 1 hole through";
    check(
        "outlines",
        &[
            ("A: prism x 0,0 1,0 1,1 .5,1.5 0,1 h1 | hole r.1 at 0 .5 .5", gable),
            ("B: prism 0,0 1,0 1,1 .5,1.5 0,1 h1 x | hole r.1 at 0 .5 .5", gable),
            ("C: prism 0,0 1,0 1,1 .5,1.5 0,1 h1 rot 90 0 90 | hole r.1 at 0 .5 .5", gable),
            (
                "D: prism y 0,0 2,0 2,.1 0,.5 h.8 at 0 5 0 | hole r.1 at .4 0 .2",
                "x 0..2, y 4.6..5.4, z 0..0.5; closed, 1 piece, 1 hole through",
            ),
            // Without 'at', only the way it is pushed out comes from the first shape.
            (
                "E: cube 1.6x1.2x.1 at 3 0 .05 | add prism x -.3,.1 -.15,.1 .75,1.3 .6,1.3 h1.6",
                "x 2.2..3.8, y -0.6..0.75, z 0..1.3; closed, 1 piece",
            ),
            (
                "F: cube 1.6x1.2x.1 at 3 0 .05 | add prism -.3,.1 -.15,.1 .75,1.3 .6,1.3 h1.6 rot 90 0 90",
                "x 2.2..3.8, y -0.6..0.75, z 0..1.3; closed, 1 piece",
            ),
            (
                "G: lathe x 0,-1 .5,-1 .5,1 0,1 at 0 9 .5 | hole r.1",
                "x -1..1, y 8.5..9.5, z 0..1; closed, 1 piece, 1 hole through",
            ),
        ],
    );
}

#[test]
fn melted_parts_flow_into_each_other() {
    let lines = [
        // It stays as large as it was.
        ("A: cube .1 | add cube .04x.04x.1 at 0 0 .1 | melt .01", "x -0.05..0.05, y -0.05..0.05, z -0.05..0.15; closed, 1 piece"),
        // What is near each other grows together.
        ("B: sphere r.05 at 1 0 0 | add sphere r.05 at 1.105 0 0 | melt .02", "x 0.95..1.155, y -0.05..0.05, z -0.05..0.05; closed, 1 piece"),
        ("C: sphere r.05 at 2 0 0 | add sphere r.05 at 2.2 0 0 | melt .02", "x 1.95..2.25, y -0.05..0.05, z -0.05..0.05; closed, 2 pieces"),
        (
            "D: cylinder r.04 h.095 at 3 0 0 | shell .004 open top | add tube 3.038,0,.025 (3.078,0,0) 3.038,0,-.025 r.006 | melt .004",
            "x 2.96..3.084, y -0.04..0.04, z -0.047..0.047; closed, 1 piece, 1 hole through",
        ),
        ("E: cube .1 at 4 0 0 #a33 | add cube .1 at 4 0 .1 oak | melt .01 | cut sphere r.02 at 4 -.05 0", "x 3.95..4.05, y -0.05..0.05, z -0.05..0.15; closed, 1 piece"),
    ];
    check("melt", &lines);
    // The last two are found by Blender, once the shape is made.
    let blender = build::find_blender(None).is_ok();
    for (line, why, needs_blender) in [
        ("A: cube 1 | melt", "melt", false),
        ("A: cube 1 | melt 0", "melt can't use '0'; write how round", false),
        ("A: cube 1 | melt .1 soft", "melt can't use 'soft'", false),
        ("A: plane 1 | melt .1", "melt needs a closed shape", true),
        ("A: cube 4 | melt .001", "is too fine for a shape of this size; from 0.0", true),
    ] {
        if needs_blender && !blender {
            continue;
        }
        let out = Command::new(env!("CARGO_BIN_EXE_blendpeek"))
            .args(["build", line, "-o", "never.blend"])
            .current_dir(std::env::temp_dir())
            .output()
            .expect("run blendpeek");
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success() && said.contains(why), "{line}: {said}");
    }
}

#[test]
fn what_is_on_a_turned_part_turns_with_it() {
    check(
        "turned-parent",
        &[
            (
                "Board: cube 2x1x.1 at 0 0 0 rot 0 0 90 | bevel .01",
                "x -0.5..0.5, y -1..1, z -0.05..0.05; closed, 1 piece",
            ),
            ("Peg: cube .1x.1x.2 at .9 .4 .15 | parent Board", "x -0.45..-0.35, y 0.85..0.95, z 0.05..0.25"),
            (
                "Lean: cube 1x1x.1 at 5 0 0 rot 0 90 0 | hole r.1",
                "x 4.95..5.05, y -0.5..0.5, z -0.5..0.5; closed, 1 piece, 1 hole through",
            ),
            ("Top: cube .1 at 0 0 .1 | parent Lean", "x 5.05..5.15, y -0.05..0.05, z -0.05..0.05"),
            // Across the gap between two boards, not in it.
            ("Deck: planks x 2x1x.04 at 10 0 1 wide .5 gap .02", "x 9..11, y -0.5..0.5, z 0.96..1"),
            ("Box: cube .2 at 10 0 on Deck", "x 9.9..10.1, y -0.1..0.1, z 1..1.2"),
        ],
    );
    check(
        "scaled-parent",
        &[
            (
                "Half: cube 2x1x1 at 0 5 0 scale .5 | bevel .01",
                "x -0.5..0.5, y 4.75..5.25, z -0.25..0.25; closed, 1 piece",
            ),
            ("On: cube .2 at .8 0 .6 | parent Half", "x 0.35..0.45, y 4.95..5.05, z 0.25..0.35"),
            ("Twice: copy Half at 4 5 0 scale 2", "x 3..5, y 4.5..5.5, z -0.5..0.5"),
        ],
    );
}

#[test]
fn every_copy_of_a_parent_has_its_children() {
    let lines = [
        ("Car x3: cube 1x.5x.3 step 2 0 0", ""),
        ("Cabin: cube .4x.4x.3 at 0 0 .3 | cut cube .1x1x.1 at 0 0 .3 | parent Car", ""),
        ("Light: sphere r.02 at 0 0 .16 | parent Cabin", ""),
        ("Wheel x2: cylinder y r.1 h.05 at -.3 0 -.2 step .6 0 0 | add cube .6x.02x.02 at 0 0 -.2 | parent Car", ""),
    ];
    let Some(said) = built("children", &lines) else { return };
    for want in [
        "Cabin, Cabin.001, Cabin.002: 3 of 0.4x0.4x0.3 within x -0.2..4.2, y -0.2..0.2, z 0.15..0.45; closed, 1 piece, 1 hole through",
        "Light, Light.001, Light.002: 3 of 0.04x0.04x0.04 within x -0.02..4.02, y -0.02..0.02, z 0.44..0.48",
        "Wheel, Wheel.002, Wheel.004: 3 of 0.8x0.05x0.2 within x -0.4..4.4, y -0.025..0.025, z -0.3..-0.1; closed, 1 piece",
    ] {
        assert!(said.contains(want), "{want}\nnot in\n{said}");
    }
}

#[test]
fn noise_makes_hills_and_rocks() {
    check(
        "noise",
        &[
            // Exactly as high as it says, and flat in the middle.
            ("Hills: plane 40x40 | noise 3 size 12 clear 6", "x -20..20, y -20..20, z 0..3"),
            ("Block: cube 4x4x1 at 50 0 .5 | noise .5 top", "x 48..52, y -2..2, z 0..1.5; closed, 1 piece"),
            ("Disc: circle r5 at 70 0 0 | noise 1", "x 65..75, y -5..5, z 0..1"),
        ],
    );
    // The same text gives the same rock, and another name or seed another one.
    let rock = "icosphere r.4 flat | noise .2";
    let lines = [("A", ""), ("B", ""), ("B", " seed 2")].map(|(n, seed)| format!("{n}: {rock}{seed}"));
    let [a, b, c] = lines.each_ref().map(|l| built("rock", &[(l, "")]));
    let (Some(a), Some(b), Some(c), Some(again)) = (a, b, c, built("rock", &[(&lines[0], "")])) else { return };
    assert!(a.contains("closed, 1 piece") && a == again, "{a}{again}");
    let size = |s: &str| s.split_once(": x ").unwrap().1.to_string();
    assert!(size(&a) != size(&b) && size(&b) != size(&c), "{a}{b}{c}");
}

#[test]
fn turned_shapes_have_sides_of_their_own() {
    check(
        "turned",
        &[
            (
                "Pipe: cylinder x r.5 h2 at 0 5 0 | bevel .1 bottom | shell .1 open top",
                "x -1..1, y 4.5..5.5, z -0.5..0.5; closed, 1 piece",
            ),
            (
                "Shade: cone r.08 .02 h.12 at 0 0 .5 rot 0 -40 0 | shell .004 open bottom",
                "x -0.054..0.1, y -0.08..0.08, z 0.403..0.559; closed, 1 piece",
            ),
            (
                "Box: cube 2x1x1 at 5 0 1 rot 0 30 0 | bevel .1 vertical | shell .1 open top | hole z r.1",
                "x 3.884..6.116, y -0.5..0.5, z 0.067..1.933; closed, 1 piece, 1 hole through",
            ),
        ],
    );
}

/// An outline that can't be closed to the axis is a ring. What has no place of its own leans with the shape.
#[test]
fn rings_and_holes_go_the_way_that_is_meant() {
    let through = |size: &str, n: &str| format!("{size}; closed, 1 piece, {n} through");
    let disk = through("x -1.9..1.9, y -1.9..1.9, z -0.01..0.01", "1 hole");
    let pipe = through("x -0.5..0.5, y -0.5..0.5, z 0..1", "1 hole");
    let plate = through("x -1.9..1.9, y -1.789..1.789, z -0.659..0.659", "1 hole");
    check(
        "rings",
        &[
            ("Disk: lathe 1.2,-.01 1.9,-.01 1.9,.01 1.2,.01 | bevel .002", &disk),
            ("Pipe: lathe .5,0 .5,1 .3,1 .3,0 | bevel .01", &pipe),
            ("Drum: lathe 0,0 .5,0 .5,1 0,1 | bevel .01", "x -0.5..0.5, y -0.5..0.5, z 0..1; closed, 1 piece"),
            ("Cut: cylinder r1.9 h.02 rot 20 0 0 | cut cylinder r1.2 h.1", &plate),
            ("Hole: cylinder r1.9 h.02 rot 20 0 0 | hole r1.2", &plate),
            (
                "Wheel: cylinder r1 h.2 rot 90 0 0 | hole r.05 x6 ring .8 | cut cylinder r.3 h1",
                &through("x -1..1, y -0.1..0.1, z -1..1", "7 holes"),
            ),
            (
                "Rod: cylinder r.1 from 0 9 0 to 1 9 1 | hole r.08",
                &through("x -0.071..1.071, y 8.9..9.1, z -0.071..1.071", "1 hole"),
            ),
            (
                "L: prism y -1,-1 1,-1 1,-.6 -.6,-.6 -.6,1 -1,1 h1 | hole r.25 at .4 0 | hole x r.25 at -.8 0 .4",
                &through("x -1..1, y -0.5..0.5, z -1..1", "2 holes"),
            ),
        ],
    );
}

/// A hole that touches the edge of a plate stays open.
#[test]
fn holes_can_touch_an_edge() {
    // What is left between the hole and the edge has no thickness there.
    let plate = "x -1..1, y -0.5..0.5, z -0.1..0.1; closed, 1 piece";
    check(
        "touch",
        &[
            ("Round: cube 2x1x.2 | hole r.25 at .75 0", plate),
            ("Two: cube 2x1x.2 | hole r.25 at ±.25 0", &format!("{plate}, 1 hole through")),
            (
                "Funnel: cube 2x1x1.25 at 0.5 -1 0.5 | cut cone r0.25 0.55 h1.25 at 1 -1.25 0.5 | hole r.2 at 0 -1",
                "x -0.5..1.5, y -1.5..-0.5, z -0.125..1.125; closed, 1 piece, 1 hole through",
            ),
        ],
    );
}

/// Where a wall begins in line with the open side, the opening has an edge of its own.
#[test]
fn round_ends_leave_the_opening_free() {
    let pill = "x -0.5..2.5, y 0..1, z -0.5..0.5; closed, 1 piece";
    check(
        "pill",
        &[
            ("Slot: prism 0,0 2,0 (2.5,.5) 2,1 0,1 (-.5,.5) h1 | shell .1 open front", pill),
            ("Back: prism 0,0 2,0 (2.5,.5) 2,1 0,1 (-.5,.5) 0,0 h1 | shell .1 open front | cut cube 1.7x.2x.7 at 1 0 0", pill),
            ("Pot: lathe 0,0 .5,0 (.7,.2) .5,.4 0,.4 | shell .03 open top", "x -0.7..0.7, y -0.7..0.7, z 0..0.4; closed, 1 piece"),
            // A round rim that is a little higher than the flat top inside it
            (
                "Rim: lathe 0,0 .12,0 (.128,.002) .132,.012 .178,.29 .192,.29 (.199,.293) .2,.3 .205,.35 (.204,.357) .197,.358 \
                 at 3 0 0 | shell .014 open top | bevel .003 seg 3 top",
                "x 2.794..3.206, y -0.206..0.206, z 0..0.359; closed, 1 piece",
            ),
            ("Loop: tube 0,0,0 1,0,0 1,1,0 0,1,0 0,0,0 r.05 | cut cube .5 at .5 .5 9", "x -0.035..1.035, y -0.035..1.035, z -0.05..0.05; closed, 1 piece, 1 hole through"),
        ],
    );
}

#[test]
fn thin_walls_follow_an_outline_of_any_scale() {
    let cup = "lathe 0,0 .032,0 (.0268,.0109) .0418,.0219 .0404,.0328 .0475,.0437";
    let lines = [
        (
            format!("A: {cup} | shell .0022 open top"),
            "x -0.0475..0.0475, y -0.0475..0.0475, z 0..0.0437; closed, 1 piece",
        ),
        (
            format!("B: {cup} at 1 0 0 scale 2 | shell .0022 open top floor .01"),
            "x 0.905..1.095, y -0.095..0.095, z 0..0.087; closed, 1 piece",
        ),
    ];
    check("walls", &lines.iter().map(|l| (l.0.as_str(), l.1)).collect::<Vec<_>>());
}

#[test]
fn heights_count_from_what_it_stands_on() {
    let mug = "cylinder r.4 h1 at -6 -8 on 0 | shell .05 open top | add tube";
    let around = format!("Mug: {mug} .38,0,.3 (.7,0,.5) .38,0,.7 r.05");
    let there = format!("Cup: {mug} -5.62,-8,.3 (-5.3,-8,.5) -5.62,-8,.7 r.05");
    let size = "x -6.4..-5.251, y -8.4..-7.6, z 0..1; closed, 1 piece, 1 hole through";
    check(
        "heights",
        &[
            (&around, size),
            (&there, size),
            ("Post: cube .2x.2x2 at 0 0 1 on 0", "x -0.1..0.1, y -0.1..0.1, z 0..2"),
            ("Leg: cylinder r.05 from 1 0 0 to 1 0 2 on 0", "x 0.95..1.05, y -0.05..0.05, z 0..2"),
            (
                "Pile: cube 1x1x.2 at 3 0 on 0 | add cube .8x.8x.2 at 3 0 .3",
                "x 2.5..3.5, y -0.5..0.5, z 0..0.4; closed, 1 piece",
            ),
            (
                "Tower: cube 1x1x.2 at 5 0 on 0 | add cube .8x.8x.2 at 5 0 on .2 x3 step 0 0 .2",
                "x 4.5..5.5, y -0.5..0.5, z 0..0.8; closed, 1 piece",
            ),
            ("Hat: cube 2 at 8 0 1 | add sphere r.3 at 0 0 1", "x 7..9, y -1..1, z 0..2.3; closed, 1 piece"),
        ],
    );
}

#[test]
fn what_goes_through_reaches_everything() {
    let cube = "x -0.5..0.5, y 4.5..5.5, z 0..1; closed, 1 piece, 1 hole through";
    check(
        "through",
        &[
            ("A: cube 1 at 0 5 .5 | hole y r.1 at 0 0 .5", cube),
            ("B: cube 1 at 0 5 .5 | hole y r.1 at 0 4 .5", cube),
            ("C: cube 1 at 0 5 .5 | cut cylinder r.1", cube),
            ("D: cube 1 at 0 5 .5 | cut cylinder r.1 rot 90 0 0 at 0 0 .5", cube),
            ("E: cube 1 at 0 5 .5 | cut cylinder r.1 x at 9 5 .5", cube),
            ("F: cube 1 at 0 5 .5 | hole .2x.2 at 0 5 -9", cube),
        ],
    );
}

#[test]
fn copies_that_the_steps_are_about_together_are_one_solid() {
    check(
        "copies",
        &[
            // A seat on two supports, whatever the order.
            (
                "Bench: cube .1x.6x.5 at ±1.15 0 .25 | cut cube .2x.4x.4 at ±1.15 0 .1 | add cube 2.8x.6x.1 at 0 0 .5",
                "x -1.4..1.4, y -0.3..0.3, z 0..0.55; closed, 1 piece",
            ),
            (
                "Fence: cube .1x.02x1 on 0 at 0 3 x10 step .2 0 0 | add cube 2x.02x.1 at .9 3 .7",
                "x -0.1..1.9, y 2.99..3.01, z 0..1; closed, 1 piece",
            ),
            // Each with its own.
            (
                "Feet: cube .1x.6x.5 at ±1.15 6 .25 | add cube .3x.6x.05 at ±1.15 6 0",
                "x -1.3..1.3, y 5.7..6.3, z -0.025..0.5; closed, 2 pieces",
            ),
            // Named one by one, or about the first copy only: they stay copies.
            (
                "Foot_{1}: cube .1x.6x.5 at ±1.15 9 .25 | add cube .3x.6x.05 at ±1.15 9 0",
                "2 of 0.3x0.6x0.525 within x -1.3..1.3, y 8.7..9.3, z -0.025..0.5; closed, 1 piece",
            ),
            (
                "Trim: cube 1x.1x1 at ±1.2 12 .5 | cut cube .8x.2x.8 at 1.2 12 .5",
                "2 of 1x0.1x1 within x -1.7..1.7, y 11.95..12.05, z 0..1; closed, 1 piece, 1 hole through",
            ),
            (
                "Bolt: cylinder r.1 h.3 at 0 15 1 x6 ring 1 | add cylinder r.2 h.05 at 0 15 1.15",
                "6 of 0.4x0.4x0.325 within x -1.2..1.2, y 13.934..16.066, z 0.85..1.175; closed, 1 piece",
            ),
            (
                "Wheel: cylinder r.3 h.1 y at ±.2 18 .3 | add cylinder r.1 h.3 y",
                "2 of 0.6x0.3x0.6 within x -0.5..0.5, y 17.85..18.15, z 0..0.6; closed, 1 piece",
            ),
        ],
    );
}
