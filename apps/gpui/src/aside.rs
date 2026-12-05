//! Questions asked aside: what was asked about a conversation and what was
//! answered, kept beside it and never part of it. One thread per
//! conversation, in memory; it holds no graphics state.
use crate::i18n::tr;
use wisp_server::desktop::{AsideAnswer, AsideExchange, AsideSource};

/// How many exchanges a thread keeps; older ones fall off the top.
pub const KEPT: usize = 50;

/// One question and how it went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub question: String,
    /// The answer, or why there is none.
    pub answer: Result<String, String>,
    /// The passages from earlier in the conversation it was given.
    pub sources: Vec<AsideSource>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Thread {
    pub entries: Vec<Entry>,
    pub agent: Option<String>,
    pub generation: u64,
    /// The question that is with the model now.
    pub asking: Option<String>,
}

impl Thread {
    /// Starts a question. Returns the exchanges that go along with it, or
    /// nothing when there is no question or one is already being answered.
    pub fn ask(&mut self, question: &str) -> Option<Vec<AsideExchange>> {
        let question = question.trim();
        if question.is_empty() || self.asking.is_some() {
            return None;
        }
        self.asking = Some(question.to_owned());
        self.generation = self.generation.wrapping_add(1);
        // A question that failed taught the model nothing.
        Some(
            self.entries
                .iter()
                .filter_map(|entry| {
                    Some(AsideExchange {
                        question: entry.question.clone(),
                        answer: entry.answer.clone().ok()?,
                    })
                })
                .collect(),
        )
    }

    /// Files the answer to the question that was being asked.
    pub fn answered(&mut self, answer: Result<String, String>) {
        let Some(question) = self.asking.take() else {
            // The thread was cleared while the model was answering.
            return;
        };
        self.entries.push(Entry {
            question,
            answer,
            sources: Vec::new(),
        });
        if self.entries.len() > KEPT {
            let extra = self.entries.len() - KEPT;
            self.entries.drain(..extra);
        }
    }

    /// Files an answer with the passages it was given.
    pub fn answered_with(&mut self, answer: Result<AsideAnswer, String>) {
        let sources = answer
            .as_ref()
            .map(|answer| answer.evidence.clone())
            .unwrap_or_default();
        if self.asking.is_none() {
            return;
        }
        self.answered(answer.map(|answer| {
            if answer.no_evidence {
                tr("The current conversation does not contain enough evidence to answer that.")
                    .to_owned()
            } else {
                answer.answer
            }
        }));
        if let Some(last) = self.entries.last_mut() {
            last.sources = sources;
        }
    }

    /// Forgets the thread. An answer still on its way is dropped.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.asking = None;
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.asking.is_none()
    }
}

/// A passage selected in a project file, quoted into the next side
/// question, as the WebView's "Quote in side chat" puts a selection there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quote {
    /// The file's project path.
    pub source: String,
    pub text: String,
}

/// How much of a selection a side question carries: the host takes a
/// question of at most 4,000 characters, and room is left to ask it.
pub const QUOTE_CHARS: usize = 3_000;

impl Quote {
    /// The text selected in `source`, or nothing when only blanks were. A
    /// longer selection is cut, and says so.
    pub fn of_selection(source: &str, selected: &str) -> Option<Self> {
        let selected = selected.trim_matches(['\r', '\n']);
        if selected.trim().is_empty() {
            return None;
        }
        let mut text: String = selected.chars().take(QUOTE_CHARS).collect();
        if selected.chars().count() > QUOTE_CHARS {
            text.push('…');
        }
        Some(Self {
            source: source.to_owned(),
            text,
        })
    }

    /// What its chip says: the file's name and the selection's first line,
    /// cut at 40 characters as the WebView's chip is.
    pub fn label(&self) -> String {
        let line = self.text.trim().lines().next().unwrap_or_default();
        let mut label: String = line.chars().take(40).collect();
        if line.chars().count() > 40 {
            label.push('…');
        }
        format!("{} · {label}", crate::files::file_name(&self.source))
    }
}

/// The question as it is asked, with the quoted passages before it as the
/// WebView's side chat folds them in: each under the line naming its file,
/// as a Markdown quote, and none of the main composer's edit instruction,
/// since a side question changes nothing.
pub fn question_with_quotes(question: &str, quotes: &[Quote]) -> String {
    if quotes.is_empty() {
        return question.trim().to_owned();
    }
    let mut out = String::new();
    for quote in quotes {
        // A project file previewed as text: a workspace file to the model.
        out.push_str(&wisp_dto::selected_excerpt_heading(&quote.source, true));
        out.push_str(&wisp_dto::blockquote_lines(&quote.text));
        out.push('\n');
    }
    out.push_str(question.trim());
    out.trim_end().to_owned()
}

/// The line under the tab's title.
pub fn hint(has_conversation: bool) -> &'static str {
    if has_conversation {
        tr(
            "Ask about this conversation. The answer comes from what has been said in it, uses \
         no tools, and nothing is added to the conversation.",
        )
    } else {
        tr("Open a conversation to ask about it.")
    }
}

