//! Compact number and value formatting shared by all text output.

/// Formats a float with at most 3 decimals and no trailing zeros: `1`, `0.5`, `-2.125`.
pub fn num(x: f64) -> String {
    num_prec(x, 3)
}

/// The same, but what would be nearly nothing keeps two digits: `0.0014`.
pub fn num_fine(x: f64) -> String {
    let small = x.abs() < 0.01 && x.abs() >= 1e-6;
    num_prec(x, if small { (1.0 - x.abs().log10().floor()) as usize } else { 3 })
}

pub fn num_prec(x: f64, prec: usize) -> String {
    if !x.is_finite() {
        return format!("{x}");
    }
    let mut s = format!("{x:.prec$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".into();
    }
    s
}

pub fn vec3(v: &[f64]) -> String {
    format!("({})", v.iter().map(|&x| num(x)).collect::<Vec<_>>().join(", "))
}

/// Rounds for JSON so floats like 0.30000001192 come out as 0.3.
pub fn round6(x: f64) -> f64 {
    if !x.is_finite() {
        return 0.0;
    }
    let r = (x * 1e6).round() / 1e6;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

pub fn round_vec(v: &[f64]) -> Vec<f64> {
    v.iter().map(|&x| round6(x)).collect()
}

pub fn bytes_human(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{} {}", num_prec(v, 1), UNITS[u])
    }
}

/// `#RRGGBB` for a linear color (approximate sRGB transfer for readability).
pub fn hex_color(c: &[f64]) -> String {
    let to8 = |x: f64| {
        let x = x.clamp(0.0, 1.0);
        let s = if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        (s * 255.0).round() as u8
    };
    format!(
        "#{:02X}{:02X}{:02X}",
        to8(*c.first().unwrap_or(&0.0)),
        to8(*c.get(1).unwrap_or(&0.0)),
        to8(*c.get(2).unwrap_or(&0.0))
    )
}

/// Quotes a name only when needed to keep lists unambiguous.
pub fn q(name: &str) -> String {
    if name.is_empty()
        || name.contains([',', ';', '(', ')', '[', ']', '"'])
        || name.starts_with(' ')
        || name.ends_with(' ')
    {
        format!("{name:?}")
    } else {
        name.to_string()
    }
}

/// Whether these are four or more names that differ only in the number at their end.
pub fn numbered(names: &[String]) -> bool {
    let base = |n: &String| n.trim_end_matches(|c: char| !c.is_alphabetic()).to_string();
    names.len() > 3 && names.iter().all(|n| base(n) == base(&names[0]))
}

/// `Cube_0 .. Cube_8` for names that differ only in their numbers, whatever their order.
pub fn first_to_last(names: &[&String]) -> String {
    let mut names = names.to_vec();
    names.sort_by_key(|n| numbers(n));
    match names[..] {
        [a, .., b] => format!("{} .. {}", q(a), q(b)),
        _ => names.iter().map(|n| q(n)).collect(),
    }
}

/// The numbers at the end of a name: 2 and 3 of `Tile_2_3`.
fn numbers(name: &str) -> Vec<u64> {
    let end = &name[name.trim_end_matches(|c: char| !c.is_alphabetic()).len()..];
    end.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

/// `Cube`, `Cube_0 .. Cube_8`, `Table, Lamp`: names in few words.
pub fn name_range(names: &[String]) -> String {
    let stem = |n: &String| n.trim_end_matches(|c: char| !c.is_alphabetic()).to_string();
    // What to say, and how many names that is.
    let mut said: Vec<(String, usize)> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    for n in names {
        let s = stem(n);
        let all: Vec<&String> = names.iter().filter(|m| stem(m) == s).collect();
        if s.is_empty() || all.len() < 4 {
            said.push((q(n), 1));
        } else if !done.contains(&s) {
            let each: Vec<Vec<u64>> = all.iter().map(|n| numbers(n)).collect();
            let one = |v: &Vec<u64>| v.first().copied().unwrap_or(0);
            let (low, high) = (each.iter().map(one).min().unwrap_or(0), each.iter().map(one).max().unwrap_or(0));
            // Some of a row are not the whole row.
            let gaps = each.iter().all(|v| v.len() < 2) && high - low + 1 != all.len() as u64;
            let count = if gaps { format!(" ({})", all.len()) } else { String::new() };
            said.push((first_to_last(&all) + &count, all.len()));
            done.push(s);
        }
    }
    let list = |said: &[(String, usize)]| said.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(", ");
    match said.len() {
        0..=8 => list(&said),
        _ => format!("{} and {} more", list(&said[..6]), said[6..].iter().map(|s| s.1).sum::<usize>()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_numbers_keep_two_digits() {
        let all: Vec<_> = [0.0014, 0.0004012, -0.00056, 0.25, 1.5, 0.01, 0.0, 1e-9].map(super::num_fine).to_vec();
        assert_eq!(all, ["0.0014", "0.0004", "-0.00056", "0.25", "1.5", "0.01", "0", "0"]);
    }

    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(0.5), "0.5");
        assert_eq!(num(-0.0001), "0");
        assert_eq!(num(2.12549), "2.125");
        assert_eq!(num(1e6), "1000000");
        assert_eq!(bytes_human(1536), "1.5 KB");
        assert_eq!(bytes_human(10), "10 B");
        assert_eq!(hex_color(&[1.0, 0.0, 0.0]), "#FF0000");
        assert_eq!(q("Cube"), "Cube");
        assert_eq!(q("a, b"), "\"a, b\"");
    }

    #[test]
    fn many_names_are_short() {
        let said = |names: &[&str]| name_range(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(said(&["Cube"]), "Cube");
        assert_eq!(said(&["Leg", "Leg.001", "Leg.002"]), "Leg, Leg.001, Leg.002");
        assert_eq!(said(&["Leg", "Leg.001", "Leg.002", "Leg.003"]), "Leg .. Leg.003");
        assert_eq!(said(&["Leg", "Lamp", "Key, 2", "Leg.003"]), "Leg, Lamp, \"Key, 2\", Leg.003");
        let many: Vec<String> = "abcdefghi".chars().map(String::from).collect();
        assert_eq!(name_range(&many), "a, b, c, d, e, f and 3 more");
        // In the order of their numbers, not of their letters.
        assert_eq!(
            said(&["A_1", "A_10", "A_2", "A_3", "B", "C_7", "C_8", "C_9", "C_10"]),
            "A_1 .. A_10 (4), B, C_7 .. C_10"
        );
        assert_eq!(said(&["T_0_0", "T_0_1", "T_1_0", "T_1_1"]), "T_0_0 .. T_1_1");
    }
}
