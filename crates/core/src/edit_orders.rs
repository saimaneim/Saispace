//! Reads the files that a lesson says not to edit: "never edit
//! `src/colors.css` by hand". No model involved. It guards a file only when
//! the lesson forbids editing that file, whole and always: a condition
//! ("without asking"), a part of the file ("the version of package.json") or a
//! path that the project does not have leave it out.

/// What a lesson says about editing files.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EditOrders {
    /// Paths, relative to the project, that it says not to edit.
    pub paths: Vec<String>,
    /// It forbids editing some files and does not say where they are:
    /// "never edit an applied migration".
    pub unnamed: bool,
}

const MAX_PATHS: usize = 4;
/// "never edit anything in the generated folder src/gen": so many words may
/// stand before the path.
const MAX_WORDS_BEFORE: usize = 6;

/// Orders that need no subject, and those that follow one: "agents must not".
const NEVER: &[&str] = &["never", "don't", "nunca", "jamás", "no"];
const MUST_NOT: &[&str] = &["must", "should"];
/// What may come right before an order: "please never", "you must never".
const OPENING: &[&str] = &[
    "and", "but", "so", "then", "please", "must", "should", "y", "pero", "que",
];
const EDITING: &[&str] = &[
    "edit",
    "hand-edit",
    "modify",
    "touch",
    "change",
    "alter",
    "editar",
    "modificar",
    "tocar",
    "cambiar",
    "edites",
    "modifiques",
    "toques",
    "cambies",
];
const EDITED: &[&str] = &[
    "edited",
    "hand-edited",
    "modified",
    "touched",
    "changed",
    "edita",
    "editan",
    "modifica",
    "modifican",
    "toca",
    "tocan",
];
const MANNER: &[&str] = &[
    "ever",
    "again",
    "directly",
    "manually",
    "by",
    "hand",
    "yourself",
    "directamente",
    "manualmente",
    "a",
    "mano",
];
const PRONOUNS: &[&str] = &["it", "them"];
const SPANISH_WITH_PRONOUN: &[&str] = &[
    "lo edites",
    "los edites",
    "lo toques",
    "los toques",
    "lo modifiques",
    "los modifiques",
];
const BEFORE_THE_PATH: &[&str] = &[
    "the",
    "a",
    "an",
    "any",
    "anything",
    "everything",
    "existing",
    "generated",
    "applied",
    "old",
    "file",
    "files",
    "folder",
    "directory",
    "code",
    "in",
    "inside",
    "under",
    "within",
    "of",
    "or",
    "and",
    "el",
    "la",
    "los",
    "las",
    "nada",
    "de",
    "en",
    "dentro",
    "fichero",
    "ficheros",
    "archivo",
    "archivos",
    "carpeta",
    "o",
    "ni",
];
const JOINING: &[&str] = &["and", "or", "nor", "y", "o", "ni"];
/// What may follow the path and leave the whole file as what is forbidden.
const AFTER_THE_PATH: &[&str] = &[
    "file",
    "files",
    "folder",
    "directory",
    "because",
    "since",
    "as",
    "instead",
    "porque",
    "ya",
    "-",
    "–",
    "—",
];
const CONDITIONS: &[&str] = &[
    "without", "unless", "until", "except", "before", "after", "if", "when", "while", "sin",
    "salvo", "excepto", "hasta", "antes", "después", "si", "cuando", "mientras",
];
/// A condition, unless a comma comes before: "never edit api/, only src/".
const LIMITS: &[&str] = &["only", "just", "solo", "sólo"];
const FILE_NOUNS: &[&str] = &[
    "file",
    "files",
    "folder",
    "directory",
    "migration",
    "migrations",
    "lockfile",
    "lockfiles",
    "snapshot",
    "snapshots",
    "fichero",
    "ficheros",
    "archivo",
    "archivos",
    "carpeta",
    "migración",
    "migraciones",
];

struct Word<'a> {
    /// As written, without the punctuation around it.
    text: &'a str,
    lower: String,
    quoted: bool,
    /// A comma or a parenthesis comes right after it.
    ends_clause: bool,
}

/// Reads `text`. `in_project` tells whether the project has a path.
#[must_use]
pub fn edit_orders(text: &str, in_project: &dyn Fn(&str) -> bool) -> EditOrders {
    let mut orders = EditOrders::default();
    let mut subject = None;
    for sentence in sentences(text) {
        let words = words_of(sentence);
        let about = subject_path(&words, in_project);
        if !has_condition(&words) {
            read_sentence(
                &words,
                about.or(subject.take()),
                about.is_some(),
                in_project,
                &mut orders,
            );
        }
        subject = about;
    }
    orders.paths.truncate(MAX_PATHS);
    orders.unnamed &= orders.paths.is_empty();
    orders
}

fn has_condition(words: &[Word]) -> bool {
    words.iter().enumerate().any(|(at, word)| {
        let lower = word.lower.as_str();
        CONDITIONS.contains(&lower)
            || (LIMITS.contains(&lower) && (at == 0 || !words[at - 1].ends_clause))
    })
}

