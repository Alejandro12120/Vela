//! Text that comes from a server or a disk, for display.

use std::borrow::Cow;

/// Whether `ch` draws nothing itself but changes how what is around it reads:
/// control characters, line breaks and the marks that set the text direction.
/// Letters of right-to-left scripts and the joiners of emoji are not.
pub fn is_hidden(ch: char) -> bool {
    ch.is_control()
        || matches!(ch,
            '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// `text` on one line, with every hidden character written out as its code,
/// such as `\u{202e}`. Only for display: an operation takes the original.
pub fn visible(text: &str) -> Cow<'_, str> {
    if !text.chars().any(is_hidden) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        if is_hidden(ch) {
            shown.extend(ch.escape_unicode());
        } else {
            shown.push(ch);
        }
    }
    Cow::Owned(shown)
}

/// [`visible`] for each line of a longer message, which keeps its lines.
pub fn visible_lines(text: &str) -> String {
    text.lines().map(visible).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters_show_and_ordinary_names_stay() {
        for (text, shown) in [
            ("a\nb\tc\r\0", r"a\u{a}b\u{9}c\u{d}\u{0}"),
            ("\u{1b}[31mred\u{7f}\u{9b}", r"\u{1b}[31mred\u{7f}\u{9b}"),
            ("photo\u{202e}gpj.exe", r"photo\u{202e}gpj.exe"),
            (
                "\u{202a}\u{202b}\u{202c}\u{202d}",
                r"\u{202a}\u{202b}\u{202c}\u{202d}",
            ),
            (
                "\u{2066}\u{2067}\u{2068}\u{2069}",
                r"\u{2066}\u{2067}\u{2068}\u{2069}",
            ),
            ("\u{200e}\u{200f}\u{61c}", r"\u{200e}\u{200f}\u{61c}"),
            ("a\u{2028}b\u{2029}", r"a\u{2028}b\u{2029}"),
        ] {
            assert_eq!(visible(text), shown);
        }
        for name in [
            "",
            "año nuevo.txt",
            "an\u{303}o",
            "報告書 최종.pdf",
            "👩‍💻🏳️‍🌈 🇪🇸.png",
            "تقرير.txt",
            "דוח שנתי.txt",
            "می‌خواهم",
            r"C:\dir\u{202e}",
            "soft\u{ad}hyphen\u{a0}space",
        ] {
            assert!(matches!(visible(name), Cow::Borrowed(same) if same == name));
        }
        assert_eq!(
            visible_lines("Bad\u{202e}key\r\n\tClosed\n"),
            "Bad\\u{202e}key\n\\u{9}Closed"
        );
    }
}
