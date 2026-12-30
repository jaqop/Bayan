//! The lines the last command printed, as a list in the command palette: the
//! query leaves only the lines that hold it.

use crate::PaletteRow;

/// The newest lines of the output that are listed. The rest stays in the
/// scrollback, where the ordinary search reaches it.
pub const LINES: usize = 5000;
/// Rows drawn at once. Copying takes every match, drawn or not.
const ROWS: usize = 500;

type Holds = Box<dyn Fn(&str) -> bool>;

/// Does a line hold the query? Capitals only count in a regular expression
/// that has some. `None` for an expression that does not parse.
fn matcher(query: &str) -> Option<Holds> {
    let (needle, regex) = crate::global_query_mode(query);
    if regex {
        let lower = !needle.chars().any(char::is_uppercase);
        let re = regex::RegexBuilder::new(needle)
            .case_insensitive(lower)
            .size_limit(1 << 20)
            .build()
            .ok()?;
        return Some(Box::new(move |line| re.is_match(line)));
    }
    let needle = needle.to_lowercase();
    Some(Box::new(move |line| line.to_lowercase().contains(&needle)))
}

/// Every line that holds the query, one under the other, for the clipboard.
pub fn text(lines: &[(PaletteRow, String)], query: &str) -> String {
    let Some(holds) = matcher(query) else {
        return String::new();
    };
    let held: Vec<&str> = (lines.iter().map(|(_, line)| line.as_str()))
        .filter(|line| holds(line))
        .collect();
    held.join("\n")
}

/// The list: a row that copies what is listed, then the lines themselves.
pub fn rows(lines: &[(PaletteRow, String)], query: &str) -> Vec<(PaletteRow, String)> {
    let Some(holds) = matcher(query) else {
        return Vec::new();
    };
    let held: Vec<_> = lines.iter().filter(|(_, line)| holds(line)).collect();
    if held.is_empty() {
        return Vec::new();
    }
    let copy = format!("{} ({})", crate::tr("نسخ", "Copy"), held.len());
    let shown = held.into_iter().take(ROWS);
    std::iter::once((PaletteRow::CopyOutputLines(query.to_string()), copy))
        .chain(shown.map(|(row, line)| (row.clone(), crate::link::preview(line, 160))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<(PaletteRow, String)> {
        ["ok one", "", "Error: two", "warning", "error: three"]
            .iter()
            .enumerate()
            .map(|(i, line)| (PaletteRow::OutputLine(i as u64), line.to_string()))
            .collect()
    }

    #[test]
    fn only_the_lines_that_hold_the_query_are_listed_and_copied() {
        let found = rows(&lines(), "error");
        assert!(found[0].0 == PaletteRow::CopyOutputLines("error".into()));
        assert!(found[0].1.ends_with("(2)"), "{}", found[0].1);
        assert!(found[1].0 == PaletteRow::OutputLine(2));
        assert_eq!(found[2].1, "error: three");
        assert_eq!(found.len(), 3, "letters in order are not enough");
        assert_eq!(text(&lines(), "error"), "Error: two\nerror: three");
        assert_eq!(text(&lines(), "re:^Error|^ok"), "ok one\nError: two");
        assert!(rows(&lines(), "nothing").is_empty());
        assert!(rows(&lines(), "re:(").is_empty(), "not an expression");
        assert_eq!(rows(&lines(), "").len(), 6);
    }

    #[test]
    fn a_long_output_is_copied_whole_though_not_drawn_whole() {
        let many: Vec<_> = (0..ROWS as u64 + 100)
            .map(|i| (PaletteRow::OutputLine(i), format!("line {i}")))
            .collect();
        assert_eq!(rows(&many, "line").len(), ROWS + 1);
        assert_eq!(text(&many, "line").lines().count(), ROWS + 100);
    }
}
