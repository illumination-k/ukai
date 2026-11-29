//! What the transcript's values read as in a pane.

use ukai_acp::{PastSession, Usage};

/// A past session's title, unless it has none worth showing.
pub fn session_label(past: &PastSession) -> Option<&str> {
    past.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
}

/// `2026-10-14T12:00:00Z` as `2026-10-14 12:00`; anything else as sent.
pub fn updated_label(updated_at: &str) -> String {
    let bytes = updated_at.as_bytes();
    let shaped = bytes.len() >= 16
        && [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':')]
            .into_iter()
            .all(|(at, byte)| bytes.get(at) == Some(&byte));
    // What an agent sends may hold a character that straddles a cut.
    match (updated_at.get(..10), updated_at.get(11..16)) {
        (Some(date), Some(time)) if shaped => format!("{date} {time}"),
        _ => updated_at.to_owned(),
    }
}

/// Short text for a usage report, e.g. `53k / 200k (27%) · $0.05`.
pub fn usage_label(usage: &Usage) -> String {
    let mut label = format!("{} / {}", tokens(usage.used), tokens(usage.size));
    if usage.size > 0 {
        let percent = (usage.used as f64 / usage.size as f64 * 100.0).round();
        label.push_str(&format!(" ({percent}%)"));
    }
    if let Some(cost) = &usage.cost {
        let amount = format!("{:.2}", cost.amount);
        match cost.currency.as_str() {
            "USD" => label.push_str(&format!(" · ${amount}")),
            currency => label.push_str(&format!(" · {amount} {currency}")),
        }
    }
    label
}

/// A token count rounded for display: `950`, `1.2k`, `53k`, `1.5M`.
pub(crate) fn tokens(count: u64) -> String {
    let (value, unit) = match count {
        0..1_000 => return count.to_string(),
        // Below 999.5k so rounding never shows `1000k`.
        1_000..999_500 => (count as f64 / 1_000.0, "k"),
        _ => (count as f64 / 1_000_000.0, "M"),
    };
    if value < 10.0 {
        let text = format!("{value:.1}");
        format!("{}{unit}", text.trim_end_matches(".0"))
    } else {
        format!("{}{unit}", value.round())
    }
}
