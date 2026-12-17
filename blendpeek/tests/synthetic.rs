//! Hand-built .blend files in the old header variants (32-bit pointers,
//! big-endian), and damaged files: none of them may make blendpeek panic.

use std::path::PathBuf;

use blendpeek::file::BlendFile;
use blendpeek::model::Builder;
use blendpeek::text::{render, TextOpts};

/// Byte writer in the file's endianness.
struct W {
    big: bool,
    ptr: usize,
    out: Vec<u8>,
}

impl W {
    fn u16(&mut self, v: u16) {
        self.out.extend(if self.big { v.to_be_bytes() } else { v.to_le_bytes() });
    }
    fn i16(&mut self, v: i16) {
        self.u16(v as u16);
    }
    fn i32(&mut self, v: i32) {
        self.out.extend(if self.big { v.to_be_bytes() } else { v.to_le_bytes() });
    }
    fn f32(&mut self, v: f32) {
        self.i32(v.to_bits() as i32);
    }
    fn ptr(&mut self, v: u64) {
        if self.ptr == 4 {
            self.i32(v as i32);
        } else {
            self.out.extend(if self.big { v.to_be_bytes() } else { v.to_le_bytes() });
        }
    }
    fn bytes(&mut self, b: &[u8]) {
        self.out.extend(b);
    }
    fn align4(&mut self) {
        while !self.out.len().is_multiple_of(4) {
            self.out.push(0);
        }
    }
}

/// SDNA for `ID {next, prev, name[66], flag, us}` and `Object {id, loc[3], type, partype}`.
fn sdna(big: bool, ptr: usize) -> Vec<u8> {
    let names = ["*next", "*prev", "name[66]", "flag", "us", "id", "loc[3]", "type", "partype"];
    let id_size = 2 * ptr + 66 + 2 + 4;
    let types: [(&str, usize); 7] =
        [("char", 1), ("short", 2), ("int", 4), ("float", 4), ("void", 0), ("ID", id_size), ("Object", id_size + 16)];
    let mut w = W { big, ptr, out: Vec::new() };
    w.bytes(b"SDNANAME");
    w.i32(names.len() as i32);
    for n in names {
        w.bytes(n.as_bytes());
        w.bytes(&[0]);
    }
    w.align4();
    w.bytes(b"TYPE");
    w.i32(types.len() as i32);
    for (t, _) in types {
        w.bytes(t.as_bytes());
        w.bytes(&[0]);
    }
    w.align4();
    w.bytes(b"TLEN");
    for (_, len) in types {
        w.u16(len as u16);
    }
    w.align4();
    w.bytes(b"STRC");
    // (type, name) pairs refer to the tables above.
    let structs: [(u16, &[(u16, u16)]); 2] =
        [(5, &[(4, 0), (4, 1), (0, 2), (1, 3), (2, 4)]), (6, &[(5, 5), (3, 6), (1, 7), (1, 8)])];
    w.i32(structs.len() as i32);
    for (ty, fields) in structs {
        w.u16(ty);
        w.u16(fields.len() as u16);
        for &(t, n) in fields {
            w.u16(t);
            w.u16(n);
        }
    }
    w.out
}

/// A file with one empty object `Cube` at (1, 2, 3), in a legacy header variant.
fn legacy_file(big: bool, ptr: usize, version: &str) -> Vec<u8> {
    let mut w = W { big, ptr, out: Vec::new() };
    w.bytes(b"BLENDER");
    w.bytes(if ptr == 4 { b"_" } else { b"-" });
    w.bytes(if big { b"V" } else { b"v" });
    w.bytes(version.as_bytes());

    let mut ob = W { big, ptr, out: Vec::new() };
    ob.ptr(0);
    ob.ptr(0);
    let mut name = b"OBCube".to_vec();
    name.resize(66, 0);
    ob.bytes(&name);
    ob.i16(0);
    ob.i32(1);
    for v in [1.0, 2.0, 3.0] {
        ob.f32(v);
    }
    ob.i16(0); // type: empty
    ob.i16(0);

    let mut block = |code: &[u8; 4], sdna_nr: i32, old: u64, body: &[u8]| {
        w.bytes(code);
        w.i32(body.len() as i32);
        w.ptr(old);
        w.i32(sdna_nr);
        w.i32(1);
        w.bytes(body);
    };
    block(b"OB\0\0", 1, 0x1000, &ob.out);
    block(b"DNA1", 0, 0, &sdna(big, ptr));
    block(b"ENDB", 0, 0, &[]);
    w.out
}

fn summary_text(bytes: Vec<u8>) -> Result<String, String> {
    let len = bytes.len() as u64;
    let f = BlendFile::from_bytes(bytes, PathBuf::from("synthetic.blend"), len).map_err(|e| e.to_string())?;
    let s = Builder::new(&f, false).build();
    blendpeek::check::check(&s);
    let _ = serde_json::to_string(&s).unwrap();
    Ok(render(&s, &TextOpts { full: true, max_objects: 100 }))
}

