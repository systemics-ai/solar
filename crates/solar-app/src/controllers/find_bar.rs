/// State controller for the floating in-page find bar.
#[derive(Debug, Default, Clone)]
pub struct FindBarController {
    pub open: bool,
    pub query: String,
    pub match_count: usize,
    pub found: bool,
}

impl FindBarController {
    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.match_count = 0;
        self.found = false;
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            self.query = query;
            if self.query.is_empty() {
                self.match_count = 0;
                self.found = false;
            }
        }
    }

    pub fn update_result(&mut self, count: usize, found: bool) {
        self.match_count = count;
        self.found = found;
    }

    pub fn status_label(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else if self.match_count == 0 && !self.found {
            "No matches".into()
        } else if self.match_count >= 999 {
            "999+ matches".into()
        } else if self.match_count == 1 {
            "1 match".into()
        } else {
            format!("{} matches", self.match_count)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_bar_formats_match_counts() {
        let mut fb = FindBarController::default();
        fb.open();
        assert_eq!(fb.status_label(), "");

        fb.set_query("solar".into());
        fb.update_result(0, false);
        assert_eq!(fb.status_label(), "No matches");

        fb.update_result(1, true);
        assert_eq!(fb.status_label(), "1 match");

        fb.update_result(12, true);
        assert_eq!(fb.status_label(), "12 matches");

        fb.close();
        assert!(!fb.open);
        assert_eq!(fb.match_count, 0);
    }
}
