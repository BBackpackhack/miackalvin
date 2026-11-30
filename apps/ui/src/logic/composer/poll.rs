//! Poll creator: form state → validated `NewPoll` (mirrors the server rules).

use miackalvin_proto::limits::{
    POLL_ANSWER_MAX, POLL_ANSWERS_MAX, POLL_DURATION_MAX_HOURS, POLL_QUESTION_MAX,
};
use miackalvin_proto::models::ReactionEmoji;
use miackalvin_proto::rest::{NewPoll, NewPollAnswer};
use miackalvin_proto::validate::display_text;

/// Duration choices: (hours, label).
pub const DURATIONS: &[(u32, &str)] = &[
    (1, "1 hour"),
    (4, "4 hours"),
    (8, "8 hours"),
    (24, "24 hours"),
    (72, "3 days"),
    (168, "1 week"),
    (336, "2 weeks"),
];

pub const DEFAULT_DURATION: u32 = 24;

#[derive(Clone, Debug, PartialEq)]
pub struct PollDraft {
    pub question: String,
    pub answers: Vec<(String, Option<ReactionEmoji>)>,
    pub duration_hours: u32,
    pub multiselect: bool,
}

impl Default for PollDraft {
    fn default() -> Self {
        Self {
            question: String::new(),
            answers: vec![(String::new(), None), (String::new(), None)],
            duration_hours: DEFAULT_DURATION,
            multiselect: false,
        }
    }
}

impl PollDraft {
    pub fn can_add_answer(&self) -> bool {
        self.answers.len() < POLL_ANSWERS_MAX
    }

    /// Validate into a request. Blank answers are dropped; errors are
    /// `(field, message)` with fields `question`, `answers`, `answer.{i}`,
    /// `duration`.
    pub fn build(&self) -> Result<NewPoll, Vec<(String, String)>> {
        let mut errors = vec![];
        let question = self.question.trim();
        if question.is_empty() {
            errors.push(("question".into(), "Ask a question".into()));
        } else if display_text(question, 1, POLL_QUESTION_MAX).is_err() {
            errors.push((
                "question".into(),
                format!("At most {POLL_QUESTION_MAX} characters"),
            ));
        }
        let mut answers = vec![];
        for (i, (text, emoji)) in self.answers.iter().enumerate() {
            let t = text.trim();
            if t.is_empty() {
                continue;
            }
            if display_text(t, 1, POLL_ANSWER_MAX).is_err() {
                errors.push((
                    format!("answer.{i}"),
                    format!("At most {POLL_ANSWER_MAX} characters"),
                ));
            }
            answers.push(NewPollAnswer {
                text: t.to_string(),
                emoji: emoji.clone(),
            });
        }
        if answers.is_empty() {
            errors.push(("answers".into(), "Add at least one answer".into()));
        }
        if answers.len() > POLL_ANSWERS_MAX {
            errors.push((
                "answers".into(),
                format!("At most {POLL_ANSWERS_MAX} answers"),
            ));
        }
        if self.duration_hours == 0 || self.duration_hours > POLL_DURATION_MAX_HOURS {
            errors.push(("duration".into(), "Pick a duration".into()));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(NewPoll {
            question: question.to_string(),
            answers,
            allow_multiselect: self.multiselect,
            duration_hours: self.duration_hours,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(q: &str, answers: &[&str]) -> PollDraft {
        PollDraft {
            question: q.into(),
            answers: answers.iter().map(|a| ((*a).to_string(), None)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn builds_valid_poll() {
        let mut d = draft("  Lunch? ", &["Pizza", " ", "Sushi "]);
        d.multiselect = true;
        d.answers[0].1 = Some(ReactionEmoji::Unicode {
            value: "🍕".into()
        });
        let p = d.build().unwrap();
        assert_eq!(p.question, "Lunch?");
        assert_eq!(p.answers.len(), 2, "blank answers dropped");
        assert_eq!(p.answers[1].text, "Sushi");
        assert!(p.answers[0].emoji.is_some());
        assert!(p.allow_multiselect);
        assert_eq!(p.duration_hours, DEFAULT_DURATION);
    }

    #[test]
    fn rejects_invalid() {
        let errs = draft("", &["", ""]).build().unwrap_err();
        let fields: Vec<&str> = errs.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(fields, vec!["question", "answers"]);
        let long = "x".repeat(POLL_ANSWER_MAX + 1);
        let errs = draft("q", &["ok", &long]).build().unwrap_err();
        assert_eq!(errs[0].0, "answer.1");
        let mut d = draft("q", &["a"]);
        d.duration_hours = POLL_DURATION_MAX_HOURS + 1;
        assert_eq!(d.build().unwrap_err()[0].0, "duration");
        let d = draft(&"q".repeat(POLL_QUESTION_MAX + 1), &["a"]);
        assert_eq!(d.build().unwrap_err()[0].0, "question");
    }

    #[test]
    fn answer_cap() {
        let mut d = PollDraft::default();
        while d.can_add_answer() {
            d.answers.push(("x".into(), None));
        }
        assert_eq!(d.answers.len(), POLL_ANSWERS_MAX);
        d.question = "q".into();
        assert!(d.build().is_ok());
        assert!(DURATIONS.iter().any(|(h, _)| *h == DEFAULT_DURATION));
    }
}
