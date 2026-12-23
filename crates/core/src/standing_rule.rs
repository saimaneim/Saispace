//! Rules the user sets for later work without complaining about anything:
//! "run the linter before every push", "usa siempre bun". They need a sentence
//! that both gives an order and says that it lasts.

use crate::learning::{NEGATED_SUBJUNCTIVE_VERBS, own_words, tokenize, written_by_harness};

/// Imperatives, and present forms where English has no other.
const ORDERS: &[&str] = &[
    "add",
    "answer",
    "ask",
    "avoid",
    "branch",
    "build",
    "call",
    "check",
    "close",
    "commit",
    "create",
    "deploy",
    "do",
    "document",
    "follow",
    "format",
    "include",
    "keep",
    "lint",
    "make",
    "merge",
    "name",
    "open",
    "prefer",
    "pull",
    "push",
    "put",
    "read",
    "rebase",
    "remember",
    "reply",
    "respond",
    "run",
    "save",
    "set",
    "show",
    "sign",
    "squash",
    "start",
    "stop",
    "tell",
    "test",
    "unlock",
    "update",
    "use",
    "verify",
    "work",
    "write",
    // Spanish
    "abre",
    "actualiza",
    "agrega",
    "anade",
    "avisa",
    "borra",
    "cambia",
    "cierra",
    "comprueba",
    "corre",
    "crea",
    "da",
    "deja",
    "despliega",
    "di",
    "documenta",
    "ejecuta",
    "escribe",
    "evita",
    "firma",
    "formatea",
    "genera",
    "guarda",
    "habla",
    "haz",
    "incluye",
    "lanza",
    "lee",
    "manten",
    "muestra",
    "nombra",
    "pasa",
    "pon",
    "prefiere",
    "pregunta",
    "prueba",
    "quita",
    "responde",
    "revisa",
    "sigue",
    "sube",
    "trabaja",
    "usa",
    "utiliza",
    "valida",
    "verifica",
];
const CLITICS: &[&str] = &["me", "lo", "la", "los", "las", "le", "les", "melo", "mela"];
const OBLIGATIONS: &[&str] = &[
    "must", "should", "debes", "debemos", "debe", "tienes", "tenemos",
];
/// What happens again and again in a project. "In every file" is one task.
const EVENTS: &[&str] = &[
    "answer",
    "change",
    "commit",
    "deploy",
    "deployment",
    "edit",
    "fix",
    "install",
    "merge",
    "message",
    "migration",
    "pr",
    "pull",
    "push",
    "release",
    "reply",
    "response",
    "session",
    "task",
    "time",
    "update",
    // Spanish
    "actualizacion",
    "arreglo",
    "cambio",
    "despliegue",
    "entrega",
    "fusion",
    "mensaje",
    "migracion",
    "respuesta",
    "sesion",
    "subida",
    "tarea",
    "version",
    "vez",
];

/// Whether the user states a rule meant to outlive the task at hand.
#[must_use]
pub fn sets_standing_rule(prompt: &str) -> bool {
    let words = own_words(prompt);
    !written_by_harness(&words)
        && words.lines().any(|line| {
            cut_after(line, &['.', '!', '?', ';'])
                .filter(|sentence| !sentence.contains(['?', '¿']))
                .any(|sentence| {
                    let words = words_and_commas(sentence);
                    let words: Vec<&str> = words.iter().map(String::as_str).collect();
                    (0..words.len())
                        .any(|at| lasting_order_at(&words, at) || recurring_order_at(&words, at))
                })
        })
}

/// Cuts after the marks that end a word: the dots of `./db.sh` do not.
fn cut_after<'a>(text: &'a str, marks: &'a [char]) -> impl Iterator<Item = &'a str> {
    text.split_inclusive(char::is_whitespace)
        .scan(0, |at, word| {
            *at += word.len();
            Some((*at, word))
        })
        .filter(move |(_, word)| word.trim_end().ends_with(marks))
        .map(|(end, _)| end)
        .chain([text.len()])
        .scan(0, |start, end| {
            let piece = &text[*start..end];
            *start = end;
            Some(piece)
        })
}

/// The words, lower case and without accents, with a `,` between clauses.
fn words_and_commas(sentence: &str) -> Vec<String> {
    let mut words = Vec::new();
    for clause in cut_after(sentence, &[',']) {
        if !words.is_empty() {
            words.push(",".to_string());
        }
        words.extend(
            tokenize(clause)
                .into_iter()
                .filter(|token| token.starts_with(char::is_alphanumeric)),
        );
    }
    words
}

