//! A one-line text being edited: cursor, selection and the usual keys.
//! Positions are char boundaries in bytes.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEdit {
    pub text: String,
    pub cursor: usize,
    /// The other end of the selection; equal to `cursor` when nothing is selected.
    pub anchor: usize,
}

impl TextEdit {
    /// Starts with all of `text` selected, as a field does on focus.
    pub fn new(text: &str) -> TextEdit {
        TextEdit { text: text.to_string(), cursor: text.len(), anchor: 0 }
    }

    pub fn selection(&self) -> std::ops::Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map_or(0, |(j, _)| j)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
    }

    fn put(&mut self, to: usize, extend: bool) {
        self.cursor = to;
        if !extend {
            self.anchor = to;
        }
    }

    pub fn left(&mut self, extend: bool) {
        let r = self.selection();
        let to = if !extend && !r.is_empty() { r.start } else { self.prev(self.cursor) };
        self.put(to, extend);
    }

    pub fn right(&mut self, extend: bool) {
        let r = self.selection();
        let to = if !extend && !r.is_empty() { r.end } else { self.next(self.cursor) };
        self.put(to, extend);
    }

    pub fn home(&mut self, extend: bool) {
        self.put(0, extend);
    }

    pub fn end(&mut self, extend: bool) {
        self.put(self.text.len(), extend);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Types `s` over the selection.
    pub fn insert(&mut self, s: &str) {
        let r = self.selection();
        self.text.replace_range(r.clone(), s);
        self.put(r.start + s.len(), false);
    }

    pub fn backspace(&mut self) {
        if self.selection().is_empty() {
            self.anchor = self.prev(self.cursor);
        }
        self.insert("");
    }

    pub fn delete(&mut self) {
        if self.selection().is_empty() {
            self.anchor = self.next(self.cursor);
        }
        self.insert("");
    }

    /// Cuts the selection out and returns it.
    pub fn cut(&mut self) -> String {
        let s = self.selected().to_string();
        self.insert("");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_replaces_the_selection_then_inserts_at_the_cursor() {
        let mut t = TextEdit::new("0.25");
        assert_eq!(t.selected(), "0.25");
        t.insert("1");
        t.insert(",cap=8");
        assert_eq!((t.text.as_str(), t.cursor), ("1,cap=8", 7));
        t.home(false);
        t.right(false);
        t.insert(".5");
        assert_eq!(t.text, "1.5,cap=8");
    }

    #[test]
    fn shift_arrows_select_and_keys_edit_it() {
        let mut t = TextEdit::new("abcdé");
        t.end(false);
        t.left(true);
        t.left(true);
        assert_eq!(t.selected(), "dé");
        assert_eq!(t.cut(), "dé");
        assert_eq!(t.text, "abc");
        t.backspace();
        assert_eq!(t.text, "ab");
        t.home(false);
        t.delete();
        assert_eq!((t.text.as_str(), t.cursor), ("b", 0));
        t.select_all();
        t.backspace();
        assert_eq!(t.text, "");
        t.backspace();
        t.left(false);
        assert_eq!(t, TextEdit::default());
    }

    #[test]
    fn an_arrow_without_shift_collapses_the_selection_to_its_side() {
        let mut t = TextEdit::new("hello");
        t.left(false);
        assert_eq!((t.cursor, t.anchor), (0, 0));
        t.select_all();
        t.right(false);
        assert_eq!((t.cursor, t.anchor), (5, 5));
    }
}
