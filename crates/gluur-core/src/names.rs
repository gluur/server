//! Names that strangers choose, such as that of a program or the comment of a key.

/// Leaves only what can be seen: letters and digits of all writings, and the signs of a keyboard without `"`, which we put around names. So
/// there is nothing in it that starts a new line, turns the direction of the text or hides something. At most `most` letters.
pub fn clean(text: &str, most: usize) -> String {
    let mut name = String::new();
    let mut count = 0;
    let mut gap = false;
    for c in text.chars() {
        if c.is_whitespace() {
            gap = count > 0;
            continue;
        }
        // These count as letters, but nobody sees them.
        let blank = matches!(c, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}');
        if c == '"' || blank || !(c.is_ascii_graphic() || c.is_alphanumeric()) {
            continue;
        }
        if gap && count + 1 < most {
            name.push(' ');
            count += 1;
        }
        gap = false;
        if count == most {
            break;
        }
        name.push(c);
        count += 1;
    }
    name.truncate(name.trim_end().len());
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_only_what_people_see() {
        for (given, shown) in [
            ("Claude Code", "Claude Code"),
            ("  Zo\u{eb}'s \t\n laptop ", "Zo\u{eb}'s laptop"),
            ("\u{5d0}\u{5d1}\u{5d2} 7", "\u{5d0}\u{5d1}\u{5d2} 7"),
            ("a\u{202e}b\u{2066}c\u{200b}d\u{feff}e\u{ad}", "abcde"),
            (
                "x\u{0}\u{1b}[31m\r\nstart: SSH is on",
                "x[31m start: SSH is on",
            ),
            ("Claude\" (token \"mine", "Claude (token mine"),
            ("\u{3164}\u{e000}\u{1f511}\u{2028}", ""),
            ("", ""),
        ] {
            assert_eq!(clean(given, 40), shown, "{given:?}");
        }
        assert_eq!(clean(&"n".repeat(5000), 32), "n".repeat(32));
        assert_eq!(clean("abc def", 4), "abcd");
        assert_eq!(clean("abc def", 5), "abc d");
    }
}
