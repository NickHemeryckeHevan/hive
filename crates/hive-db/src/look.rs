//! Questions that a person typed, for a tool that shows a database.

/// What came back, as text: what kind of thing each value is doesn't matter to a person.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    pub columns: Vec<String>,
    /// `None` is NULL.
    pub rows: Vec<Vec<Option<String>>>,
    /// There were more rows than asked for.
    pub more: bool,
}

/// The first word of a question, in capitals, without what is written before it as a comment.
pub(crate) fn first_word(sql: &str) -> String {
    let mut rest = sql.trim_start();
    loop {
        rest = if let Some(line) = rest.strip_prefix("--") {
            line.split_once('\n').map_or("", |(_, rest)| rest)
        } else if let Some(note) = rest.strip_prefix("/*") {
            note.split_once("*/").map_or("", |(_, rest)| rest)
        } else {
            break;
        }
        .trim_start();
    }
    let rest = rest.trim_start_matches(['(', ' ', '\n', '\t', '\r']);
    let word = rest.split(|c: char| !c.is_ascii_alphabetic()).next();
    word.unwrap_or_default().to_ascii_uppercase()
}

/// Without the `;` that people end with.
pub(crate) fn question(sql: &str) -> &str {
    sql.trim_end_matches(|c: char| c == ';' || c.is_whitespace())
}

/// A long value is cut off, so one picture in a table doesn't fill the page.
pub(crate) fn cut(text: String) -> String {
    const MOST: usize = 10_000;
    match text.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_question_starts_with() {
        assert_eq!(first_word("  select 1"), "SELECT");
        assert_eq!(first_word("-- why\n/* a; b */ (Select 1)"), "SELECT");
        assert_eq!(first_word("--"), "");
        assert_eq!(first_word("/* never ends"), "");
        assert_eq!(question("SELECT 1 ;\n; "), "SELECT 1");
    }
}
