/// Remove control characters that could mess up a terminal UI.
pub fn sanitize_text(input: &str) -> String {
    input
        .chars()
        .filter_map(|c| {
            if c.is_control() {
                if matches!(c, '\n' | '\r' | '\t') {
                    Some(' ')
                } else {
                    None
                }
            } else {
                Some(c)
            }
        })
        .collect()
}

pub fn truncate(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (i, ch) in input.chars().enumerate() {
        if i >= max_chars {
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_replaces_common_whitespace_controls() {
        let s = "a\nb\rc\td\u{0007}e";
        assert_eq!(sanitize_text(s), "a b c de");
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        let s = "你好世界";
        assert_eq!(truncate(s, 2), "你好");
    }
}
