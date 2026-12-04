/// Split the redaction input into keywords: comma (ASCII or fullwidth) and
/// newline separated, trimmed, deduplicated, longest first so a keyword is
/// never partially masked by one of its own substrings.
pub fn parse_redact_keywords(raw: &str) -> Vec<String> {
    let mut keywords: Vec<String> = raw
        .split(|c| c == ',' || c == '，' || c == '\n')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    keywords.sort_by_key(|k| std::cmp::Reverse(k.chars().count()));
    keywords.dedup();
    let mut seen = std::collections::HashSet::new();
    keywords.retain(|k| seen.insert(k.clone()));
    keywords
}

/// Replace every (case-insensitive) occurrence of each keyword with `xxx`.
pub fn redact_text(text: &str, keywords: &[String]) -> String {
    keywords
        .iter()
        .filter(|k| !k.is_empty())
        .fold(text.to_string(), |acc, keyword| {
            replace_ci(&acc, keyword, "xxx")
        })
}

/// Case-insensitive literal replacement. Matches on full Unicode lowercase
/// equality so `Alice`, `ALICE`, and `alice` all mask with one keyword.
fn replace_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return haystack.to_string();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut rest = haystack;
    'outer: while !rest.is_empty() {
        if let Some(len) = ci_prefix_len(rest, &needle_lower) {
            out.push_str(replacement);
            rest = &rest[len..];
            continue 'outer;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// Byte length of a prefix of `text` whose lowercase form equals
/// `needle_lower`, or `None` when `text` does not start with the needle.
fn ci_prefix_len(text: &str, needle_lower: &[char]) -> Option<usize> {
    let mut expected = needle_lower.iter();
    let mut len = 0;
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            if expected.next() != Some(&lower) {
                return None;
            }
        }
        len += ch.len_utf8();
        if expected.len() == 0 {
            return Some(len);
        }
    }
    None
}
