pub const TOOLS: &[(&str, &str)] = &[
    ("upper", "大写"),
    ("lower", "小写"),
    ("title", "词首大写"),
    ("trim", "整理空白"),
    ("nospaces", "移除空格"),
    ("singleline", "合并为单行"),
    ("sortlines", "按行排序"),
    ("dedup", "去除重复行"),
];

pub fn apply(tool: &str, text: &str) -> Result<String, String> {
    Ok(match tool {
        "upper" => text.to_uppercase(),
        "lower" => text.to_lowercase(),
        "title" => text
            .split_inclusive(char::is_whitespace)
            .map(|part| {
                let word = part.trim_end_matches(char::is_whitespace);
                let tail = &part[word.len()..];
                let lead = word.len() - word.trim_start_matches(['-', '_']).len();
                let rest = &word[lead..];
                if let Some(first) = rest.chars().next().filter(|c| c.is_alphanumeric()) {
                    format!(
                        "{}{}{}{}",
                        &word[..lead],
                        first.to_uppercase(),
                        rest[first.len_utf8()..].to_lowercase(),
                        tail
                    )
                } else {
                    part.to_owned()
                }
            })
            .collect(),
        "trim" => {
            let mut out = String::new();
            let mut horizontal = false;
            for c in text.trim().chars() {
                if c == ' ' || c == '\t' {
                    if !horizontal {
                        out.push(' ');
                    }
                    horizontal = true;
                } else {
                    horizontal = false;
                    out.push(c);
                }
            }
            out
        }
        "nospaces" => text
            .chars()
            .filter(|c| {
                !matches!(
                    *c,
                    ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
                        ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
                )
            })
            .collect(),
        "singleline" => {
            let mut out = String::new();
            let mut space = false;
            for c in text.chars() {
                if matches!(c, '\r' | '\n' | ' ') {
                    if !space {
                        out.push(' ');
                    }
                    space = true;
                } else {
                    out.push(c);
                    space = false;
                }
            }
            out.trim().to_owned()
        }
        "sortlines" => {
            let mut lines = text
                .split('\n')
                .map(|s| s.strip_suffix('\r').unwrap_or(s))
                .collect::<Vec<_>>();
            lines.sort_by_cached_key(|s| s.to_lowercase());
            lines.join("\n")
        }
        "dedup" => {
            let mut seen = std::collections::HashSet::new();
            text.split('\n')
                .map(|s| s.strip_suffix('\r').unwrap_or(s))
                .filter(|s| seen.insert(*s))
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return Err("未知本地文本工具".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_case_and_whitespace_tools_match_existing_behavior() {
        assert_eq!(apply("upper", "Straße 中文").unwrap(), "STRASSE 中文");
        assert_eq!(apply("lower", "HELLO 中文").unwrap(), "hello 中文");
        assert_eq!(
            apply("title", "hELLO wORLD 中文").unwrap(),
            "Hello World 中文"
        );
        assert_eq!(apply("trim", "  a\n b  ").unwrap(), "a\n b");
        assert_eq!(apply("trim", " a \t b ").unwrap(), "a b");
        assert_eq!(apply("nospaces", " a\t中\n文 ").unwrap(), "a\t中\n文");
        assert_eq!(apply("singleline", " a\r\nb\nc ").unwrap(), "a b c");
    }
    #[test]
    fn line_tools_preserve_content_and_reject_unknown_action() {
        assert_eq!(apply("sortlines", "z\na\nb").unwrap(), "a\nb\nz");
        assert_eq!(apply("dedup", "b\na\nb\n").unwrap(), "b\na\n");
        assert!(apply("cloud-ai", "x").is_err());
    }
}
