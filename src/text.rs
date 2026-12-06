//! Text as people read it.

/// `text` with the invisible marks some apps put in it removed, such as the left-to-right mark before
/// "WhatsApp", and every run of spaces and line breaks made one space. That's how it's shown and matched.
pub fn plain(text: &str) -> String {
    let invisible = |c: &char| matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
    let visible: String = text.chars().filter(|c| !invisible(c)).collect();
    visible.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_invisible_marks_and_joins_lines() {
        assert_eq!(plain("\u{200E}WhatsApp"), "WhatsApp");
        assert_eq!(plain("Dear friends,\n\nsee you  soon"), "Dear friends, see you soon");
        assert_eq!(plain("Notes"), "Notes");
    }
}
