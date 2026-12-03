//! Placement of visible text when a provider interleaves its reasoning channel.

#[derive(Default)]
pub struct ReplyStream {
    has_text: bool,
    leading_reasoning: bool,
    trailing_reasoning: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextContinuation {
    First,
    #[default]
    Append,
    AfterReasoning {
        has_leading_reasoning: bool,
    },
}

impl ReplyStream {
    pub fn reasoning(&mut self) {
        if self.has_text {
            self.trailing_reasoning = true;
        } else {
            self.leading_reasoning = true;
        }
    }

    pub fn text(&mut self) -> TextContinuation {
        if !std::mem::replace(&mut self.has_text, true) {
            return TextContinuation::First;
        }
        if std::mem::take(&mut self.trailing_reasoning) {
            return TextContinuation::AfterReasoning {
                has_leading_reasoning: std::mem::replace(&mut self.leading_reasoning, true),
            };
        }
        TextContinuation::Append
    }
}

impl TextContinuation {
    /// Restore the reasoning row before the answer only when text actually resumes. A preamble,
    /// thought and tool call with no resumed text retain their original order.
    /// Only the two or three rows at the end of this message can participate.
    pub fn rejoin<Row>(
        self,
        rows: &mut Vec<Row>,
        end: usize,
        is_answer: impl Fn(&Row) -> bool,
        reasoning: impl Fn(&mut Row) -> Option<&mut String>,
    ) -> usize {
        let Self::AfterReasoning {
            has_leading_reasoning,
        } = self
        else {
            return end;
        };
        if end < 2 || !is_answer(&rows[end - 2]) {
            return end;
        }
        let (before, tail) = rows.split_at_mut(end - 2);
        let Some(late) = reasoning(&mut tail[1]) else {
            return end;
        };
        if has_leading_reasoning {
            if let Some(leading) = before.last_mut().and_then(reasoning) {
                leading.push_str(late);
                rows.remove(end - 1);
                return end - 1;
            }
        }
        rows.swap(end - 2, end - 1);
        end
    }
}
