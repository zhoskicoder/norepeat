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
            ("Loop: tube 0,0,0 1,0,0 1,1,0 0,1,0 0,0,0 r.05 | cut cube .5 at .5 .5 9", "x -0.035..1.035, y -0.035..1.035, z -0.05..0.05; closed, 1 piece, 1 hole through"),
        ],
    );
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
