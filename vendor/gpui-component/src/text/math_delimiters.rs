//! TeX delimiter compatibility, ported from Wisp UI text formatting.
//! Code fences and code spans must remain literal.
pub(super) fn normalize(src: &str) -> std::borrow::Cow<'_, str> {
    if !src.contains("\\(") && !src.contains("\\[") {
        return std::borrow::Cow::Borrowed(src);
    }
    // Let CommonMark identify code, including indented blocks and fences
    // nested inside a quote/list. A line-prefix scan would rewrite their content.
    let Ok(root) = markdown::to_mdast(src, &markdown::ParseOptions::gfm()) else {
        return std::borrow::Cow::Borrowed(src);
    };
    fn code_ranges(node: &markdown::mdast::Node, ranges: &mut Vec<std::ops::Range<usize>>) {
        if matches!(
            node,
            markdown::mdast::Node::Code(_) | markdown::mdast::Node::InlineCode(_)
        ) {
            if let Some(position) = node.position() {
                ranges.push(position.start.offset..position.end.offset);
            }
        } else if let Some(children) = node.children() {
            for child in children {
                code_ranges(child, ranges);
            }
        }
    }
    let mut ranges = Vec::new();
    code_ranges(&root, &mut ranges);
    let mut out = String::with_capacity(src.len());
    let mut changed = false;
    let mut start = 0;
    for range in ranges {
        convert_math_spans(&src[start..range.start], &mut out, &mut changed);
        out.push_str(&src[range.clone()]);
        start = range.end;
    }
    convert_math_spans(&src[start..], &mut out, &mut changed);
    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(src)
    }
}

/// Rewrite `\(...\)` → `$...$` and `\[...\]` → `$$...$$` in one non-fenced
/// segment, skipping inline code spans. Unpaired delimiters pass through.
fn convert_math_spans(seg: &str, out: &mut String, changed: &mut bool) {
    let mut rest = seg;
    loop {
        let bt = find_unescaped(rest, "`");
        let par = find_unescaped(rest, "\\(");
        let brk = find_unescaped(rest, "\\[");
        let Some(pos) = [bt, par, brk].into_iter().flatten().min() else {
            out.push_str(rest);
            return;
        };
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if Some(pos) == bt {
            // Inline code span: copy verbatim through the matching backtick
            // run; an unmatched opener is literal text, keep scanning after it.
            let n = rest.chars().take_while(|&c| c == '`').count();
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            if let Some(end) = find_backtick_run(rest, n) {
                out.push_str(&rest[..end + n]);
                rest = &rest[end + n..];
            }
            continue;
        }
        let (close, wrap) = if Some(pos) == par {
            ("\\)", "$")
        } else {
            ("\\]", "$$")
        };
        let paired = find_unescaped(&rest[2..], close).filter(|&end| {
            // A blank line between the delimiters means this is not real math.
            let body = &rest[2..2 + end];
            !body.contains("\n\n") && !body.contains("\n\r\n")
        });
        match paired {
            Some(end) if !rest[2..2 + end].trim().is_empty() => {
                *changed = true;
                out.push_str(wrap);
                out.push_str(rest[2..2 + end].trim());
                out.push_str(wrap);
                rest = &rest[2 + end + 2..];
            }
            Some(end) => {
                out.push_str(&rest[..2 + end + 2]);
                rest = &rest[2 + end + 2..];
            }
            None => {
                out.push_str(&rest[..2]);
                rest = &rest[2..];
            }
        }
    }
}

fn find_unescaped(text: &str, marker: &str) -> Option<usize> {
    text.match_indices(marker).find_map(|(index, _)| {
        let backslashes = text[..index]
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'\\')
            .count();
        (backslashes % 2 == 0).then_some(index)
    })
}

fn find_backtick_run(s: &str, n: usize) -> Option<usize> {
    let mut from = 0;
    while let Some(p) = s[from..].find('`') {
        let at = from + p;
        let run = s[at..].chars().take_while(|&c| c == '`').count();
        if run == n {
            return Some(at);
        }
        from = at + run;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_math_delimiters_preserve_code_and_unpaired_input() {
        assert_eq!(
            normalize(r"值 \(x^2\) 和 \[\frac{1}{2}\]"),
            r"值 $x^2$ 和 $$\frac{1}{2}$$"
        );
        for source in [
            "```tex\n\\(x\\)\n```",
            "~~~\n\\[x\\]\n~~~",
            r"`\(x\)`",
            r"``a ` \[x\]``",
            r"未闭合 \(x",
            "\\[a\n\nb\\]",
            r"\( \)",
            r"\\(x\\)",
            "    \\(code\\)",
            "> ```tex\n> \\(code\\)\n> ```",
            "- example\n\n  ~~~tex\n  \\[code\\]\n  ~~~",
        ] {
            assert_eq!(normalize(source), source);
        }
        assert_eq!(normalize("`\\(code\\)` + \\(x\\)"), "`\\(code\\)` + $x$");
    }
}
