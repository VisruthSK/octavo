use std::collections::{BTreeMap, BTreeSet};

pub(crate) const NOTICES_FILE: &str = "site_libs/octavo/licenses.txt";

const INTRODUCTION: &str = "Notices of the third-party files in this site. \
Each notice covers the files listed above it.\n";

#[derive(Default)]
pub(crate) struct Notices(BTreeMap<String, BTreeSet<String>>);

impl Notices {
    pub(crate) fn add(&mut self, file: &str, notices: impl IntoIterator<Item = String>) {
        for notice in notices {
            self.0.entry(notice).or_default().insert(file.to_string());
        }
    }

    pub(crate) fn render(&self, existing: Option<&str>) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        let mut text = existing.unwrap_or(INTRODUCTION).trim_end().to_string();
        text.push('\n');
        for (notice, files) in &self.0 {
            text.push('\n');
            for file in files {
                text.push_str(file);
                text.push('\n');
            }
            text.push_str(notice);
            text.push('\n');
        }
        Some(text)
    }
}
