use super::input::InputLine;

const LIMIT: usize = 200;

#[derive(Default)]
pub(super) struct History {
    entries: Vec<String>,
    browsing: Option<(usize, InputLine)>,
}

impl History {
    pub(super) fn new(mut entries: Vec<String>) -> Self {
        entries.drain(..entries.len().saturating_sub(LIMIT));
        Self {
            entries,
            browsing: None,
        }
    }

    pub(super) fn stop_browsing(&mut self) {
        self.browsing = None;
    }

    pub(super) fn record(&mut self, line: &str) -> Option<&[String]> {
        self.record_exact(line.trim())
    }

    pub(super) fn record_exact(&mut self, line: &str) -> Option<&[String]> {
        self.stop_browsing();
        if line.is_empty() || self.entries.last().is_some_and(|last| last == line) {
            return None;
        }
        self.entries.push(line.to_owned());
        self.entries
            .drain(..self.entries.len().saturating_sub(LIMIT));
        Some(&self.entries)
    }

    pub(super) fn navigate(&mut self, input: &mut InputLine, down: bool) {
        if input.move_line(down) {
            return;
        }
        match (&mut self.browsing, down) {
            (None, false) if !self.entries.is_empty() => {
                let index = self.entries.len() - 1;
                let draft = std::mem::take(input);
                input.replace(self.entries[index].clone());
                self.browsing = Some((index, draft));
            }
            (Some((index, _)), false) if *index > 0 => {
                *index -= 1;
                input.replace(self.entries[*index].clone());
            }
            (Some((index, _)), true) if *index + 1 < self.entries.len() => {
                *index += 1;
                input.replace(self.entries[*index].clone());
            }
            (Some(_), true) => {
                let (_, draft) = self.browsing.take().expect("history is open");
                *input = draft;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{room::Room, store::tests::TestStore};

    #[test]
    fn history_up_down_restores_draft() {
        let mut input = InputLine::default();
        input.replace("초안\n둘째".into());
        let mut history = History::new(vec!["첫 기록".into(), "최근\n기록".into()]);
        for expected in ["초안\n둘째", "최근\n기록", "최근\n기록", "첫 기록"] {
            history.navigate(&mut input, false);
            assert_eq!(input.contents().0, expected);
        }
        for expected in ["최근\n기록", "초안\n둘째"] {
            history.navigate(&mut input, true);
            assert_eq!(input.contents().0, expected);
        }
        assert_eq!(input.contents().1, "초안".len());
    }

    #[test]
    fn history_is_saved_per_room_and_capped() {
        let test = TestStore::new();
        let store = &test.0;
        let mut history = History::default();
        store.save(&Room::new("first")).unwrap();
        for index in 0..202 {
            let _ = history.record(&format!("entry {index}"));
        }
        store.save_history("first", &history.entries).unwrap();
        store.save_history("second", &["other".into()]).unwrap();
        store.rename("first", "renamed").unwrap();
        assert_eq!(store.load_history("first"), Vec::<String>::new());
        assert_eq!(store.load_history("second"), ["other"]);
        let saved = store.load_history("renamed");
        assert_eq!(saved.len(), 200);
        assert_eq!(saved.first().unwrap(), "entry 2");
        assert_eq!(saved.last().unwrap(), "entry 201");
    }

    #[test]
    fn history_skips_duplicates() {
        let mut history = History::default();
        assert_eq!(history.record("  /who  ").unwrap(), ["/who"]);
        assert!(history.record("/who").is_none());
        assert!(history.record(" \n ").is_none());
        assert_eq!(
            history.record(" hi\nthere ").unwrap(),
            ["/who", "hi\nthere"]
        );
        assert_eq!(
            history.record("/who").unwrap(),
            ["/who", "hi\nthere", "/who"]
        );
    }
}
