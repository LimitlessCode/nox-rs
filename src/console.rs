//! Command console + scrollback state for the right-hand dock (W-B owns this
//! file). The public API below is frozen in `docs/DOCK-INTERFACE.md`.
//!
//! Nothing here does I/O: `main.rs` runs commands on a worker and feeds the
//! lines back in with [`Console::push`].

pub const MAX_LINES: usize = 500;
pub const MAX_HISTORY: usize = 100;

#[derive(Debug, Default)]
pub struct Console {
    lines: Vec<String>,
    input: String,
    /// caret position in *chars*, never bytes
    cursor: usize,
    history: Vec<String>,
    /// index into `history` while a recalled line is being edited
    hist_at: Option<usize>,
    /// input saved when the first Up leaves the line being typed
    draft: String,
    scroll: usize,
    running: bool,
}

impl Console {
    pub fn new() -> Self {
        Console::default()
    }

    // ------------------------------------------------------------ scrollback

    pub fn push(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());

        if self.lines.len() > MAX_LINES {
            let excess = self.lines.len() - MAX_LINES;
            self.lines.drain(0..excess);
        }
        // A scrolled-back view is measured from the tail, so it follows the
        // tail by one line when a new line arrives. This also holds when an
        // old line is evicted (every remaining line shifts up by one).
        if self.scroll > 0 {
            self.scroll += 1;
        }
        self.scroll = self.scroll.min(self.lines.len());
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn scroll(&mut self, delta_lines: i32) {
        let max = self.lines.len() as i64;
        let next = self.scroll as i64 + delta_lines as i64;
        self.scroll = next.clamp(0, max) as usize;
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll
    }

    pub fn is_live(&self) -> bool {
        self.scroll == 0
    }

    // ---------------------------------------------------------- editable line

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    fn char_len(&self) -> usize {
        self.input.chars().count()
    }

    /// Byte offset of char index `ci` (`input.len()` when past the end).
    fn byte_at(&self, ci: usize) -> usize {
        self.input
            .char_indices()
            .nth(ci)
            .map(|(b, _)| b)
            .unwrap_or(self.input.len())
    }

    fn set_input(&mut self, s: String) {
        self.input = s;
        self.cursor = self.char_len();
    }

    pub fn insert(&mut self, c: char) {
        let at = self.byte_at(self.cursor);
        self.input.insert(at, c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let at = self.byte_at(self.cursor - 1);
        self.input.remove(at);
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.char_len() {
            return;
        }
        let at = self.byte_at(self.cursor);
        self.input.remove(at);
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        if self.cursor < self.char_len() {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.char_len();
    }

    // --------------------------------------------------------------- history

    /// An edited recalled line replaces its entry instead of being thrown away
    /// when the user navigates away from it.
    fn remember_edit(&mut self) {
        if let Some(i) = self.hist_at {
            if i < self.history.len() && !self.input.is_empty() && self.history[i] != self.input {
                self.history[i] = self.input.clone();
            }
        }
    }

    fn load_history(&mut self, i: usize) {
        self.hist_at = Some(i);
        let line = self.history[i].clone();
        self.set_input(line);
    }

    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        self.remember_edit();
        let idx = match self.hist_at {
            None => {
                self.draft = self.input.clone();
                self.history.len() - 1
            }
            // wrap around: oldest -> newest
            Some(0) => self.history.len() - 1,
            Some(i) => i - 1,
        };
        self.load_history(idx);
    }

    pub fn history_next(&mut self) {
        let Some(i) = self.hist_at else {
            return;
        };
        if self.history.is_empty() {
            return;
        }
        self.remember_edit();
        if i + 1 < self.history.len() {
            self.load_history(i + 1);
        } else if !self.draft.is_empty() {
            // back past the newest entry restores what was being typed
            self.hist_at = None;
            let draft = std::mem::take(&mut self.draft);
            self.set_input(draft);
        } else {
            // empty draft: wrap around from newest to oldest
            self.load_history(0);
        }
    }

    pub fn submit(&mut self) -> Option<String> {
        let raw = std::mem::take(&mut self.input);
        self.cursor = 0;
        self.hist_at = None;
        self.draft.clear();

        let line = raw.trim().to_string();
        if line.is_empty() {
            return None;
        }
        // no two adjacent identical commands
        if self.history.last().map(|h| h == &line).unwrap_or(false) {
            return Some(line);
        }
        self.history.push(line.clone());
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(0..excess);
        }
        Some(line)
    }

    pub fn set_running(&mut self, running: bool) {
        self.running = running;
    }