/// Runs every other reader over a file too: node trees, raw dumps and diff.
fn exercise_all(bytes: Vec<u8>, against: &blendpeek::model::Summary) {
    let len = bytes.len() as u64;
    let Ok(f) = BlendFile::from_bytes(bytes, PathBuf::from("synthetic.blend"), len) else { return };
    let s = Builder::new(&f, false).build();
    let _ = render(&s, &TextOpts { full: true, max_objects: 100 });
    let _ = blendpeek::diff::render(&blendpeek::diff::diff(against, &s), against, &s);
    let ids = blendpeek::ids::Ids::collect(&f);
    let opts = blendpeek::show::ShowOpts { all: true, depth: 2, filters: Vec::new(), max_items: 50 };
    for e in ids.all.iter().take(24) {
        let mut sh = blendpeek::show::Shower::new(&ids, &opts);
        sh.walk(e.r, "", 2);
        let _ = (sh.to_text(), sh.to_json());
        if let Some(t) = if e.code == "NT" { Some(e.r) } else { e.r.deref("nodetree") } {
            let info = blendpeek::nodes::tree_info_with(t, true);
            let _ = blendpeek::nodes::tree_text(&info, "  ");
        }
    }
}

#[test]
fn legacy_header_variants() {
    for (big, ptr, version, label) in [
        (false, 4, "279", "Blender 2.79"),
        (true, 4, "249", "Blender 2.49"),
        (false, 8, "293", "Blender 2.93"),
        (true, 8, "300", "Blender 3.0"),
    ] {
        let bytes = legacy_file(big, ptr, version);
        let len = bytes.len() as u64;
        let f = BlendFile::from_bytes(bytes.clone(), PathBuf::from("synthetic.blend"), len).unwrap();
        assert!(f.warnings.is_empty(), "{:?}", f.warnings);
        assert_eq!((f.header.ptr_size, f.header.big_endian, f.header.format_version), (ptr, big, 0));
        let t = summary_text(bytes).unwrap();
        assert!(t.starts_with(&format!("synthetic.blend: {label}")), "{t}");
        assert!(t.contains("contains: 1 object"), "{t}");
        assert!(t.contains("Cube: empty, at (1, 2, 3)"), "{t}");
    }
}

#[test]
fn rejects_what_is_not_a_blend_file() {
    let err = |bytes: &[u8]| summary_text(bytes.to_vec()).unwrap_err();
    assert!(err(b"").contains("not a .blend file"));
    assert!(err(b"PK\x03\x04 a zip").contains("not a .blend file"));
    assert!(err(b"BLENDER-x279").contains("endianness"));
    assert!(err(b"BLENDER17-02v0600").contains("format version 2"));
    assert!(err(b"BLENDER-v279ENDB").contains("no SDNA"));
    assert!(err(&[0x28, 0xB5, 0x2F, 0xFD, 1, 2, 3]).contains("zstd"));
    assert!(err(&[0x1F, 0x8B, 8, 0, 0]).contains("gzip"));
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name);
    BlendFile::open(&path).unwrap().data
}

#[test]
fn truncated_files_do_not_panic() {
    let data = fixture_bytes("scene.blend");
    let mut cut = 0;
    while cut < data.len() {
        let _ = summary_text(data[..cut].to_vec());
        cut += data.len() / 61 + 1;
    }
    // Blender writes the struct definitions (DNA1) last, so a file cut short
    // cannot be decoded; only a missing end marker is survivable.
    let err = summary_text(data[..data.len() - 100].to_vec()).unwrap_err();
    assert!(err.contains("truncated"), "{err}");
    let len = data.len() as u64;
    let f = BlendFile::from_bytes(data[..data.len() - 32].to_vec(), PathBuf::from("cut.blend"), len).unwrap();
    assert_eq!(f.warnings, ["file has no end marker (ENDB); it may be truncated"]);
}

#[test]
fn corrupted_files_do_not_panic() {
    // BLENDPEEK_FUZZ="<rounds> <seed> <fixture>" runs a longer search.
    let env = std::env::var("BLENDPEEK_FUZZ").unwrap_or_default();
    let mut args = env.split_whitespace();
    let rounds: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(300);
    let seed0: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0x9E37_79B9_7F4A_7C15);
    let clean = fixture_bytes(args.next().unwrap_or("features.blend"));
    let clean_summary = {
        let f = BlendFile::from_bytes(clean.clone(), PathBuf::from("clean.blend"), 0).unwrap();
        Builder::new(&f, false).build()
    };
    let dna = {
        let f = BlendFile::from_bytes(clean.clone(), PathBuf::from("x.blend"), 0).unwrap();
        let b = f.blocks.iter().find(|b| &b.code == b"DNA1").unwrap();
        b.start..b.start + b.len
    };
    // A fixed-seed generator keeps failures reproducible.
    let mut seed = seed0.max(1);
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..rounds {
        let mut data = clean.clone();
        // Half the rounds damage the struct definitions, the rest anywhere.
        let range = if round % 2 == 0 { dna.clone() } else { 17..data.len() };
        for _ in 0..(1 + round % 7) * 3 {
            let at = range.start + (next() as usize) % (range.end - range.start);
            data[at] = match next() % 4 {
                0 => 0,
                1 => 0xFF,
                2 => data[at] ^ (1 << (next() % 8)),
                _ => next() as u8,
            };
        }
        if std::env::var_os("BLENDPEEK_FUZZ_TRACE").is_some() {
            eprintln!("round {round}");
        }
        if round % 4 == 3 {
            exercise_all(data, &clean_summary);
        } else {
            let _ = summary_text(data);
        }
    }
}
