//! The console on a conversation's interpreter: what was run and what it
//! gave back, and how a variable reads in its list.
use std::{collections::VecDeque, sync::Arc};

use gpui::{Image, ImageFormat};

/// One run in the console.
pub struct Entry {
    pub code: String,
    pub text: String,
    pub plots: Vec<Arc<Image>>,
}

/// Runs kept on screen; older ones go.
pub const KEPT: usize = 20;

/// Script runs from different interpreters and conversations are independent.
#[derive(Clone, PartialEq, Eq)]
pub struct ScriptScope {
    pub project: String,
    pub session: String,
    pub path: String,
    pub target: String,
}

#[derive(Default)]
pub struct ScriptOutputs(VecDeque<(ScriptScope, ScriptOutput)>);

#[derive(Default)]
pub struct ScriptOutput {
    pub log: VecDeque<gpui::SharedString>,
    pub plots: VecDeque<Arc<Image>>,
    pub show_plots: bool,
    pinned: Option<usize>,
}

impl ScriptOutputs {
    pub fn get(&self, scope: &ScriptScope) -> Option<&ScriptOutput> {
        self.0
            .iter()
            .find(|(key, _)| key == scope)
            .map(|(_, output)| output)
    }

    pub fn get_mut(&mut self, scope: &ScriptScope) -> Option<&mut ScriptOutput> {
        self.0
            .iter_mut()
            .find(|(key, _)| key == scope)
            .map(|(_, output)| output)
    }

    pub fn record(&mut self, scope: ScriptScope, entry: &Entry) {
        let mut output = self
            .0
            .iter()
            .position(|(key, _)| key == &scope)
            .and_then(|index| self.0.remove(index))
            .map(|(_, output)| output)
            .unwrap_or_default();
        output
            .log
            .push_back(format!("> {}\n{}", entry.code, entry.text).into());
        if output.log.len() > KEPT {
            output.log.pop_front();
        }
        output.plots.extend(entry.plots.iter().cloned());
        let dropped = output.plots.len().saturating_sub(KEPT);
        output.plots.drain(..dropped);
        output.pinned = output.pinned.map(|index| index.saturating_sub(dropped));
        self.0.push_front((scope, output));
        self.0.truncate(KEPT);
    }
}

impl ScriptOutput {
    pub fn selected_plot(&self) -> Option<usize> {
        self.plots
            .len()
            .checked_sub(1)
            .map(|last| self.pinned.unwrap_or(last).min(last))
    }

    pub fn step_plot(&mut self, step: isize) {
        if let Some(current) = self.selected_plot() {
            let last = self.plots.len() - 1;
            let next = current.saturating_add_signed(step).min(last);
            self.pinned = (next < last).then_some(next);
        }
    }

    pub fn clear_plots(&mut self) {
        self.plots.clear();
        self.pinned = None;
        self.show_plots = false;
    }
}

impl Entry {
    pub fn new(code: &str, output: wisp_server::desktop::RuntimeOutput) -> Self {
        Self {
            code: code.trim().to_owned(),
            text: output.text.trim_end().to_owned(),
            plots: output
                .plots
                .into_iter()
                .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
                .collect(),
        }
    }
}

/// Adds a run, keeping at most [`KEPT`].
pub fn push(entries: &mut Vec<Entry>, entry: Entry) {
    entries.push(entry);
    let extra = entries.len().saturating_sub(KEPT);
    entries.drain(..extra);
}

/// A variable as its row says: "df · DataFrame · 120 × 4 (1.2 KB)".
pub fn object_line(object: &wisp_server::desktop::RuntimeObject) -> String {
    let mut line = format!("{} · {}", object.name, object.type_name);
    if !object.summary.trim().is_empty() {
        line.push_str(&format!(" · {}", object.summary.trim()));
    }
    if let Some(bytes) = object.size_bytes {
        line.push_str(&format!(" ({})", crate::files::size_label(bytes)));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_server::desktop::{RuntimeObject, RuntimeOutput};

    #[test]
    fn script_output_follows_the_latest_plot_and_keeps_other_files_and_targets_separate() {
        let a = ScriptScope {
            project: "p".into(),
            session: "s".into(),
            path: "a.R".into(),
            target: "local".into(),
        };
        let remote = ScriptScope {
            target: "ssh:lab".into(),
            ..a.clone()
        };
        let other = ScriptScope {
            path: "b.R".into(),
            ..a.clone()
        };
        let mut outputs = ScriptOutputs::default();
        let run = Entry::new(
            "plot()",
            RuntimeOutput {
                text: "done".into(),
                plots: vec![vec![1], vec![2]],
            },
        );
        outputs.record(a.clone(), &run);
        assert!(outputs.get(&remote).is_none() && outputs.get(&other).is_none());
        assert_eq!(outputs.get(&a).unwrap().selected_plot(), Some(1));
        outputs.get_mut(&a).unwrap().step_plot(-1);
        outputs.record(a.clone(), &run);
        let old = outputs.get_mut(&a).unwrap();
        assert_eq!(old.selected_plot(), Some(0));
        old.step_plot(3);
        outputs.record(a.clone(), &run);
        assert_eq!(outputs.get(&a).unwrap().selected_plot(), Some(5));
        for _ in 0..KEPT {
            outputs.record(remote.clone(), &run);
        }
        let local = outputs.get_mut(&a).unwrap();
        local.clear_plots();
        assert_eq!(local.selected_plot(), None);
        assert_eq!(local.log.len(), 3);
        assert_eq!(outputs.get(&remote).unwrap().plots.len(), KEPT);
    }

    #[test]
    fn the_console_keeps_the_latest_runs_and_names_each_variable() {
        let mut entries = Vec::new();
        for index in 0..(KEPT + 3) {
            push(
                &mut entries,
                Entry::new(
                    &format!(" x = {index} "),
                    RuntimeOutput {
                        text: format!("{index}\n"),
                        plots: vec![vec![0x89, b'P', b'N', b'G']],
                    },
                ),
            );
        }
        assert_eq!(entries.len(), KEPT);
        assert_eq!(entries[0].code, "x = 3");
        assert_eq!(entries.last().unwrap().text, format!("{}", KEPT + 2));
        assert_eq!(entries[0].plots.len(), 1);
        let object = RuntimeObject {
            name: "df".into(),
            type_name: "DataFrame".into(),
            summary: "120 × 4".into(),
            size_bytes: Some(2_048),
        };
        assert_eq!(object_line(&object), "df · DataFrame · 120 × 4 (2.0 KB)");
        let bare = RuntimeObject {
            summary: " ".into(),
            size_bytes: None,
            ..object
        };
        assert_eq!(object_line(&bare), "df · DataFrame");
    }
}
