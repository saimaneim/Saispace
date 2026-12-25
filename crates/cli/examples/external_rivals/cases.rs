//! What each tool is given: the memories of one haystack and its questions.

use std::io;
use std::path::Path;

use crate::dataset::{CATEGORY_ADVERSARIAL, LongMemEvalItem, category_name, chunks, parse_file};
use crate::results::wrong;
use crate::stats::Random;

/// Of the questions without anything to find: scored, and never in the total.
pub const ADVERSARIAL: &str = "adversarial";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Dataset {
    /// One haystack of about 50 sessions for each question.
    LongmemevalS,
    /// Ten long conversations, every turn a memory, with all their questions.
    Locomo,
}

impl Dataset {
    pub fn name(self) -> &'static str {
        match self {
            Self::LongmemevalS => "longmemeval-s",
            Self::Locomo => "locomo",
        }
    }

    /// The first `limit` haystacks in the order of the file, or drawn with a seed.
    pub fn read(
        self,
        path: &Path,
        limit: Option<usize>,
        seed: Option<u64>,
    ) -> io::Result<Vec<Case>> {
        let text = std::fs::read_to_string(path)?;
        let mut cases = match self {
            Self::LongmemevalS => longmemeval(&text)?,
            Self::Locomo => locomo(&text)?,
        };
        if let Some(seed) = seed {
            Random::new(seed, self.name()).shuffle(&mut cases);
        }
        cases.truncate(limit.unwrap_or(usize::MAX));
        Ok(cases)
    }
}

/// `title` is the id that the evidence of a question names.
#[derive(Debug, PartialEq, Eq)]
pub struct Memory {
    pub title: String,
    pub content: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub evidence: Vec<String>,
    pub category: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Case {
    pub id: String,
    pub memories: Vec<Memory>,
    /// Only those that say where the answer is, as `sai bench` does.
    pub questions: Vec<Question>,
}

fn longmemeval(text: &str) -> io::Result<Vec<Case>> {
    let items: Vec<LongMemEvalItem> = serde_json::from_str(text)?;
    Ok(items
        .iter()
        .enumerate()
        .map(|(index, item)| Case {
            id: format!("question_{index}"),
            memories: item
                .haystack()
                .flat_map(|(title, session)| {
                    chunks(&session).into_iter().map(move |content| Memory {
                        title: title.clone(),
                        content,
                    })
                })
                .collect(),
            questions: with_evidence([Question {
                text: item.question.clone(),
                evidence: item.answers(),
                category: "all",
            }]),
        })
        .collect())
}

fn locomo(text: &str) -> io::Result<Vec<Case>> {
    let conversations = parse_file(text).map_err(|problem| wrong(&problem))?;
    Ok(conversations
        .into_iter()
        .map(|conversation| Case {
            id: conversation.id,
            memories: conversation
                .turns
                .into_iter()
                .map(|turn| Memory {
                    content: format!("{}: {}", turn.speaker, turn.text),
                    title: turn.dia_id,
                })
                .collect(),
            questions: with_evidence(conversation.questions.into_iter().map(|question| Question {
                category: match question.category {
                    CATEGORY_ADVERSARIAL => ADVERSARIAL,
                    other => category_name(other),
                },
                text: question.text,
                evidence: question.evidence,
            })),
        })
        .collect())
}

fn with_evidence(questions: impl IntoIterator<Item = Question>) -> Vec<Question> {
    questions
        .into_iter()
        .filter(|question| !question.evidence.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_a_memory_under_its_id() {
        let cases = longmemeval(
            r#"[{"question": "Which dog?", "answer_session_ids": ["s2"],
                 "haystack_session_ids": ["s1", "s2"],
                 "haystack_sessions": [[{"role": "user", "content": "Hello"}],
                                       [{"role": "user", "content": "A beagle"},
                                        {"role": "assistant", "content": "Nice"}]]},
                {"question": "Never said", "haystack_sessions": []}]"#,
        )
        .expect("cases");
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].memories[1].title, "s2");
        assert_eq!(
            cases[0].memories[1].content,
            "user: A beagle\nassistant: Nice"
        );
        assert_eq!(cases[0].questions[0].evidence, ["s2"]);
        assert_eq!(cases[1].questions.len(), 0);
    }

    #[test]
    fn a_turn_is_a_memory_and_the_adversarial_questions_stay_apart() {
        let cases = locomo(
            r#"[{"sample_id": "c", "conversation": {"session_1": [
                   {"speaker": "Ana", "dia_id": "D1:1", "text": "I moved"}]},
                 "qa": [{"question": "Who moved?", "evidence": ["D1:1"], "category": 4},
                        {"question": "No evidence", "evidence": [], "category": 4},
                        {"question": "Trick", "evidence": ["D1:1"], "category": 5}]}]"#,
        )
        .expect("cases");
        assert_eq!(cases[0].memories[0].content, "Ana: I moved");
        let categories: Vec<_> = cases[0].questions.iter().map(|q| q.category).collect();
        assert_eq!(categories, ["single-hop", ADVERSARIAL]);
    }
}
