//! Width-aware text helpers.

use chrono::{DateTime, Datelike, Local, TimeZone};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Truncate to `width` display columns, adding an ellipsis when cut.
pub fn fit(text: &str, width: usize, ellipsis: &str) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let ellipsis_width = ellipsis.width();
    if width <= ellipsis_width {
        return text.chars().take(width).collect();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - ellipsis_width {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push_str(ellipsis);
    out
}

/// Truncate then pad with spaces to exactly `width` columns.
pub fn pad(text: &str, width: usize, ellipsis: &str) -> String {
    let mut out = fit(text, width, ellipsis);
    let used = out.width();
    if used < width {
        out.push_str(&" ".repeat(width - used));
    }
    out
}

/// Replace control characters and collapse whitespace for single-line display.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Wrap one paragraph line at word boundaries to `width` columns.
pub fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let line = line.replace('\t', "    ");
    if line.width() <= width {
        return vec![line];
    }
    let indent: String = line.chars().take_while(|c| *c == ' ').collect();
    let mut rows: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for word in line.split_inclusive(' ') {
        let w = word.width();
        if used + word.trim_end().width() > width && used > 0 {
            rows.push(current.trim_end().to_string());
            current = String::new();
            used = 0;
        }
        if w > width {
            // A single token wider than the line is split by characters.
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if used + cw > width {
                    rows.push(std::mem::take(&mut current));
                    used = 0;
                }
                current.push(c);
                used += cw;
            }
        } else {
            current.push_str(word);
            used += w;
        }
    }
    if !current.is_empty() || rows.is_empty() {
        rows.push(current.trim_end().to_string());
    }
    let _ = indent;
    rows
}

/// Wrap a whole text block, preserving blank lines.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    text.lines().flat_map(|l| wrap_line(l, width)).collect()
}

/// Compact list date: time today, "Mon 12" this week-ish, else date.
pub fn short_date(timestamp: i64, now: DateTime<Local>) -> String {
    let Some(date) = Local.timestamp_opt(timestamp, 0).single() else {
        return String::new();
    };
    if date.date_naive() == now.date_naive() {
        date.format("%H:%M").to_string()
    } else if date.year() == now.year() {
        date.format("%b %d").to_string()
    } else {
        date.format("%Y-%m-%d").to_string()
    }
}

pub fn full_date(timestamp: i64) -> String {
    Local
        .timestamp_opt(timestamp, 0)
        .single()
        .map(|d| d.format("%a, %d %b %Y %H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_by_display_width() {
        assert_eq!(fit("hello", 10, "…"), "hello");
        assert_eq!(fit("hello world", 8, "…"), "hello w…");
        assert_eq!(fit("日本語日本語", 7, "…"), "日本語…");
        assert_eq!(pad("ab", 5, "…"), "ab   ");
        assert_eq!(pad("日本", 5, "…").width(), 5);
        assert_eq!(fit("abc", 0, "…"), "");
    }

    #[test]
    fn wraps_words_and_long_tokens() {
        assert_eq!(
            wrap_line("the quick brown fox", 10),
            vec!["the quick", "brown fox"]
        );
        let rows = wrap_line(&"x".repeat(25), 10);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.width() <= 10));
        assert_eq!(wrap_text("a\n\nb", 5), vec!["a", "", "b"]);
        assert!(
            wrap_text("日本語の文章がここに続きます", 8)
                .iter()
                .all(|r| r.width() <= 8)
        );
    }

    #[test]
    fn formats_dates_relative_to_now() {
        let now = Local.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();
        let today = Local
            .with_ymd_and_hms(2026, 6, 15, 8, 5, 0)
            .unwrap()
            .timestamp();
        let earlier = Local
            .with_ymd_and_hms(2026, 3, 2, 8, 5, 0)
            .unwrap()
            .timestamp();
        let old = Local
            .with_ymd_and_hms(2020, 3, 2, 8, 5, 0)
            .unwrap()
            .timestamp();
        assert_eq!(short_date(today, now), "08:05");
        assert_eq!(short_date(earlier, now), "Mar 02");
        assert_eq!(short_date(old, now), "2020-03-02");
    }
}
