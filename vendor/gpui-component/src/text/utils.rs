const BULLETS: [&str; 5] = ["▪", "•", "◦", "‣", "⁃"];

/// Returns the prefix for a list item.
pub(super) fn list_item_prefix(ordinal: i128, ordered: bool, depth: usize) -> String {
    if ordered {
        // Markdown and Wisp's legacy list styles use decimal ordinals at every
        // depth. Widen before addition so a large HTML start cannot wrap.
        format!("{ordinal}. ")
    } else {
        let depth = depth.min(BULLETS.len() - 1);
        let bullet = BULLETS[depth];
        format!("{} ", bullet)
    }
}

/// HTML integer parsing, bounded to signed 64-bit attributes. Counters widen
/// before advancing so even boundary attributes retain their next ordinal.
pub(super) fn html_list_integer(raw: &str) -> Option<i64> {
    let raw = raw.trim_start_matches([' ', '\t', '\r', '\n', '\u{c}']);
    let sign = usize::from(raw.starts_with(['+', '-']));
    let digits = raw[sign..].bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0)
        .then(|| raw[..sign + digits].parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use crate::text::utils::list_item_prefix;

    #[test]
    fn native_list_prefix_preserves_start_zero_large_values_and_nested_decimals() {
        for depth in [0, 1, 2, 30] {
            assert_eq!(list_item_prefix(1, true, depth), "1. ");
            assert_eq!(list_item_prefix(8, true, depth), "8. ");
            assert_eq!(list_item_prefix(-2, true, depth), "-2. ");
            assert_eq!(list_item_prefix(0, true, depth), "0. ");
            assert_eq!(list_item_prefix(4294967296, true, depth), "4294967296. ");
            assert_eq!(list_item_prefix(27, true, depth), "27. ");
        }
        assert_eq!(list_item_prefix(1, false, 0), "▪ ");
        assert_eq!(list_item_prefix(1, false, 1), "• ");
        assert_eq!(list_item_prefix(1, false, 2), "◦ ");
        assert_eq!(list_item_prefix(1, false, 3), "‣ ");
        assert_eq!(list_item_prefix(1, false, 4), "⁃ ");
    }
}
