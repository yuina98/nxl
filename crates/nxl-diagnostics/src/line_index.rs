//! A line table for one file's text, so a byte offset becomes a line and a column once.
//!
//! Two column currencies come out of the same table: the 1-based character count a diagnostic
//! renders, and the 0-based UTF-16 code-unit count a language server states. Building the
//! table is one pass over the text; a lookup after that is a binary search and a scan of the
//! one line it lands in.

/// The byte offset each line begins at, the first at zero.
pub struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        for (offset, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(offset as u32 + 1);
            }
        }
        LineIndex { starts }
    }

    /// The 0-based line an offset sits on: the last line that starts at or before it.
    fn line(&self, offset: u32) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(line) => line,
            Err(after) => after - 1,
        }
    }

    /// The 1-based line and character column a reader counts.
    pub fn line_col(&self, text: &str, offset: u32) -> (u32, u32) {
        let line = self.line(offset);
        let start = self.starts[line] as usize;
        let column = text[start..floor_boundary(text, offset)].chars().count() as u32;
        (line as u32 + 1, column + 1)
    }

    /// The 1-based line an offset sits on.
    pub fn line_of(&self, offset: u32) -> u32 {
        self.line(offset) as u32 + 1
    }

    /// The position LSP states: a 0-based line and a 0-based column in UTF-16 code units.
    pub fn position(&self, text: &str, offset: u32) -> (u32, u32) {
        let line = self.line(offset);
        let start = self.starts[line] as usize;
        let end = floor_boundary(text, offset);
        let units: usize = text[start..end].chars().map(char::len_utf16).sum();
        (line as u32, units as u32)
    }

    /// The byte offset a position names. A line past the last gives the end of the text, and
    /// a column past the line's content gives where the next line starts, so a client that
    /// sends a position after the final character still lands inside the file.
    pub fn offset(&self, text: &str, line: u32, character: u32) -> u32 {
        let Some(start) = self.starts.get(line as usize) else {
            return text.len() as u32;
        };
        let start = *start as usize;
        let end = self
            .starts
            .get(line as usize + 1)
            .map(|next| *next as usize)
            .unwrap_or(text.len())
            .min(text.len());
        let mut units = 0u32;
        for (index, character_) in text[start..end].char_indices() {
            if units >= character {
                return (start + index) as u32;
            }
            units += character_.len_utf16() as u32;
        }
        end as u32
    }
}

/// The largest character boundary at or before an offset. A span the compiler produced sits on
/// one; a position a client sent may not, since catching up counts UTF-16 units.
fn floor_boundary(text: &str, offset: u32) -> usize {
    let mut offset = (offset as usize).min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_one_based_and_columns_count_characters() {
        let text = "let a = 1\nlet b = 2\n";
        let index = LineIndex::new(text);
        assert_eq!(index.line_col(text, 0), (1, 1));
        assert_eq!(index.line_col(text, 10), (2, 1));
        assert_eq!(index.line_col(text, 14), (2, 5));
        assert_eq!(index.line_of(14), 2);
    }

    #[test]
    fn a_line_start_is_on_the_line_it_begins() {
        let text = "a\nb\n";
        let index = LineIndex::new(text);
        // Offset 2 is just past the newline, which is where the second line begins.
        assert_eq!(index.line_col(text, 2), (2, 1));
        // Offset 1 is the newline itself, still part of the first line.
        assert_eq!(index.line_col(text, 1), (1, 2));
    }

    #[test]
    fn a_position_counts_utf16_units() {
        let text = "x = \"😀\"\n";
        let index = LineIndex::new(text);
        // The emoji is one character, two UTF-16 units, and four bytes.
        let after_emoji = "x = \"😀".len() as u32;
        assert_eq!(index.position(text, after_emoji), (0, 7));
        assert_eq!(index.offset(text, 0, 7), after_emoji);
        assert_eq!(index.line_col(text, after_emoji), (1, 7));
    }

    #[test]
    fn a_position_past_the_end_stays_inside_the_text() {
        let text = "a\n";
        let index = LineIndex::new(text);
        assert_eq!(index.offset(text, 0, 99), 2);
        assert_eq!(index.offset(text, 99, 0), 2);
        // The final newline opens an empty last line, which a full-document edit ends at.
        assert_eq!(index.position(text, text.len() as u32), (1, 0));
    }
}
