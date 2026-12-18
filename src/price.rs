//! What tokens cost at list price, and the calendar needed to see how long a chat was idle.
//! Prices are those of the Claude API in December 2026, in dollars for a million tokens.

/// Reading from the cache costs its own price for each model. Writing to it costs 1.25 times
/// the input price for five minutes and twice the input price for an hour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub read: f64,
    pub output: f64,
}

const PRICES: [(&str, f64, f64, f64); 12] = [
    ("fable-5-2", 8.0, 0.2, 40.0),
    ("fable-5-1", 10.0, 0.25, 50.0),
    ("fable-5", 10.0, 1.0, 50.0),
    ("opus-5-5", 4.0, 0.2, 20.0),
    ("opus-5", 5.0, 0.5, 25.0),
    ("opus-4", 5.0, 0.5, 25.0),
    ("sonnet-5-5", 2.0, 0.1, 10.0),
    ("sonnet-5", 2.0, 0.2, 10.0),
    ("sonnet-4", 3.0, 0.3, 15.0),
    ("haiku-5-5", 0.1, 0.01, 0.5),
    ("haiku-4-5", 1.0, 0.1, 5.0),
    ("haiku-4", 1.0, 0.1, 5.0),
];

/// The price of a model by its id, if it is a known one.
pub fn of(model: &str) -> Option<Price> {
    let found = PRICES.iter().find(|p| model.contains(p.0))?;
    Some(Price {
        input: found.1 / 1e6,
        read: found.2 / 1e6,
        output: found.3 / 1e6,
    })
}

/// Seconds since 1970 of a time like `2026-12-17T10:00:00.123Z`.
pub fn seconds(time: &str) -> Option<i64> {
    let n = |a: usize, b: usize| time.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    // Years that begin in March put the leap day at the end.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some(days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_models() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2026-12-17T10:00:00.123Z"), Some(1_797_501_600));
        assert_eq!(seconds("2024-02-29T23:59:59Z"), Some(1_709_251_199));
        assert_eq!(seconds("yesterday"), None);
        assert_eq!(of("claude-opus-5-5").unwrap().read, 0.2 / 1e6);
        assert_eq!(of("claude-opus-5-20260701").unwrap().read, 0.5 / 1e6);
        assert_eq!(of("claude-haiku-4-5-20251001").unwrap().output, 5.0 / 1e6);
        assert_eq!(of("<synthetic>"), None);
    }
}