/// Whether a clause opens with an order: "…, avisa al equipo".
fn orders_something(words: &[&str]) -> bool {
    words
        .split(|word| *word == ",")
        .any(|clause| clause.first().is_some_and(|word| is_order(word)))
}

fn is_order(word: &str) -> bool {
    ORDERS.contains(&word)
        || CLITICS.iter().any(|clitic| {
            word.strip_suffix(clitic)
                .is_some_and(|verb| verb.len() > 1 && ORDERS.contains(&verb))
        })
}

/// "always run", "usa siempre", "we never use", "nunca subas", "siempre usamos".
fn lasting_order_at(words: &[&str], at: usize) -> bool {
    let word = |i: usize| words.get(i).copied().unwrap_or_default();
    let before = at.checked_sub(1).map_or("", word);
    let after = word(at + 1);
    match word(at) {
        "always" | "never" => {
            is_order(after) && matches!(before, "" | "," | "please" | "and" | "we" | "but")
                || is_order(word(0)) && after.is_empty()
                || OBLIGATIONS.contains(&before)
        }
        "siempre" | "nunca" | "jamas" => {
            let ours = |verb: &str| {
                ["amos", "emos", "imos"]
                    .iter()
                    .any(|end| verb.ends_with(end))
                    && !verb.ends_with("remos")
                    && verb != "hemos"
            };
            let habit = matches!(before, "como" | "de" | "que") || after == "que";
            !habit
                && (is_order(after)
                    || is_order(before)
                    || ours(after)
                    || ours(before)
                    || NEGATED_SUBJUNCTIVE_VERBS.contains(&after)
                    || words[..at].iter().any(|word| OBLIGATIONS.contains(word)))
        }
        _ => false,
    }
}

/// "… before every push", "cada vez que termines, …", "a partir de ahora, …"
/// next to an order or an obligation.
fn recurring_order_at(words: &[&str], at: usize) -> bool {
    let word = |i: usize| words.get(i).copied().unwrap_or_default();
    let before = at.checked_sub(1).map_or("", word);
    let after = word(at + 1);
    let recurs = match word(at) {
        "every" | "each" => EVENTS.contains(&after) && before != "for",
        "cada" => EVENTS.contains(&after),
        "todo" | "toda" => before == "de" && EVENTS.contains(&after),
        "siempre" => matches!(after, "que" | "cuando"),
        "partir" => words[at..].starts_with(&["partir", "de", "ahora"]),
        _ => false,
    };
    recurs
        && (orders_something(words)
            || words.iter().any(|word| OBLIGATIONS.contains(word))
            || word(at) == "partir" && words[at..].windows(2).any(|w| w == ["quiero", "que"]))
}

#[cfg(test)]
mod tests {
    use super::sets_standing_rule;

    #[test]
    fn an_order_that_lasts_is_a_standing_rule() {
        for prompt in [
            "Run ./db.sh unlock before every migration.",
            "That lock is a leftover. Run ./db.sh unlock before every migration.",
            "Always run the linter first",
            "never commit to main",
            "we never use npm here",
            "Update the changelog on every release",
            "you must run the tests before each push",
            "usa siempre bun en este repo",
            "nunca subas el .env",
            "antes de cada commit tienes que pasar los tests",
            "pásame el resumen después de cada cambio",
            "aquí siempre usamos pnpm",
            "perfecto, y responde siempre en español",
            "cada vez que termines un arreglo, tienes que pasar los tests",
            "siempre que subas algo, avisa en el canal",
            "a partir de ahora, quiero que sigamos este orden",
        ] {
            assert!(sets_standing_rule(prompt), "{prompt}");
        }
    }

    #[test]
    fn what_concerns_only_this_task_is_not() {
        for prompt in [
            "add an icon to every file in src",
            "run the tests",
            "it never finishes loading",
            "I always get this error",
            "the build runs before every release",
            "do we always run the linter first?",
            "¿usamos siempre bun?",
            "nunca termina de cargar",
            "así nunca sabremos si mejora",
            "a partir de ahora el informe sale mejor",
            "siempre que entro sale el error",
            "déjalo como siempre",
            "revisa cada archivo de la carpeta",
            "el botón siempre sale a la derecha",
            "add a retry for each request",
            "> always run the linter first\n\nwhat does this mean",
        ] {
            assert!(!sets_standing_rule(prompt), "{prompt}");
        }
    }
}
