//! Match saved passages against rendered text, including selections spanning blocks.
use gpui::{Pixels, Point, SharedString};
use std::sync::Mutex;
use std::{ops::Range, sync::Arc};

/// One render's explicit request to locate a passage. Layout, rather than
/// character counts or Markdown offsets, supplies its window coordinates.
#[derive(Clone, Debug)]
pub(super) struct ExcerptLocator {
    pub passage: SharedString,
    position: Arc<Mutex<Option<Point<Pixels>>>>,
}

impl PartialEq for ExcerptLocator {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.position, &other.position)
    }
}

impl ExcerptLocator {
    pub fn new(passage: SharedString) -> Self {
        Self {
            passage,
            position: Arc::default(),
        }
    }

    pub fn record(&self, position: Point<Pixels>) {
        *self.position.lock().unwrap() = Some(position);
    }

    pub fn position(&self) -> Option<Point<Pixels>> {
        *self.position.lock().unwrap()
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct ExcerptMarks(Option<Arc<[String]>>);

fn squash(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

impl ExcerptMarks {
    /// First visible byte of the first match, across any number of runs.
    pub(super) fn first(&self, runs: &[&str]) -> Option<(usize, usize)> {
        self.ranges(runs)
            .iter()
            .enumerate()
            .find_map(|(run, ranges)| ranges.first().map(|range| (run, range.start)))
    }
    pub fn new<'a>(excerpts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut words: Vec<_> = excerpts
            .into_iter()
            .map(squash)
            .filter(|s| !s.is_empty())
            .collect();
        words.sort_unstable();
        words.dedup();
        Self((!words.is_empty()).then(|| words.into()))
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Return UTF-8 byte ranges separately for each rendered text run.
    pub(super) fn ranges(&self, runs: &[&str]) -> Vec<Vec<Range<usize>>> {
        let mut result: Vec<Vec<Range<usize>>> = vec![Vec::new(); runs.len()];
        let Some(needles) = &self.0 else {
            return result;
        };
        let text: String = runs
            .iter()
            .flat_map(|run| run.chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        let mut matches: Vec<_> = needles
            .iter()
            .flat_map(|needle| {
                text.match_indices(needle)
                    .map(|(start, found)| start..start + found.len())
            })
            .collect();
        if matches.is_empty() {
            return result;
        }
        matches.sort_unstable_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for range in matches {
            if let Some(last) = merged.last_mut().filter(|last| last.end >= range.start) {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        let mut current = 0;
        let mut offset = 0;
        for (run, ranges) in runs.iter().zip(&mut result) {
            let mut last_match = None;
            for (i, c) in run.char_indices().filter(|(_, c)| !c.is_whitespace()) {
                if merged[current].contains(&offset) {
                    if last_match == Some(current) {
                        if let Some(range) = ranges.last_mut() {
                            range.end = i + c.len_utf8();
                        }
                    } else {
                        ranges.push(i..i + c.len_utf8());
                    }
                    last_match = Some(current);
                }
                offset += c.len_utf8();
                if offset >= merged[current].end {
                    current += 1;
                    if current == merged.len() {
                        return result;
                    }
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_excerpts_span_blocks_preserve_utf8_offsets_and_merge_overlaps() {
        let marks = ExcerptMarks::new(["根 cells", "cells β", "根", " \n"]);
        assert_eq!(
            marks.ranges(&["A 根 ", "ce ll", "s β!", "根"]),
            [vec![2..5], vec![0..5], vec![0..4], vec![0..3],]
        );
        assert!(ExcerptMarks::new([" "]).same(&ExcerptMarks::default()));
        assert!(marks.same(&marks.clone()));
    }

    #[test]
    fn excerpt_locations_choose_the_first_utf8_match_across_rendered_runs() {
        let marks = ExcerptMarks::new(["根 β\nend"]);
        let runs = ["before", "前缀 根 ", "β", " end", "根βend"];
        assert_eq!(marks.first(&runs), Some((1, "前缀 ".len())));
        assert_eq!(ExcerptMarks::new(["missing"]).first(&runs), None);
        assert_eq!(ExcerptMarks::new([" \n"]).first(&runs), None);
    }
}
