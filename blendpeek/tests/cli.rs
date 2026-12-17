//! The command line: output formats and exit codes (0 ok, 1 problems found, 2 errors).

use std::process::Command;

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_blendpeek"))
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run blendpeek");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn ok(args: &[&str]) -> String {
    let (code, out, err) = run(args);
    assert_eq!(code, 0, "{args:?}: {err}{out}");
    out
}

#[test]
fn summary_is_the_default_command() {
    let a = ok(&["fixtures/scene.blend"]);
    assert_eq!(a, ok(&["summary", "fixtures/scene.blend"]));
    assert!(a.starts_with("scene.blend: Blender 5.3"), "{a}");
}

#[test]
fn several_files_and_json() {
    let out = ok(&["summary", "fixtures/lib.blend", "fixtures/default.blend"]);
    assert!(out.contains("lib.blend: Blender 5.3") && out.contains("default.blend: Blender 5.3"), "{out}");

    let json: serde_json::Value = serde_json::from_str(&ok(&["fixtures/scene.blend", "--json"])).unwrap();
    assert_eq!(json["file"]["blender"], "5.3");
    assert_eq!(json["scenes"].as_array().unwrap().len(), 2);
    let pretty = ok(&["fixtures/scene.blend", "--pretty"]);
    assert!(pretty.starts_with("{\n"), "{pretty}");
}

#[test]
fn max_objects_collapses_long_collections() {
    let out = ok(&["fixtures/features.blend", "--max-objects", "3"]);
    assert!(out.contains("more objects"), "{out}");
}

#[test]
fn nodes_command() {
    let out = ok(&["nodes", "fixtures/nodes.blend", "Mixed"]);
    for line in [
        "material:Mixed (shader tree, 9 nodes, 1 frame, 10 links)",
        "  Principled BSDF: BsdfPrincipled | Roughness<-Math.Value, Base Color<-Mix.Result, Normal<-Bump.Normal (muted), Coat Weight<-Group.Fac, Metallic=1",
        "  Math: Math(MULTIPLY clamp) | Value[0]<-Noise Texture.Factor, Value[1]=2",
        "  Mix: Mix(RGBA MULTIPLY) | A<-Noise Texture.Color",
        "  Bump: Bump (muted) | Height<-Noise Texture.Factor",
        "  Frame: Frame \"Wear\"",
        "  Group: Group[Grime] | Amount=0.3",
    ] {
        assert!(out.contains(line), "missing {line:?} in:\n{out}");
    }
    // Reroutes are joined into the links they carry.
    assert!(!out.contains("Reroute"), "{out}");

    let all = ok(&["nodes", "fixtures/nodes.blend", "Mixed", "--all"]);
    assert!(all.contains("Mix: Mix(RGBA MULTIPLY) | A<-Noise Texture.Color, Factor=1, B=(0.5, 0.5, 0.5)"), "{all}");

    let ops = ok(&["nodes", "fixtures/nodes.blend", "Ops"]);
    assert!(ops.contains("interface: in [Geometry:Geometry, Threshold:Float=0.5] out [Geometry:Geometry]"), "{ops}");
    assert!(
        ops.contains("Compare: Compare(FLOAT GREATER_THAN) | A<-Separate XYZ.Z, B<-Group Input.Threshold"),
        "{ops}"
    );

    let world = ok(&["nodes", "fixtures/nodes.blend", "world:Studio"]);
    assert!(world.contains("Strength=2"), "{world}");
    let comp = ok(&["nodes", "fixtures/nodes.blend", "Comp"]);
    assert!(comp.contains("Glare"), "{comp}");

    let (code, _, err) = run(&["nodes", "fixtures/nodes.blend", "Nope"]);
    assert_eq!(code, 2);
    assert!(err.contains("Nope"), "{err}");
}

