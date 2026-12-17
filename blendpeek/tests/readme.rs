//! Every `$ blendpeek ...` example in README.md is run on the fixtures and
//! must print exactly what the README shows.

use std::path::Path;
use std::process::Command;

/// `(command line, expected output)` for each ```text block that starts with `$ `.
fn examples(readme: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut lines = readme.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "```text" {
            continue;
        }
        let block: Vec<&str> = lines.by_ref().take_while(|l| l.trim() != "```").collect();
        if let Some(cmd) = block.first().and_then(|l| l.strip_prefix("$ ")) {
            out.push((cmd.to_string(), block[1..].join("\n")));
        }
    }
    out
}

#[test]
fn readme_examples_match_real_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap();
    let examples = examples(&readme);
    assert!(examples.len() >= 6, "found only {} examples", examples.len());
    for (cmd, expected) in examples {
        let mut words = cmd.split_whitespace();
        assert_eq!(words.next(), Some("blendpeek"), "{cmd}");
        let out = Command::new(env!("CARGO_BIN_EXE_blendpeek"))
            .args(words)
            .current_dir(root.join("fixtures"))
            .output()
            .expect("run blendpeek");
        // Messages on stderr are shown after the output in the README.
        let actual = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let actual = actual.replace("\r\n", "\n").replace('\\', "/");
        assert_eq!(actual.trim_end(), expected.trim_end(), "README example `{cmd}` is out of date");
    }
}