fn read_sentence(
    words: &[Word],
    subject: Option<&str>,
    subject_is_here: bool,
    in_project: &dyn Fn(&str) -> bool,
    orders: &mut EditOrders,
) {
    for at in 0..words.len() {
        let Some(order) = order_at(words, at) else {
            continue;
        };
        let rest = skip(words, order.end, MANNER);
        let about_subject = if order.passive {
            subject_is_here
        } else {
            order.with_pronoun
                || words
                    .get(rest)
                    .is_some_and(|word| PRONOUNS.contains(&word.lower.as_str()))
        };
        if about_subject {
            if let Some(path) = subject {
                push_new(&mut orders.paths, path);
            }
            continue;
        }
        let named = object_paths(&words[order.end..], in_project);
        orders.unnamed |= named.is_empty()
            && words[order.end..]
                .iter()
                .take(MAX_WORDS_BEFORE)
                .any(|word| FILE_NOUNS.contains(&word.lower.as_str()));
        for path in named {
            push_new(&mut orders.paths, path);
        }
    }
}

struct Order {
    /// The index of the word after the verb.
    end: usize,
    /// "must not be edited": what it forbids comes before.
    passive: bool,
    with_pronoun: bool,
}

fn order_at(words: &[Word], at: usize) -> Option<Order> {
    let lower = |i: usize| words.get(i).map_or("", |word| word.lower.as_str());
    let opens = at == 0 || words[at - 1].ends_clause || OPENING.contains(&lower(at - 1));
    let must_not = MUST_NOT.contains(&lower(at)) && lower(at + 1) == "not";
    let do_not = lower(at) == "do" && lower(at + 1) == "not" && opens;
    let after = if must_not || do_not {
        at + 2
    } else if matches!(lower(at), "mustn't" | "shouldn't") || NEVER.contains(&lower(at)) {
        at + 1
    } else {
        return None;
    };
    if matches!(lower(after), "be" | "se") && EDITED.contains(&lower(after + 1)) {
        return Some(Order {
            end: after + 2,
            passive: true,
            with_pronoun: false,
        });
    }
    let pronoun_and_verb = format!("{} {}", lower(after), lower(after + 1));
    if SPANISH_WITH_PRONOUN.contains(&pronoun_and_verb.as_str()) {
        return Some(Order {
            end: after + 2,
            passive: false,
            with_pronoun: true,
        });
    }
    let verb = skip(words, after, MANNER);
    let is_order = opens || after > at + 1 || lower(verb).ends_with("es");
    if !is_order || !EDITING.contains(&lower(verb)) {
        return None;
    }
    let mut end = verb + 1;
    while JOINING.contains(&lower(end)) && EDITING.contains(&lower(end + 1)) {
        end += 2;
    }
    Some(Order {
        end,
        passive: false,
        with_pronoun: false,
    })
}

/// The paths that come right after the verb.
fn object_paths<'a>(words: &[Word<'a>], in_project: &dyn Fn(&str) -> bool) -> Vec<&'a str> {
    let mut paths = Vec::new();
    let mut last = 0;
    for (i, word) in words.iter().enumerate() {
        if let Some(path) = path_in(word, in_project) {
            paths.push(path);
            last = i;
            continue;
        }
        let lower = word.lower.as_str();
        let too_far = i - last > MAX_WORDS_BEFORE || !BEFORE_THE_PATH.contains(&lower);
        let list_is_over = !paths.is_empty()
            && i == last + 1
            && !words[last].ends_clause
            && !JOINING.contains(&lower);
        if too_far || list_is_over {
            break;
        }
    }
    if paths.is_empty() {
        return paths;
    }
    let whole = words[last].ends_clause
        || words.get(last + 1).is_none_or(|next| {
            let next = next.lower.as_str();
            AFTER_THE_PATH.contains(&next) || MANNER.contains(&next) || JOINING.contains(&next)
        });
    if whole { paths } else { Vec::new() }
}

/// `src/colors.css` in "The file src/colors.css is generated".
fn subject_path<'a>(words: &[Word<'a>], in_project: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    words
        .iter()
        .take(3)
        .find(|word| !BEFORE_THE_PATH.contains(&word.lower.as_str()))
        .and_then(|word| path_in(word, in_project))
}

fn path_in<'a>(word: &Word<'a>, in_project: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    let path = word.text.trim_start_matches("./");
    let looks_like_one = word.quoted || path.contains(['/', '.']);
    let is_inside = path.contains(char::is_alphanumeric)
        && !path.starts_with(['/', '~', '$', '-'])
        && !path.contains("://")
        && path.split('/').all(|part| part != "..");
    let fixed = path.split(['*', '?']).next().unwrap_or_default();
    let known = if fixed.len() == path.len() {
        path
    } else {
        fixed.rsplit_once('/')?.0
    };
    (looks_like_one && is_inside && in_project(known)).then_some(path)
}

fn skip(words: &[Word], mut at: usize, these: &[&str]) -> usize {
    while words
        .get(at)
        .is_some_and(|word| these.contains(&word.lower.as_str()))
    {
        at += 1;
    }
    at
}