#[test]
fn show_and_dna() {
    let out = ok(&["show", "fixtures/scene.blend", "object:Hero", "loc"]);
    assert!(out.contains("loc = [0, 0, 3]"), "{out}");
    // Fields named on the command line print even when zero or null.
    let out = ok(&["show", "fixtures/scene.blend", "object:Hero", "rot", "parent"]);
    assert_eq!(out, "object:Hero (Object)\nparent = null\nrot = [0, 0, 0]\n");
    // Python names point at the stored names.
    let (code, _, err) = run(&["show", "fixtures/scene.blend", "object:Hero", "scale", "name"]);
    assert_eq!(code, 0);
    assert!(err.contains("no field 'scale' in Object; similar: size, dscale"), "{err}");
    assert!(err.contains("no field 'name' in Object; similar: id.name"), "{err}");
    let (_, _, err) = run(&["show", "fixtures/scene.blend", "object:Hero", "modifiers[0].levels"]);
    assert!(err.contains("add --depth 1"), "{err}");
    let out = ok(&["show", "fixtures/scene.blend", "object:Hero", "modifiers[0].levels", "-d", "1"]);
    assert!(out.contains("modifiers[0].levels = 2"), "{out}");
    let out = ok(&["dna", "fixtures/default.blend", "Object"]);
    assert!(out.starts_with("Object ("), "{out}");
}

#[test]
fn ids_command() {
    let out = ok(&["ids", "fixtures/features.blend"]);
    assert!(out.contains("materials (2): Packed, Spare (fake user)"), "{out}");
    assert!(out.contains("meshes (9): Cube, Cube.001"), "{out}");
    let linked = ok(&["ids", "fixtures/scene.blend"]);
    assert!(linked.contains("Boulder (from lib.blend), Tree (from lib.blend)"), "{linked}");
}

#[test]
fn check_exit_codes() {
    assert_eq!(run(&["check", "fixtures/default.blend"]).0, 0);
    // Warnings only: 0, or 1 with --strict.
    assert_eq!(run(&["check", "fixtures/lib.blend"]).0, 0);
    assert_eq!(run(&["check", "--strict", "fixtures/lib.blend"]).0, 1);
    let (code, out, _) = run(&["check", "fixtures/scene.blend"]);
    assert_eq!(code, 1);
    assert!(out.starts_with("scene.blend: 1 error, 1 warning, 0 notes\n"), "{out}");
    assert!(out.contains("error image:wood: file not found: //textures/wood.png"), "{out}");
    let out = run(&["check", "fixtures/features.blend"]).1;
    assert!(out.contains("modifier Boolean has no operand object or collection; it does nothing"), "{out}");
}

#[test]
fn deps_exit_codes() {
    let (code, out, _) = run(&["deps", "fixtures/scene.blend"]);
    assert_eq!(code, 0);
    assert!(out.contains("image wood: //textures/wood.png  MISSING"), "{out}");
    assert_eq!(run(&["deps", "--missing", "fixtures/scene.blend"]).0, 1);
    assert_eq!(run(&["deps", "--missing", "fixtures/default.blend"]).0, 0);
}

#[test]
fn diff_exit_codes() {
    let (code, out, _) = run(&["diff", "fixtures/scene.blend", "fixtures/scene_v2.blend", "--exit-code"]);
    assert_eq!(code, 1);
    assert!(out.contains("+ object Donut"), "{out}");
    assert_eq!(run(&["diff", "fixtures/scene.blend", "fixtures/scene_v2.blend"]).0, 0);
    let (code, out, _) = run(&["diff", "fixtures/scene.blend", "fixtures/scene.blend", "--exit-code"]);
    assert_eq!((code, out.trim()), (0, "no differences"));
}

#[test]
fn errors_exit_with_2() {
    let (code, _, err) = run(&["summary", "fixtures/does-not-exist.blend"]);
    assert_eq!(code, 2);
    assert!(err.contains("does-not-exist.blend"), "{err}");
    let (code, _, err) = run(&["summary", "Cargo.toml"]);
    assert_eq!(code, 2);
    assert!(err.contains("not a .blend file"), "{err}");
}
