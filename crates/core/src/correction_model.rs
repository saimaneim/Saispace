//! Tells which prompts resemble a correction closely enough to ask the agent.
//!
//! The rules in [`crate::learning`] know the wordings they list. This linear
//! model over words and pieces of words also notices others. It lets many
//! prompts through on purpose: the agent, who has read the conversation, is
//! the one that judges. It runs in the prompt hook with no network, no
//! dependency and 32 KiB of weights.
//!
//! `crates/core/examples/train_corrections.rs` rebuilds the weights.

/// Features share this many weights by hash.
pub const WEIGHTS: usize = 1 << 15;
/// Only the start of a long prompt is read, as the phrase rules do.
pub const MAX_CHARS: usize = 800;

const HEADER: usize = 2 * size_of::<f32>();
static MODEL: &[u8; HEADER + WEIGHTS] = include_bytes!("correction_model.bin");

const SENTENCE: &str = "^";
const COMMA: &str = ",";
const QUESTION: &str = "?";
const DISBELIEF: &str = "??";

fn push_word(word: &mut String, words: &mut Vec<String>) {
    if word.is_empty() {
        return;
    }
    let word = std::mem::take(word);
    let number = word.chars().all(|c| c.is_ascii_digit());
    words.push(if number { "0".to_string() } else { word });
}

/// Lowercase words without accents, with a mark for each comma, question and
/// sentence break.
fn words_of(text: &str) -> Vec<String> {
    let chars: Vec<char> = text
        .trim()
        .chars()
        .take(MAX_CHARS)
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '’' | '‘' | 'ʼ' => '\'',
            other => crate::learning::deaccent(other),
        })
        .collect();
    let mut words = vec![SENTENCE.to_string()];
    let mut word = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let joins = matches!(c, '\'' | '-')
            && i > 0
            && chars[i - 1].is_alphanumeric()
            && chars.get(i + 1).is_some_and(|next| next.is_alphanumeric());
        if c.is_alphanumeric() || c == '_' || joins {
            word.push(c);
            continue;
        }
        push_word(&mut word, &mut words);
        match c {
            ',' => words.push(COMMA.to_string()),
            '?' if i > 0 && chars[i - 1] == '?' => words.push(DISBELIEF.to_string()),
            '?' => words.push(QUESTION.to_string()),
            '.' | '!' | '\n' | ';' | ':' if words.last().is_some_and(|w| w != SENTENCE) => {
                words.push(SENTENCE.to_string());
            }
            _ => {}
        }
    }
    push_word(&mut word, &mut words);
    if words.len() > 1 && words.last().is_some_and(|w| w == SENTENCE) {
        words.pop();
    }
    words
}

/// FNV-1a over the parts, folded into the table.
fn slot(parts: &[&str]) -> usize {
    let mut hash: u32 = 0x811c_9dc5;
    for part in parts {
        for byte in part.bytes().chain([0x1f]) {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
    }
    (hash ^ (hash >> 15)) as usize & (WEIGHTS - 1)
}

/// Weights a text uses, each once.
#[must_use]
pub fn features(text: &str) -> Vec<usize> {
    let words = words_of(text);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let mut slots = Vec::with_capacity(words.len() * 16);
    for size in 1..=2 {
        slots.extend(
            words
                .windows(size)
                .map(|run| slot(&[&["words"], run].concat())),
        );
    }
    for word in &words {
        let framed: Vec<char> = format!("<{word}>").chars().collect();
        for size in 3..=5 {
            slots.extend(
                framed
                    .windows(size)
                    .map(|piece| slot(&["piece", &piece.iter().collect::<String>()])),
            );
        }
    }
    slots.push(slot(&[
        "length",
        match words.len() {
            0..4 => "tiny",
            4..9 => "short",
            9..20 => "medium",
            _ => "long",
        },
    ]));
    let rule = crate::learning::matches_rule(text);
    slots.push(slot(&["rule", if rule { "yes" } else { "no" }]));
    slots.push(slot(&["bias"]));
    slots.sort_unstable();
    slots.dedup();
    slots
}

fn header(index: usize) -> f32 {
    let at = index * size_of::<f32>();
    f32::from_le_bytes([MODEL[at], MODEL[at + 1], MODEL[at + 2], MODEL[at + 3]])
}

/// Above zero, more like a correction than not.
#[must_use]
pub fn score(text: &str) -> f32 {
    let slots = features(text);
    let sum: i32 = slots
        .iter()
        .map(|slot| i32::from(i8::from_le_bytes([MODEL[HEADER + slot]])))
        .sum();
    #[allow(clippy::cast_precision_loss)] // At most a few thousand small weights.
    let (sum, count) = (sum as f32, slots.len() as f32);
    header(0) * sum / count.sqrt()
}

#[must_use]
pub fn resembles_correction(text: &str) -> bool {
    score(text) > header(1)
}

#[cfg(test)]
mod tests {
    use super::{MAX_CHARS, features, score};

    #[test]
    fn accents_capitals_and_curly_quotes_do_not_change_a_text() {
        assert_eq!(features("Arréglalo YA"), features("arreglalo ya"));
        assert_eq!(features("don’t"), features("don't"));
    }

    #[test]
    fn only_the_start_of_a_long_prompt_counts() {
        let start = "palabra ".repeat(MAX_CHARS / 8);
        assert_eq!(
            features(&start),
            features(&format!("{start}you broke the login again"))
        );
    }

    #[test]
    fn corrections_nobody_listed_score_over_ordinary_requests() {
        assert!(score("you broke the checkout again") > score("add a checkout page"));
        assert!(score("has roto el buscador otra vez") > score("añade un buscador"));
    }

    #[test]
    fn any_text_has_a_finite_score() {
        for text in ["", "?", "\u{0}", "🙂🙂", "''-'-", "¿¿¿", "\n\n"] {
            assert!(score(text).is_finite(), "{text:?}");
        }
    }
}