fn push_new(paths: &mut Vec<String>, path: &str) {
    if !paths.iter().any(|known| known == path) {
        paths.push(path.to_string());
    }
}

/// A period inside `src/colors.css` does not end a sentence.
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|line| {
        let mut found = Vec::new();
        let mut start = 0;
        for (at, c) in line.char_indices() {
            let end = at + c.len_utf8();
            if matches!(c, '.' | '!' | '?' | ';' | ':')
                && line[end..].chars().next().is_none_or(char::is_whitespace)
            {
                found.push(&line[start..at]);
                start = end;
            }
        }
        found.push(&line[start..]);
        found
    })
}

fn words_of(sentence: &str) -> Vec<Word<'_>> {
    const AROUND: &[char] = &['`', '\'', '"', '*', '(', '[', '«', '“'];
    const BEHIND: &[char] = &['`', '\'', '"', '*', ')', ']', '»', '”', ','];
    sentence
        .split_whitespace()
        .filter_map(|raw| {
            let is_glob = raw.contains('/') && raw.contains('*');
            let keep = |c: char| !(is_glob && c == '*');
            let text = raw
                .trim_start_matches(|c| AROUND.contains(&c) && keep(c))
                .trim_end_matches(|c| BEHIND.contains(&c) && keep(c));
            (!text.is_empty()).then(|| Word {
                text,
                lower: text.to_lowercase().replace('’', "'"),
                quoted: raw.contains('`'),
                ends_clause: raw.ends_with([',', ')']),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> EditOrders {
        const PROJECT: &[&str] = &[
            "src",
            "src/",
            "src/colors.css",
            "src/gen",
            "src/app.ts",
            "api",
            "api/",
            "migrations",
            "migrations/",
            "package.json",
            "bun.lock",
            "tests",
            "tests/",
        ];
        edit_orders(text, &|path| PROJECT.contains(&path))
    }

    #[test]
    fn it_reads_the_files_that_a_lesson_says_not_to_edit() {
        for (text, paths) in [
            (
                "Never edit generated src/colors.css",
                vec!["src/colors.css"],
            ),
            (
                "src/colors.css is generated and hand edits get lost. Never edit it directly; change tokens.json.",
                vec!["src/colors.css"],
            ),
            (
                "What: Never modify files inside api/; only edit files in src/.",
                vec!["api/"],
            ),
            (
                "Don't touch `bun.lock` or `src/gen` by hand, run bun install.",
                vec!["bun.lock", "src/gen"],
            ),
            (
                "Never edit or change migrations/*.sql",
                vec!["migrations/*.sql"],
            ),
            ("The user said: do not modify `api`.", vec!["api"]),
            (
                "You must never edit ./src/colors.css.",
                vec!["src/colors.css"],
            ),
            (
                "src/colors.css must not be edited by hand",
                vec!["src/colors.css"],
            ),
            (
                "**Never** edit `src/colors.css`, it is generated",
                vec!["src/colors.css"],
            ),
            ("No edites src/colors.css a mano", vec!["src/colors.css"]),
            (
                "src/colors.css se genera. Nunca lo edites.",
                vec!["src/colors.css"],
            ),
            (
                "El fichero src/colors.css no se toca",
                vec!["src/colors.css"],
            ),
            ("Nunca tocar nada de api/", vec!["api/"]),
            (
                "Never change anything in api/, only edit files in src/.",
                vec!["api/"],
            ),
        ] {
            assert_eq!(read(text).paths, paths, "{text}");
        }
    }

    #[test]
    fn an_order_with_a_condition_or_about_a_part_of_a_file_guards_nothing() {
        for text in [
            "Never edit package.json without running bun install",
            "Do not change src/app.ts before the release",
            "Never change the version in package.json",
            "Never edit package.json scripts",
            "Don't edit src/app.ts to make the tests pass",
            "Never change the port. It is in src/app.ts",
            "The port in src/app.ts is fixed. Never change it.",
            "src/app.ts reads the port. Edit src/colors.css.",
            "The hooks don't edit src/app.ts",
            "The formatter does not touch src/colors.css",
            "Never edit src/missing.css",
            "Never edit /etc/hosts or ~/.zshrc",
            "Never edit tests to make them pass",
            "Never edit api/, only if the user asks",
            "Only edit src/app.ts by hand, never edit src/colors.css without asking",
            "Never delete src/app.ts",
            "Never commit bun.lock",
            "Use src/colors.css, never src/app.ts",
            "No uses src/app.ts",
            "Never edit",
            "Never",
            "",
        ] {
            assert_eq!(read(text).paths, Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn an_order_about_files_that_names_none_asks_for_them() {
        assert!(read("Never edit an applied migration: add a new file.").unnamed);
        assert!(read("Never edit existing migrations").unnamed);
        assert!(read("No edites los ficheros generados").unnamed);
        assert!(!read("Never edit src/colors.css, a generated file").unnamed);
        assert!(!read("Never change the greeting").unnamed);
        assert!(!read("Never edit a migration without a backup").unnamed);
    }
}