    pub fn prompt(&self) -> &'static str {
        if self.running {
            "… "
        } else {
            "$ "
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Console {
        let mut c = Console::new();
        for ch in s.chars() {
            c.insert(ch);
        }
        c
    }

    fn pushes(n: usize) -> Console {
        let mut c = Console::new();
        for i in 0..n {
            c.push(i.to_string());
        }
        c
    }

    #[test]
    fn multibyte_insert_backspace_delete_and_cursor() {
        let mut c = typed("héllo");
        assert_eq!(c.input(), "héllo");
        assert_eq!(c.cursor(), 5, "cursor counts chars, not bytes");

        c.left();
        c.left();
        assert_eq!(c.cursor(), 3);
        c.insert('X');
        assert_eq!(c.input(), "hélXlo");
        assert_eq!(c.cursor(), 4);

        c.backspace();
        assert_eq!(c.input(), "héllo");
        assert_eq!(c.cursor(), 3);

        c.delete();
        assert_eq!(c.input(), "hélo");
        assert_eq!(c.cursor(), 3);

        c.home();
        assert_eq!(c.cursor(), 0);
        c.delete();
        assert_eq!(c.input(), "élo");
        assert_eq!(c.cursor(), 0);

        c.end();
        assert_eq!(c.cursor(), 3);
        c.right();
        assert_eq!(c.cursor(), 3, "right clamps at the end");
        c.backspace();
        c.backspace();
        c.backspace();
        assert_eq!(c.input(), "");
        assert_eq!(c.cursor(), 0);
        c.backspace();
        c.delete();
        assert_eq!(c.input(), "");
    }

    #[test]
    fn emoji_never_panics_on_a_char_boundary() {
        let mut c = Console::new();
        c.insert('🖥');
        c.insert('x');
        assert_eq!(c.input(), "🖥x");
        assert_eq!(c.cursor(), 2);
        c.left();
        c.backspace();
        assert_eq!(c.input(), "x");
        assert_eq!(c.cursor(), 0);
        c.insert('🖥');
        assert_eq!(c.input(), "🖥x");
        c.end();
        c.backspace();
        assert_eq!(c.input(), "🖥");
        c.delete();
        assert_eq!(c.input(), "🖥");
    }

    #[test]
    fn max_lines_evicts_oldest() {
        let c = pushes(MAX_LINES + 10);
        assert_eq!(c.lines().len(), MAX_LINES);
        assert_eq!(c.lines()[0], "10");
        assert_eq!(c.lines()[MAX_LINES - 1], (MAX_LINES + 9).to_string());
    }

    #[test]
    fn history_wraps_and_suppresses_adjacent_duplicates() {
        let mut c = Console::new();
        for cmd in ["one", "two", "three"] {
            for ch in cmd.chars() {
                c.insert(ch);
            }
            assert_eq!(c.submit().as_deref(), Some(cmd));
        }

        c.history_prev();
        assert_eq!(c.input(), "three");
        c.history_prev();
        assert_eq!(c.input(), "two");
        c.history_prev();
        assert_eq!(c.input(), "one");
        c.history_prev();
        assert_eq!(c.input(), "three", "Up wraps oldest -> newest");
        c.history_next();
        assert_eq!(c.input(), "one", "Down wraps newest -> oldest");
        c.history_next();
        assert_eq!(c.input(), "two");

        let mut d = Console::new();
        for cmd in ["dup", "dup", "other", "other", "dup"] {
            for ch in cmd.chars() {
                d.insert(ch);
            }
            d.submit();
        }
        assert_eq!(d.history, vec!["dup", "other", "dup"]);
    }

    #[test]
    fn history_is_capped_at_max_history() {
        let mut c = Console::new();
        for i in 0..(MAX_HISTORY + 5) {
            for ch in i.to_string().chars() {
                c.insert(ch);
            }
            c.submit();
        }
        assert_eq!(c.history.len(), MAX_HISTORY);
        assert_eq!(c.history[0], "5");
        assert_eq!(c.history[MAX_HISTORY - 1], (MAX_HISTORY + 4).to_string());
    }

    #[test]
    fn editing_a_recalled_line_keeps_the_edit() {
        let mut c = Console::new();
        for cmd in ["one", "two"] {
            for ch in cmd.chars() {
                c.insert(ch);
            }
            c.submit();
        }
        c.history_prev(); // two
        c.insert('!');
        c.history_prev(); // save "two!", now one
        assert_eq!(c.input(), "one");
        c.history_next();
        assert_eq!(c.input(), "two!");
    }

    #[test]
    fn submit_empty_or_whitespace_is_none() {
        let mut c = Console::new();
        assert_eq!(c.submit(), None);
        c.insert(' ');
        c.insert('\t');
        c.insert(' ');
        assert_eq!(c.submit(), None);
        assert!(c.input().is_empty());
        assert!(c.history.is_empty());
        assert_eq!(c.cursor(), 0);
    }

    #[test]
    fn scroll_clamps_and_push_does_not_yank_a_scrolled_view() {
        let mut c = pushes(5);
        assert!(c.is_live());

        c.scroll(2);
        assert_eq!(c.scroll_offset(), 2);
        assert!(!c.is_live());
        let seen = c.lines()[c.lines().len() - 1 - c.scroll_offset()].clone();
        assert_eq!(seen, "2");

        c.push("5");
        assert_eq!(c.scroll_offset(), 3, "the view follows the old tail");
        assert_eq!(c.lines()[c.lines().len() - 1 - c.scroll_offset()], seen);

        c.scroll(100);
        assert_eq!(c.scroll_offset(), c.lines().len());
        c.scroll(-100);
        assert_eq!(c.scroll_offset(), 0);
        assert!(c.is_live());

        c.push("6");
        assert_eq!(c.scroll_offset(), 0, "pushing while live stays live");
    }

    #[test]
    fn scroll_on_an_empty_console_stays_at_zero() {
        let mut c = Console::new();
        c.scroll(-3);
        assert_eq!(c.scroll_offset(), 0);
        c.scroll(3);
        assert_eq!(c.scroll_offset(), 0);
    }

    #[test]
    fn push_at_capacity_does_not_yank_a_scrolled_view() {
        let mut c = pushes(MAX_LINES);
        c.scroll(5);
        let seen = c.lines()[c.lines().len() - 1 - c.scroll_offset()].clone();
        c.push("new");
        assert_eq!(c.lines().len(), MAX_LINES);
        assert_eq!(c.scroll_offset(), 6);
        assert_eq!(c.lines()[c.lines().len() - 1 - c.scroll_offset()], seen);
    }

    #[test]
    fn running_prompt_and_flag() {
        let mut c = Console::new();
        assert_eq!(c.prompt(), "$ ");
        assert!(!c.is_running());
        c.set_running(true);
        assert_eq!(c.prompt(), "… ");
        assert!(c.is_running());
        c.set_running(false);
        assert_eq!(c.prompt(), "$ ");
    }
}
