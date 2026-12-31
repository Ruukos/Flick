//! Einzeiliges Textfeld: Text, Schreibmarke und Auswahl. Gezeichnet wird es in panel.rs.

/// Mehr passt nicht in ein Feld.
const MAX: usize = 400;

#[derive(Default, Debug)]
pub struct Edit {
    pub text: Vec<u16>,
    pub caret: usize,
    /// Anderes Ende der Auswahl, ohne Auswahl gleich `caret`.
    pub anchor: usize,
}

impl Edit {
    pub fn new(t: &str) -> Edit {
        let text: Vec<u16> = t.encode_utf16().take(MAX).collect();
        let n = text.len();
        Edit { text, caret: n, anchor: n }
    }

    pub fn string(&self) -> String {
        String::from_utf16_lossy(&self.text)
    }

    pub fn selection(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn selected(&self) -> String {
        String::from_utf16_lossy(&self.text[self.selection()])
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.caret) = (0, self.text.len());
    }

    pub fn move_to(&mut self, i: usize, extend: bool) {
        self.caret = i.min(self.text.len());
        if !extend {
            self.anchor = self.caret;
        }
    }

    /// Ein Zeichen weiter. Zeichen aus zwei Teilen bleiben zusammen.
    fn next(&self, i: usize) -> usize {
        let pair = self.text.get(i + 1).is_some_and(|c| (0xdc00..0xe000).contains(c));
        (i + 1 + pair as usize).min(self.text.len())
    }

    fn prev(&self, i: usize) -> usize {
        let pair = i > 1 && (0xdc00..0xe000).contains(&self.text[i - 1]);
        i.saturating_sub(1 + pair as usize)
    }

    pub fn left(&mut self, extend: bool) {
        let s = self.selection();
        self.move_to(if s.is_empty() || extend { self.prev(self.caret) } else { s.start }, extend);
    }

    pub fn right(&mut self, extend: bool) {
        let s = self.selection();
        self.move_to(if s.is_empty() || extend { self.next(self.caret) } else { s.end }, extend);
    }

    /// Ersetzt die Auswahl. Steuerzeichen und Zeilenumbrueche fallen weg.
    pub fn insert(&mut self, new: &[u16]) {
        let s = self.selection();
        let room = MAX - (self.text.len() - s.len());
        let new: Vec<u16> = new.iter().copied().filter(|c| *c >= 32 && *c != 127).take(room).collect();
        let end = s.start + new.len();
        self.text.splice(s, new);
        self.move_to(end, false);
    }

    /// Loescht die Auswahl oder das Zeichen vor bzw. hinter der Schreibmarke.
    pub fn delete(&mut self, back: bool) {
        if self.selection().is_empty() {
            self.anchor = if back { self.prev(self.caret) } else { self.next(self.caret) };
        }
        self.insert(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_selecting() {
        let mut e = Edit::new("eng");
        e.insert(&";jpn\r\n".encode_utf16().collect::<Vec<_>>());
        assert_eq!(e.string(), "eng;jpn");
        e.left(true);
        e.left(true);
        assert_eq!(e.selected(), "pn");
        e.delete(true);
        assert_eq!(e.string(), "eng;j");
        e.delete(true);
        e.move_to(0, false);
        e.delete(true);
        e.delete(false);
        assert_eq!((e.string().as_str(), e.caret), ("ng;", 0));
        e.select_all();
        e.insert(&[0x5b]);
        assert_eq!(e.string(), "[");
        let mut e = Edit::new("a😀");
        e.delete(true);
        assert_eq!(e.string(), "a");
        e.insert(&[b'x' as u16; 900]);
        assert_eq!(e.text.len(), MAX);
        e.right(false);
        assert_eq!(e.caret, MAX);
    }
}