/// A source label matches the answering model's ordered citations.
pub fn source_line(index: usize, source: &AsideSource) -> String {
    let who = match source.role.as_str() {
        "user" => tr("You"),
        "assistant" => "Wisp",
        "run" => tr("Run"),
        "server" => tr("Remote server"),
        _ => tr("A tool"),
    };
    format!(
        "[S{}] {} · {}",
        index + 1,
        who,
        crate::i18n::host(&source.relevance)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_asks_one_question_at_a_time_and_carries_what_was_answered() {
        let mut thread = Thread::default();
        assert!(thread.is_empty());
        assert_eq!(thread.ask("   "), None);
        assert_eq!(thread.ask("  why 100?  "), Some(vec![]));
        assert_eq!(thread.asking.as_deref(), Some("why 100?"));
        assert!(!thread.is_empty());
        // One at a time.
        assert_eq!(thread.ask("and then?"), None);
        thread.answered(Ok("Because of the header.".into()));
        assert_eq!(thread.asking, None);

        assert!(thread.ask("which file?").is_some());
        thread.answered(Err("The model did not answer".into()));
        // The next question carries the answered exchange, not the failure.
        assert_eq!(
            thread.ask("and then?"),
            Some(vec![AsideExchange {
                question: "why 100?".into(),
                answer: "Because of the header.".into(),
            }])
        );
        // Cleared while the model answers: the late answer is not filed.
        thread.clear();
        thread.answered(Ok("late".into()));
        assert!(thread.is_empty());
    }

    #[test]
    fn a_long_thread_drops_its_oldest_exchanges() {
        let mut thread = Thread::default();
        for index in 0..KEPT + 2 {
            thread.ask(&format!("q{index}")).unwrap();
            thread.answered(Ok(format!("a{index}")));
        }
        assert_eq!(thread.entries.len(), KEPT);
        assert_eq!(thread.entries[0].question, "q2");
        assert_eq!(thread.entries[KEPT - 1].question, format!("q{}", KEPT + 1));
    }

    #[test]
    fn the_hint_says_what_asking_aside_does() {
        assert!(hint(true).contains("nothing is added"));
        assert!(hint(false).starts_with("Open a conversation"));
    }

    #[test]
    fn an_answer_keeps_the_passages_it_was_given() {
        let mut thread = Thread::default();
        thread.ask("why?").unwrap();
        let source = AsideSource {
            source_id: "message-2".into(),
            event_seq: None,
            message_seq: Some(2),
            turn: 1,
            role: "assistant".into(),
            excerpt: "Batch two is apart.".into(),
            relevance: "Matched “batch”".into(),
        };
        thread.answered_with(Ok(AsideAnswer {
            answer: "Because of batch two [S1].".into(),
            evidence: vec![source.clone()],
            no_evidence: false,
            session_id: Some("s".into()),
            snapshot_version: 2,
        }));
        let entry = thread.entries.last().unwrap();
        assert_eq!(entry.answer.as_deref(), Ok("Because of batch two [S1]."));
        assert_eq!(entry.sources, [source.clone()]);
        assert_eq!(source_line(0, &source), "[S1] Wisp · Matched “batch”");
        thread.ask("again?").unwrap();
        thread.answered_with(Err("no model".into()));
        assert!(thread.entries.last().unwrap().sources.is_empty());
    }

    #[test]
    fn missing_evidence_has_an_explicit_answer_and_late_replies_cannot_change_a_thread() {
        let mut thread = Thread::default();
        thread.ask("Where are the invoices?");
        let reply = AsideAnswer {
            answer: String::new(),
            evidence: vec![],
            no_evidence: true,
            session_id: Some("s".into()),
            snapshot_version: 4,
        };
        thread.answered_with(Ok(reply.clone()));
        assert_eq!(
            thread.entries[0].answer.as_deref(),
            Ok("The current conversation does not contain enough evidence to answer that.")
        );
        assert!(thread.entries[0].sources.is_empty());
        thread.clear();
        thread.answered_with(Ok(reply));
        assert!(thread.is_empty());
    }

    #[test]
    fn server_evidence_labels_match_the_shared_citations_and_keep_failures_visible() {
        let source = AsideSource {
            source_id: "run-r-server".into(),
            event_seq: None,
            message_seq: None,
            turn: 0,
            role: "server".into(),
            excerpt: "The server could not be inspected just now: timeout".into(),
            relevance: "Server inspection failed".into(),
        };
        assert_eq!(
            source_line(2, &source),
            "[S3] Remote server · Server inspection failed"
        );
        let mut thread = Thread::default();
        thread.ask("Are outputs there?");
        thread.answered_with(Ok(AsideAnswer {
            answer: "The server check failed [S1].".into(),
            evidence: vec![source.clone()],
            no_evidence: false,
            session_id: Some("s".into()),
            snapshot_version: 2,
        }));
        assert_eq!(thread.entries[0].sources[0], source);
    }

    #[test]
    fn a_selection_is_quoted_before_the_question_under_its_file() {
        // Blank selections quote nothing; the line ends around one go.
        assert_eq!(Quote::of_selection("fit.R", " \n "), None);
        let quote = Quote::of_selection("analysis/fit.R", "\nplot(1:3)\nlines(x)\n").unwrap();
        assert_eq!(quote.text, "plot(1:3)\nlines(x)");
        assert_eq!(quote.label(), "fit.R · plot(1:3)");
        // The WebView's read-only wording: no edit instruction.
        assert_eq!(
            question_with_quotes(" 这是什么意思? ", std::slice::from_ref(&quote)),
            "Selected excerpt from workspace file `analysis/fit.R`:\n\
             > plot(1:3)\n> lines(x)\n\n这是什么意思?"
        );
        // A quote alone is a question; none leaves the question as typed.
        assert_eq!(
            question_with_quotes("", &[quote]),
            "Selected excerpt from workspace file `analysis/fit.R`:\n\
             > plot(1:3)\n> lines(x)"
        );
        assert_eq!(question_with_quotes(" why? ", &[]), "why?");
        // A long selection is cut, and says so; so is a long first line.
        let long = Quote::of_selection("notes.txt", &"x".repeat(QUOTE_CHARS + 5)).unwrap();
        assert_eq!(long.text.chars().count(), QUOTE_CHARS + 1);
        assert!(long.text.ends_with('…'));
        assert_eq!(long.label(), format!("notes.txt · {}…", "x".repeat(40)));
    }
}
