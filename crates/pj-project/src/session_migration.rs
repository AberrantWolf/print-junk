//! Old eframe saves emitted `PageStart` as bare RON enum variants, while the
//! compatibility deserializer accepts strings/booleans. Normalize only those
//! value tokens, never text inside strings, comments, raw strings, or field names.
pub(super) fn page_start_values(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut result = String::with_capacity(source.len());
    let mut cursor = 0;
    let mut copied = 0;
    while cursor < bytes.len() {
        if bytes[cursor..].starts_with(b"//") {
            cursor += 2;
            while cursor < bytes.len() && bytes[cursor] != b'\n' {
                cursor += 1;
            }
        } else if bytes[cursor..].starts_with(b"/*") {
            cursor += 2;
            let mut depth = 1;
            while cursor < bytes.len() && depth > 0 {
                if bytes[cursor..].starts_with(b"/*") {
                    depth += 1;
                    cursor += 2;
                } else if bytes[cursor..].starts_with(b"*/") {
                    depth -= 1;
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
        } else if bytes[cursor] == b'"' || bytes[cursor] == b'\'' {
            let quote = bytes[cursor];
            cursor += 1;
            while cursor < bytes.len() {
                match bytes[cursor] {
                    b'\\' => cursor = (cursor + 2).min(bytes.len()),
                    byte if byte == quote => {
                        cursor += 1;
                        break;
                    }
                    _ => cursor += 1,
                }
            }
        } else if bytes[cursor] == b'r' && bytes.get(cursor + 1) == Some(&b'#') {
            let start = cursor;
            cursor += 1;
            while bytes.get(cursor) == Some(&b'#') {
                cursor += 1;
            }
            let hashes = cursor - start - 1;
            if bytes.get(cursor) == Some(&b'"') {
                cursor += 1;
                while cursor < bytes.len() {
                    if bytes[cursor] == b'"'
                        && bytes
                            .get(cursor + 1..cursor + 1 + hashes)
                            .is_some_and(|tail| tail.iter().all(|byte| *byte == b'#'))
                    {
                        cursor += 1 + hashes;
                        break;
                    }
                    cursor += 1;
                }
            }
        } else if bytes[cursor].is_ascii_alphabetic() || bytes[cursor] == b'_' {
            let start = cursor;
            cursor += 1;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
            {
                cursor += 1;
            }
            let word = &source[start..cursor];
            if matches!(word, "continue" | "next" | "recto" | "verso")
                && !source[cursor..].trim_start().starts_with(':')
            {
                result.push_str(&source[copied..start]);
                result.push('"');
                result.push_str(word);
                result.push('"');
                copied = cursor;
            }
        } else {
            cursor += 1;
        }
    }
    result.push_str(&source[copied..]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rewrites_values_not_source_text_or_comments() {
        let old = r###"(value: Some(recto), next: verso, title: "recto \" next", raw: r##"verso " next"##, /* recto /* verso */ next */ other: continue)"###;
        let expected = r###"(value: Some("recto"), next: "verso", title: "recto \" next", raw: r##"verso " next"##, /* recto /* verso */ next */ other: "continue")"###;
        assert_eq!(page_start_values(old), expected);
    }
}
