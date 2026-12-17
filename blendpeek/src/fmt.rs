//! Compact number and value formatting shared by all text output.

/// Formats a float with at most 3 decimals and no trailing zeros: `1`, `0.5`, `-2.125`.
pub fn num(x: f64) -> String {
    num_prec(x, 3)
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

#[cfg(test)]
mod tests {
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
}
