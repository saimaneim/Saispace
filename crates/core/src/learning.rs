use crate::correction_model;
use serde_json::Value;

/// Added to a prompt that may be a correction. The agent decides: it has read the
/// conversation, and a rule or a filter has only read one message.
pub const CORRECTION_REMINDER: &str = r#"Is the user unhappy with what you did, said or missed (a complaint, "I don't like it", "??", a repeated order)? Then, once resolved, save the lasting rule as a `preference`, or your mistake's cause as a `bugfix`. New requests, tweaks, questions and other people's words don't count: ignore this."#;

/// The same question once the session has read it whole: half of the ordinary
/// prompts get it, and each one stays in the context.
pub const CORRECTION_REMINDER_AGAIN: &str = "Again: is the user unhappy with your work? Once resolved, save the rule or the cause. If not, ignore this.";

/// For a prompt that only resembles a correction: most of them are not one, and
/// the line stays in the context whatever the answer.
pub const DOUBT_REMINDER: &str =
    "If this corrects you, save the rule or your mistake's cause once resolved. Else ignore this.";

/// For a rule set without a complaint, which the reminder above rules out.
pub const RULE_REMINDER: &str = "Does the user set a rule for later work too, not only for this task? Then save it as a `preference` (or update it through its `topic_key`). Otherwise ignore this.";

pub const STOP_REMINDER: &str = "There were corrections or repeated errors with no lesson saved in saispace. Save a lasting rule as a `preference` (or update it through its `topic_key`) and a non-obvious cause as a `bugfix`; if nothing lasting came out of it, finish without saving.";

/// Every rule reads the same start of a prompt: past it, a long message quotes
/// logs, code and other people.
const MAX_PROMPT_CHARS: usize = correction_model::MAX_CHARS;
/// Token emitted at the start of the text and after each sentence break.
const SENTENCE: &str = "\u{1}";
/// User-role transcript entries written by harnesses, not by the user.
const SYNTHETIC_PREFIXES: &[&str] = &[
    "Delegated task",
    "Used MCP tool",
    "[T3 Code",
    "[Request interrupted",
    "This session is being continued",
    "Caveat:",
    "Base directory for this skill",
];
/// Blocks a harness wraps around text the user did not type: pastes, system
/// reminders, T3 Code's attachment context and its quotes of the agent.
const IGNORED_TAGS: &[&str] = &[
    "pasted_content",
    "system-reminder",
    "t3_context",
    CITATIONS_TAG,
];
/// T3 Code quotes the agent's own words in this block: only each quote's
/// `comment` was written by the user, and it often is the correction itself.
const CITATIONS_TAG: &str = "assistant_citations";

const CORRECTION_PHRASES: &[&[&str]] = &[
    &["no", "hagas"],
    &["no", "lo", "hagas"],
    &["no", "me", "hagas"],
    &["no", "me", "lo", "hagas"],
    &["no", "le", "hagas"],
    &["no", "vuelvas", "a"],
    &["no", "uses"],
    &["no", "lo", "uses"],
    &["no", "pongas"],
    &["no", "toques"],
    &["no", "borres"],
    &["no", "cambies"],
    &["no", "modifiques"],
    &["no", "edites"],
    &["no", "agregues"],
    &["no", "anadas"],
    &["no", "metas"],
    &["no", "ejecutes"],
    &["no", "corras"],
    &["te", "dije"],
    &["te", "lo", "dije"],
    &["te", "he", "dicho"],
    // "otra vez" alone is often a plain request ("corre otra vez los tests").
    &["otra", "vez", "lo", "mismo"],
    &["otra", "vez", "igual"],
    &["otra", "vez", "mal"],
    &["otra", "vez", "con", "eso"],
    &["de", "nuevo", "lo", "mismo"],
    &["again", "the", "same"],
    &["hiciste", "mal"],
    &["lo", "haces", "mal"],
    &["estas", "ignorando"],
    // "aprende que…" asks for exactly what a preference stores.
    &["aprende", "que"],
    &["aprende", "esto"],
    &["aprende", "eso"],
    &["hasta", "cuando", "te"],
    &["de", "mierda"],
    &["una", "mierda"],
    &[SENTENCE, "para", "de"],
    // Rule words count only when they open a sentence ("Nunca uses unwrap"),
    // not inside one ("explica por qué nunca pasa").
    &[SENTENCE, "nunca"],
    &[SENTENCE, "jamas"],
    &["siempre", "en"],
    &["nunca", "uses"],
    &["nunca", "hagas"],
    &["always", "use"],
    &["never", "use"],
    &["por", "que", "hiciste"],
    &["por", "que", "lo", "hiciste"],
    &["por", "que", "me", "hiciste"],
    &["por", "que", "cambiaste"],
    &["por", "que", "borraste"],
    &["por", "que", "tocaste"],
    &["por", "que", "usaste"],
    &["por", "que", "pusiste"],
    &["por", "que", "modificaste"],
    &["por", "que", "editaste"],
    &["por", "que", "quitaste"],
    &["para", "que", "hiciste"],
    &["porque", "hiciste"],
    &["no", "te", "pedi"],
    &["no", "te", "lo", "pedi"],
    &["no", "pedi"],
    &["no", "he", "pedido"],
    &["nadie", "te", "pidio"],
    &["te", "equivocaste"],
    &["estas", "equivocado"],
    &["estas", "equivocada"],
    &["cometiste", "un", "error"],
    &["no", "es", "lo", "que", "pedi"],
    &["no", "es", "lo", "que", "te", "pedi"],
    &["no", "es", "lo", "que", "queria"],
    &["no", "es", "lo", "que", "quise"],
    &["no", "es", "lo", "que", "esperaba"],
    &["no", "es", "lo", "que", "necesitaba"],
    &["no", "es", "lo", "que", "solicite"],
    &["de", "ahora", "en", "adelante"],
    &["i", "told", "you"],
    &["already", "told", "you"],
    &["you're", "wrong"],
    &["youre", "wrong"],
    &["got", "it", "wrong"],
    &["stop", "doing"],
    &["stop", "using"],
    &["stop", "editing"],
    &["stop", "changing"],
    &["stop", "touching"],
    &["stop", "adding"],
    &["stop", "deleting"],
    &["stop", "modifying"],
    &["stop", "making"],
    &[SENTENCE, "never"],
    &[SENTENCE, "always"],
    &["why", "did", "you"],
    &["why", "would", "you"],
    &["why'd", "you"],
    &["whyd", "you"],
    &["why", "didn't", "you"],
    &["why", "didnt", "you"],
    &["i've", "told", "you"],
    &["ive", "told", "you"],
    &["not", "what", "i", "asked"],
    &["wasn't", "what", "i", "asked"],
    &["wasnt", "what", "i", "asked"],
    &["not", "what", "i", "wanted"],
    &["i", "didn't", "ask"],
    &["i", "didnt", "ask"],
    &["i", "did", "not", "ask"],
    &["you", "broke"],
    &["you", "messed", "up"],
    &["from", "now", "on"],
    // Durable rules stated as corrections.
    &["going", "forward"],
    &["de", "aqui", "en", "adelante"],
    // Corrective preference: "mejor usa X" replaces the agent's choice.
    &["mejor", "usa"],
    &["mejor", "usar"],
    &["mejor", "haz"],
    &["mejor", "pon"],
    &["mejor", "cambia"],
    &["mejor", "deja"],
    &["mejor", "prefiere"],
    &["mejor", "quita"],
    &["mejor", "borra"],
    // Reminders of an unfulfilled request or a previous agreement.
    &["no", "hace", "falta"],
    &["no", "hacen", "falta"],
    &["te", "pedi"],
    &["ya", "acordamos"],
    &["ya", "lo", "acordamos"],
    &["como", "acordamos"],
    &["como", "lo", "acordamos"],
    &["como", "habiamos", "acordado"],
    &["habiamos", "acordado"],
    &["ya", "lo", "habiamos", "acordado"],
    &["segun", "lo", "acordado"],
    &["we", "agreed"],
    &["we", "had", "agreed"],
    &["had", "agreed"],
    &["like", "we", "agreed"],
    &["as", "we", "agreed"],
    &["like", "we", "decided"],
    &["as", "we", "decided"],
    &["we", "decided", "on"],
    // Present-tense blame on the agent's output.
    &["esto", "rompe"],
    &["eso", "rompe"],
    &["esto", "falla"],
    &["eso", "falla"],
    &["esto", "no", "funciona"],
    &["eso", "no", "funciona"],
    &["esto", "causa"],
    &["eso", "causa"],
    &["esto", "provoca"],
    &["this", "is", "slower"],
    &["that", "is", "slower"],
    // 2nd-person destructive past-tense blame in English.
    &["you", "deleted"],
    &["you", "overwrote"],
    &["you", "wiped"],
    &["you", "clobbered"],
    &["you", "reverted"],
    &["you've", "deleted"],
    &["you've", "overwrote"],
    &["you've", "wiped"],
    &["you've", "clobbered"],
    &["you've", "reverted"],
    // Correction of a wrong reference or direction.
    &["wasnt", "what", "i"],
    &["wasn't", "what", "i"],
    &["i", "meant"],
    &["queria", "decir"],
    &["quise", "decir"],
    &["that's", "backwards"],
    &["thats", "backwards"],
    &["you", "have", "it", "backwards"],
    &["es", "al", "reves"],
    &["esta", "al", "reves"],
    &["quedo", "al", "reves"],
    &["tienes", "al", "reves"],
    &["todo", "al", "reves"],
    &["esta", "invertido"],
    &["esta", "invertida"],
    // Direct rollback commands.
    &[SENTENCE, "wrong"],
    &[SENTENCE, "revert"],
    &[SENTENCE, "undo"],
    &[SENTENCE, "rollback"],
    &[SENTENCE, "revierte"],
    &[SENTENCE, "deshaz"],
    &["revert", "that"],
    &["undo", "that"],
    &["revert", "it"],
    &["undo", "it"],
    &["revert", "the", "change"],
    &["undo", "the", "change"],
    // Repetition and frustration markers.
    &["otra", "vez", "mas"],
    &["otra", "vez", "te"],
    &["otra", "vez", "me"],
    &["ya", "otra", "vez"],
    &["you", "keep", "doing"],
    &["you", "keep", "using"],
    &["you", "keep", "making"],
    &["sigues", "haciendo"],
    &["sigues", "usando"],
    &["estoy", "harto"],
    &["estoy", "harta"],
    &["same", "mistake"],
    &["same", "mistakes"],
    &["mismo", "error"],
    &["mismo", "problema"],
    &["not", "again"],
    &["ya", "basta"],
    &["basta", "de"],
    &["cambia", "eso"],
    // Insults and swearing aimed at the agent: in real chats they open most
    // corrections that name no rule ("coño que no", "la estás cagando").
    &["imbecil"],
    &["idiota"],
    &["estupido"],
    &["webon"],
    &["huevon"],
    &["pendejo"],
    &["pnjo"],
    &["cabron"],
    // "coño" is tokenized without the tilde.
    &["cono"],
    &["wtf"],
    &["la", "estas", "cagando"],
    &["la", "cagaste"],
    &["no", "te", "pongas", "tonto"],
    &["no", "te", "hagas", "el"],
    // Too long or unclear answers.
    &["mas", "corto"],
    &["mas", "resumido"],
    &["mas", "entendible"],
    &["demasiado", "largo"],
    &["exageradamente", "largo"],
    &["sobreexplicas"],
    &["no", "se", "entiende"],
    &["no", "entiendo", "ni"],
    &["no", "entendi", "ni"],
    &["sin", "formato"],
    &["too", "long"],
    &["too", "verbose"],
    // Work outside the request.
    &["fuera", "de", "scope"],
    &["va", "del", "scope"],
    &["fuera", "del", "scope"],
    &["fuera", "del", "alcance"],
    &["no", "tiene", "nada", "que", "ver"],
    &["nadie", "lo", "pidio"],
    &["no", "lo", "pidio", "nadie"],
    &["out", "of", "scope"],
    // Reminders of what was asked.
    &["te", "lo", "pedi"],
    &["te", "la", "pedi"],
    &["si", "te", "lo", "pedi"],
    &["si", "te", "la", "pedi"],
    // Blame on the result.
    &["se", "ve", "horrible"],
    &["se", "ven", "horribles"],
    &["se", "ve", "fatal"],
    &["se", "ven", "super", "mal"],
    &["se", "ve", "super", "mal"],
    &["esta", "horrible"],
    &["parece", "hecho", "por", "ia"],
    &["totalmente", "equivocado"],
    &["puedes", "hacerlo", "mejor"],
    &["se", "ve", "feo"],
    &["se", "ve", "raro"],
    &["esta", "feo"],
    &["odio", "esto"],
    &["odio", "que"],
    &["robotizado"],
    &["revisa", "la", "mierda"],
    &["empeoraste"],
    &["enpeoraste"],
];

/// State-blame phrases ("está mal", "is wrong"): they signal a correction only
/// when they are not part of a question or a conditional, which is checked by
/// looking at the words right before the match.
const WEAK_CORRECTION_PHRASES: &[&[&str]] = &[
    // Style and "nothing changed" complaints: corrective unless asked or
    // conditional ("¿es más fácil así?", "si sigue igual, reinicia").
    &["mas", "facil"],
    &["mas", "simple"],
    &["muy", "largo"],
    &["sigue", "igual"],
    &["no", "cambia", "nada"],
    &["esta", "mal"],
    &["esta", "muy", "mal"],
    &["estan", "mal"],
    &["estan", "muy", "mal"],
    &["salio", "mal"],
    &["quedo", "mal"],
    &["no", "es", "asi"],
    &["no", "era", "asi"],
    &["asi", "no"],
    &["no", "debe"],
    &["no", "deben"],
    &["no", "deberia"],
    &["no", "deberias"],
    &["no", "debia"],
    &["no", "debias"],
    &["no", "debian"],
    &["this", "breaks"],
    &["that", "breaks"],
    &["this", "fails"],
    &["that", "fails"],
    &["this", "causes"],
    &["that", "causes"],
    &["this", "doesn't", "work"],
    &["that", "doesn't", "work"],
    &["is", "wrong"],
    &["it's", "wrong"],
    &["its", "wrong"],
    &["thats", "wrong"],
    &["that's", "wrong"],
    &["is", "backwards"],
    &["it's", "backwards"],
    &["its", "backwards"],
];

/// Question/conditional words that suppress a weak phrase when one of them sits
/// just before it inside the same sentence ("¿qué está mal?", "check if the
/// date is wrong", "si el archivo está mal formado, devuelve 400").
const WEAK_GUARD_TOKENS: &[&str] = &[
    "que",
    "si",
    "cuando",
    "cual",
    "donde",
    "quien",
    "cuanto",
    "what",
    "when",
    "if",
    "so",
    "whether",
    "check",
    "verify",
    "mira",
    "revisa",
    "comprueba",
    "depends",
];

/// Corrective Spanish verbs in the second-person negated subjunctive. An
/// explicit inventory avoids treating present indicatives and English nouns as
/// commands merely because they end in -as/-es.
pub(crate) const NEGATED_SUBJUNCTIVE_VERBS: &[&str] = &[
    "agregues",
    "anadas",
    "asumas",
    "borres",
    "cambies",
    "cites",
    "corras",
    "dejes",
    "dependas",
    "despliegues",
    "dupliques",
    "edites",
    "ejecutes",
    "elimines",
    "escribas",
    "expliques",
    "hables",
    "hagas",
    "ignores",
    "inventes",
    "menciones",
    "metas",
    "mezcles",
    "mientas",
    "modifiques",
    "muevas",
    "pongas",
    "preguntes",
    "quites",
    "renombres",
    "repitas",
    "rompas",
    "sigas",
    "sobreexpliques",
    "sobrescribas",
    "subas",
    "toques",
    "uses",
];

/// Destructive or corrective second-person past forms that can express blame.
const SECOND_PERSON_PAST_VERBS: &[&str] = &[
    "borraste",
    "cambiaste",
    "editaste",
    "eliminaste",
    "metiste",
    "modificaste",
    "moviste",
    "pusiste",
    "quitaste",
    "revertiste",
    "rompiste",
    "sobrescribiste",
    "tocaste",
];

/// Verbs that make a bare English negation a command about code or behaviour.
const ENGLISH_NEGATED_ACTIONS: &[&str] = &[
    "add", "change", "commit", "create", "delete", "do", "edit", "install", "mock", "move", "push",
    "remove", "rename", "rewrite", "run", "touch", "use",
];

/// Imperatives that turn a temporal discourse marker into a durable rule.
const DURABLE_RULE_COMPLEMENTS: &[&str] = &[
    "actualiza",
    "agrega",
    "anade",
    "borra",
    "cambia",
    "corre",
    "crea",
    "documenta",
    "ejecuta",
    "escribe",
    "evita",
    "genera",
    "guarda",
    "haz",
    "incluye",
    "manten",
    "pon",
    "prefiere",
    "quita",
    "responde",
    "revisa",
    "usa",
    "utiliza",
    "valida",
];

/// Imperative stems that, carrying a clitic ("cámbialo"), command the agent to
/// redo part of its own previous work.
const CORRECTIVE_ENCLITIC_STEMS: &[&str] = &[
    "cambia",
    "quita",
    "borra",
    "elimina",
    "arregla",
    "corrige",
    "reemplaza",
    "reverte",
    "revierte",
    "mueve",
    "saca",
    "renombra",
    "actualiza",
    "deshaz",
    "deja",
    "retira",
];

const CORRECTIVE_ENCLITIC_SUFFIXES: &[&str] =
    &["lo", "la", "los", "las", "selo", "sela", "selos", "selas"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TranscriptSignals {
    pub corrections: usize,
    pub failed_tools: usize,
    pub saved_after_last_correction: bool,
    pub edits: usize,
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let target = needle.as_bytes();
    if target.is_empty() || haystack.len() < target.len() {
        return None;
    }
    haystack
        .as_bytes()
        .windows(target.len())
        .position(|w| w.eq_ignore_ascii_case(target))
        .filter(|&idx| haystack.is_char_boundary(idx))
}

enum TagSkip {
    Matched(usize),
    UnclosedTag(usize),
    NoCloseBracket,
}

fn match_ignored_tag_end(rest_after_lt: &str, unclosed_mask: u8) -> TagSkip {
    for (idx, &tag) in IGNORED_TAGS.iter().enumerate() {
        if unclosed_mask & (1 << idx) != 0 {
            continue;
        }
        let len = tag.len();
        if rest_after_lt.len() <= len {
            continue;
        }
        let bytes = rest_after_lt.as_bytes();
        if !bytes[..len].eq_ignore_ascii_case(tag.as_bytes()) {
            continue;
        }
        let delim = bytes[len];
        if delim != b'>' && !delim.is_ascii_whitespace() {
            continue;
        }
        let Some(open_close) = rest_after_lt[len..].find('>') else {
            return TagSkip::NoCloseBracket;
        };
        let after_open = len + open_close + 1;
        let Some(close_end) = close_tag_end(&rest_after_lt[after_open..], tag) else {
            return TagSkip::UnclosedTag(idx);
        };
        return TagSkip::Matched(after_open + close_end);
    }
    TagSkip::Matched(0)
}

/// End of the first closing `</tag>` in `text`. Attributes are allowed: T3
/// Code closes a paste as `</pasted_content id="…">`.
fn close_tag_end(text: &str, tag: &str) -> Option<usize> {
    let open = format!("</{tag}");
    let mut from = 0;
    while let Some(rel) = find_ascii_ci(&text[from..], &open) {
        let after = from + rel + open.len();
        match text.as_bytes().get(after) {
            Some(b'>') => return Some(after + 1),
            Some(c) if c.is_ascii_whitespace() => {
                return text[after..].find('>').map(|gt| after + gt + 1);
            }
            _ => from = after,
        }
    }
    None
}

/// The user's comments on quoted agent text, one per line; the quotes
/// themselves are the agent's words and are dropped.
fn citation_comments(block: &str) -> String {
    let Some(start) = block.find('[') else {
        return String::new();
    };
    let Some(end) = block.rfind(']') else {
        return String::new();
    };
    let Ok(Value::Array(quotes)) = serde_json::from_str::<Value>(&block[start..=end]) else {
        return String::new();
    };
    quotes
        .iter()
        .filter_map(|q| q.pointer("/citation/comment").and_then(Value::as_str))
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn strip_ignored_tags(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    let mut pos = 0;
    let mut unclosed_mask = 0u8;
    while let Some(rel_lt) = prompt[pos..].find('<') {
        let lt = pos + rel_lt;
        out.push_str(&prompt[pos..lt]);
        match match_ignored_tag_end(&prompt[lt + 1..], unclosed_mask) {
            TagSkip::Matched(0) => {
                out.push('<');
                pos = lt + 1;
            }
            TagSkip::Matched(skip_len) => {
                let block = &prompt[lt + 1..lt + 1 + skip_len];
                if block
                    .get(..CITATIONS_TAG.len())
                    .is_some_and(|name| name.eq_ignore_ascii_case(CITATIONS_TAG))
                {
                    out.push('\n');
                    out.push_str(&citation_comments(block));
                    out.push('\n');
                }
                pos = lt + 1 + skip_len;
            }
            TagSkip::UnclosedTag(idx) => {
                unclosed_mask |= 1 << idx;
                out.push('<');
                pos = lt + 1;
            }
            TagSkip::NoCloseBracket => {
                out.push_str(&prompt[lt..]);
                return out;
            }
        }
    }
    out.push_str(&prompt[pos..]);
    out
}

/// Marks that a harness leaves inside what the user typed: its own comments,
/// attachments and references to a quote.
const HARNESS_MARKS: &[(&str, &str)] = &[
    ("<!--", "-->"),
    ("[Image: ", "]"),
    ("[Attached ", "]"),
    ("[assistant-quote-", "]"),
];

/// What the user typed: no harness text and no quoted lines, which are the
/// words of the agent or of somebody else.
#[must_use]
pub fn own_words(prompt: &str) -> String {
    let mut text = strip_ignored_tags(prompt);
    for (open, close) in HARNESS_MARKS {
        text = without_spans(&text, open, close);
    }
    text.lines()
        .filter(|line| !line.trim_start().starts_with('>'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn without_spans(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let inside = start + open.len();
        let Some(length) = rest[inside..].find(close) else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[inside + length + close.len()..];
    }
    out.push_str(rest);
    out
}

pub(crate) fn deaccent(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'ç' => 'c',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ý' | 'ÿ' => 'y',
        _ => c,
    }
}

pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut norm = Vec::with_capacity(text.len());
    for c in text.chars() {
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        let normalized = match c {
            '’' | '‘' | 'ʼ' => '\'',
            other => other,
        };
        for lc in normalized.to_lowercase() {
            norm.push(deaccent(lc));
        }
    }

    let mut tokens = vec![SENTENCE.to_string()];
    let mut current = String::new();
    for (i, &c) in norm.iter().enumerate() {
        let joiner_between_alnum = matches!(c, '\'' | '-')
            && i > 0
            && i + 1 < norm.len()
            && norm[i - 1].is_alphanumeric()
            && norm[i + 1].is_alphanumeric();
        if c.is_alphanumeric() || c == '_' || joiner_between_alnum {
            current.push(c);
        } else {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            if matches!(c, '.' | '!' | '?' | '\n' | ';' | ':' | '¡' | '¿')
                && tokens.last().is_some_and(|t| t != SENTENCE)
            {
                tokens.push(SENTENCE.to_string());
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// True when `phrase` occurs in `tokens` starting exactly at `start`.
fn phrase_at(tokens: &[String], phrase: &[&str], start: usize) -> bool {
    start + phrase.len() <= tokens.len()
        && tokens[start..start + phrase.len()]
            .iter()
            .zip(phrase)
            .all(|(a, b)| a.as_str() == *b)
}

/// A weak phrase only counts when no question/conditional word sits just
/// before it inside the same sentence.
fn weak_phrase_is_guarded(tokens: &[String], start: usize) -> bool {
    let lo = start.saturating_sub(6);
    tokens[lo..start]
        .iter()
        .rev()
        .take_while(|t| t.as_str() != SENTENCE)
        .any(|t| WEAK_GUARD_TOKENS.contains(&t.as_str()))
}

/// Second-person subjunctive after "no" ("no borres", "no inventes").
fn negated_subjunctive_es(word: &str) -> bool {
    NEGATED_SUBJUNCTIVE_VERBS.contains(&word)
}

fn second_person_past_es(word: &str) -> bool {
    SECOND_PERSON_PAST_VERBS.contains(&word)
}

fn sentence_start(tokens: &[String], i: usize) -> usize {
    tokens[..i]
        .iter()
        .rposition(|t| t.as_str() == SENTENCE)
        .map_or(0, |p| p + 1)
}

/// Past-tense blame needs both a corrective verb and a blaming context. Neutral
/// questions opened by qué/cómo/dónde/cuándo never qualify.
fn second_person_past_blame_at(tokens: &[String], i: usize) -> bool {
    if !second_person_past_es(tokens[i].as_str()) {
        return false;
    }
    let start = sentence_start(tokens, i);
    let neutral_question = tokens[start..i].iter().enumerate().any(|(offset, t)| {
        let absolute = start + offset;
        match t.as_str() {
            "como" | "donde" | "cuando" => true,
            "que" => absolute == 0 || !matches!(tokens[absolute - 1].as_str(), "por" | "para"),
            _ => false,
        }
    });
    if neutral_question {
        return false;
    }
    if start == i
        || tokens
            .get(i.wrapping_sub(1))
            .is_some_and(|t| matches!(t.as_str(), "lo" | "la" | "los" | "las"))
    {
        return true;
    }
    tokens[start..i]
        .windows(2)
        .any(|w| matches!(w[0].as_str(), "por" | "para") && w[1].as_str() == "que")
}

/// "No era X, era Y" and "no era X sino Y" correct a reference; a bare "no
/// era" is just a statement about a previous state.
fn contrastive_no_era_at(tokens: &[String], i: usize) -> bool {
    if !phrase_at(tokens, &["no", "era"], i) {
        return false;
    }
    let mut seen_contrasted_term = false;
    for token in &tokens[i + 2..] {
        if token.as_str() == SENTENCE {
            break;
        }
        if seen_contrasted_term && matches!(token.as_str(), "era" | "sino") {
            return true;
        }
        seen_contrasted_term = true;
    }
    false
}

fn english_negated_action_at(tokens: &[String], i: usize) -> bool {
    let action_index = match tokens[i].as_str() {
        "don't" | "dont" => i + 1,
        "do" if tokens.get(i + 1).is_some_and(|t| t == "not") => i + 2,
        _ => return false,
    };
    tokens
        .get(action_index)
        .is_some_and(|t| ENGLISH_NEGATED_ACTIONS.contains(&t.as_str()))
}

fn durable_rule_at(tokens: &[String], i: usize) -> bool {
    let action_index = if phrase_at(tokens, &["desde", "ahora"], i)
        || phrase_at(tokens, &["desde", "hoy"], i)
        || phrase_at(tokens, &["desde", "ya"], i)
    {
        i + 2
    } else if phrase_at(tokens, &["a", "partir", "de", "ahora"], i)
        || phrase_at(tokens, &["a", "partir", "de", "hoy"], i)
    {
        i + 4
    } else {
        return false;
    };
    tokens
        .get(action_index)
        .is_some_and(|t| DURABLE_RULE_COMPLEMENTS.contains(&t.as_str()))
}

/// "deja de preguntar", also with a clitic: "deja de preguntarme". Only where
/// an order fits: "el botón deja de funcionar" reports a symptom.
fn deja_de_infinitive_at(tokens: &[String], i: usize) -> bool {
    const BEFORE_AN_ORDER: &[&str] = &[SENTENCE, "ya", "favor", "porfa", "oye"];
    const CLITICS: &[&str] = &[
        "me", "te", "lo", "la", "le", "nos", "los", "las", "les", "se",
    ];
    let infinitive = |word: &str| {
        ["ar", "er", "ir"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
    };
    phrase_at(tokens, &["deja", "de"], i)
        && i.checked_sub(1)
            .is_some_and(|before| BEFORE_AN_ORDER.contains(&tokens[before].as_str()))
        && tokens.get(i + 2).is_some_and(|t| {
            infinitive(t)
                || CLITICS
                    .iter()
                    .any(|clitic| t.strip_suffix(clitic).is_some_and(infinitive))
        })
}

/// Imperative of a corrective verb plus clitic ("cámbialo", "reviértela").
fn corrective_enclitic(word: &str) -> bool {
    CORRECTIVE_ENCLITIC_SUFFIXES.iter().any(|suffix| {
        word.strip_suffix(suffix)
            .is_some_and(|stem| stem.len() >= 4 && CORRECTIVE_ENCLITIC_STEMS.contains(&stem))
    })
}

fn neutral_deja_enclitic_at(tokens: &[String], i: usize) -> bool {
    let Some(suffix) = tokens[i].as_str().strip_prefix("deja") else {
        return false;
    };
    if !CORRECTIVE_ENCLITIC_SUFFIXES.contains(&suffix) {
        return false;
    }
    let next = tokens.get(i + 1).map(String::as_str);
    matches!(next, Some("asi" | "igual"))
        || (next == Some("como")
            && tokens
                .get(i + 2)
                .is_some_and(|t| matches!(t.as_str(), "esta" | "estaba")))
}

/// Words that only accept what the agent proposed ("Sí, bórralo").
const CONSENT_TOKENS: &[&str] = &[
    "si", "ok", "okay", "vale", "dale", "claro", "perfecto", "listo", "yes", "sure",
];

/// An enclitic right after a plain "yes" carries out the agent's own proposal.
fn consented_enclitic_at(tokens: &[String], i: usize) -> bool {
    let start = sentence_start(tokens, i);
    start < i
        && tokens[start..i]
            .iter()
            .all(|t| CONSENT_TOKENS.contains(&t.as_str()))
}

fn demonstrative_blame_is_guarded(tokens: &[String], start: usize) -> bool {
    matches!(tokens[start].as_str(), "this" | "that")
        && start
            .checked_sub(1)
            .is_some_and(|prev| tokens[prev].as_str() != SENTENCE)
}

/// Structural rules that generalize beyond the phrase lists.
fn lexical_signal_at(tokens: &[String], i: usize) -> bool {
    let word = tokens[i].as_str();
    if second_person_past_blame_at(tokens, i)
        || (corrective_enclitic(word)
            && !neutral_deja_enclitic_at(tokens, i)
            && !consented_enclitic_at(tokens, i))
        || english_negated_action_at(tokens, i)
        || durable_rule_at(tokens, i)
        || deja_de_infinitive_at(tokens, i)
        || contrastive_no_era_at(tokens, i)
    {
        return true;
    }
    let sentence_initial_siempre = word == "siempre"
        && i.checked_sub(1)
            .is_some_and(|prev| tokens[prev].as_str() == SENTENCE)
        && tokens.get(i + 1).is_none_or(|t| t != "que");
    sentence_initial_siempre
        || (word == "no" && {
            // "no borres", or with one object pronoun: "no los dupliques".
            let next = tokens.get(i + 1).map(String::as_str);
            let after_clitic = next
                .filter(|n| CLITICS.contains(n))
                .and_then(|_| tokens.get(i + 2).map(String::as_str));
            next.is_some_and(negated_subjunctive_es)
                || after_clitic.is_some_and(negated_subjunctive_es)
        })
}

const CLITICS: &[&str] = &[
    "me", "te", "lo", "la", "los", "las", "le", "les", "se", "nos",
];

fn correction_signal_at(tokens: &[String], i: usize) -> bool {
    if CORRECTION_PHRASES.iter().any(|p| phrase_at(tokens, p, i)) {
        return true;
    }
    if WEAK_CORRECTION_PHRASES
        .iter()
        .any(|p| phrase_at(tokens, p, i))
        && !weak_phrase_is_guarded(tokens, i)
        && !demonstrative_blame_is_guarded(tokens, i)
    {
        return true;
    }
    lexical_signal_at(tokens, i)
}

/// "??? lee lo que te puse": a burst of question marks is disbelief at the
/// agent's last answer, not a question. A line may open with it: each comment
/// on a quote and each reply to one starts its own line. `?? path` alone is a
/// line of `git status --short`, not the user.
fn question_burst(text: &str) -> bool {
    text.contains("???")
        || text.lines().any(|line| {
            line.trim_start()
                .strip_prefix("??")
                .is_some_and(|rest| rest.split_whitespace().count() != 1)
        })
}

/// "no me gusta" and "no quiero esto", read on the text itself: tokens drop the
/// comma that turns "no, me gustó" into approval.
fn dislike(text: &str) -> bool {
    let lower: String = text.to_lowercase().chars().map(deaccent).collect();
    [
        "no me gusta",
        "no me gusto",
        "no quiero esto",
        "no quiero eso",
    ]
    .iter()
    .any(|phrase| {
        lower.match_indices(phrase).any(|(at, _)| {
            let before = lower[..at].chars().next_back();
            let after = lower[at + phrase.len()..].chars().next();
            [before, after]
                .into_iter()
                .flatten()
                .all(|c| !c.is_alphanumeric())
        })
    })
}

/// What breaks or skips something, whoever says it: "has roto el buscador".
const HARM_PARTICIPLES: &[&str] = &[
    "cagado",
    "desconfigurado",
    "destrozado",
    "empeorado",
    "equivocado",
    "estropeado",
    "fastidiado",
    "ignorado",
    "inventado",
    "jodido",
    "liado",
    "olvidado",
    "roto",
];
const HARM_PAST_VERBS: &[&str] = &[
    "desconfiguraste",
    "destrozaste",
    "empeoraste",
    "equivocaste",
    "estropeaste",
    "fastidiaste",
    "ignoraste",
    "inventaste",
    "jodiste",
    "liaste",
    "olvidaste",
    "rompiste",
];
/// Changes that are only blame when the sentence says so: "lo has borrado".
const CHANGE_PARTICIPLES: &[&str] = &[
    "borrado",
    "cambiado",
    "duplicado",
    "editado",
    "eliminado",
    "metido",
    "modificado",
    "movido",
    "puesto",
    "quitado",
    "revertido",
    "sobrescrito",
    "tocado",
];

/// "has roto el buscador otra vez", "te has cargado los estilos", "no has
/// cambiado el título". Read by sentence, not by token: without its question
/// mark, "¿has borrado los logs?" would be blame. Quoted words are somebody
/// else's.
fn blames_what_was_done(text: &str) -> bool {
    let own = without_spans(&without_spans(text, "\"", "\""), "“", "”");
    let lower: String = own.to_lowercase().chars().map(deaccent).collect();
    lower
        .split_inclusive(['.', '!', '?', '\n', ';', ':'])
        .any(|sentence| {
            let words: Vec<&str> = sentence
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .collect();
            (0..words.len()).any(|at| {
                is_blame_at(&words, at) && {
                    let before = &words[..at];
                    let why = before.windows(2).any(|w| w == ["por", "que"]);
                    let hedged = sentence.contains(['?', '¿'])
                        || before
                            .iter()
                            .any(|word| *word == "como" || WEAK_GUARD_TOKENS.contains(word));
                    why || !hedged
                }
            })
        })
}

fn is_blame_at(words: &[&str], at: usize) -> bool {
    let word = |i: usize| words.get(i).copied().unwrap_or_default();
    let before = at.checked_sub(1).map_or("", word);
    if HARM_PAST_VERBS.contains(&word(at)) || (before == "te" && word(at) == "cargaste") {
        return true;
    }
    if word(at) != "has" {
        return false;
    }
    let done = word(at + 1);
    let participle = done.ends_with("ado")
        || done.ends_with("ido")
        || matches!(done, "hecho" | "puesto" | "visto" | "escrito" | "dicho");
    let denied = before == "no"
        || (CLITICS.contains(&before) && at.checked_sub(2).is_some_and(|i| word(i) == "no"));
    let why = words[..at].windows(2).any(|w| w == ["por", "que"]);
    HARM_PARTICIPLES.contains(&done)
        || (done == "vuelto" && word(at + 2) == "a")
        || (before == "te" && done == "cargado")
        || (denied && participle)
        || (CHANGE_PARTICIPLES.contains(&done)
            && (why || matches!(before, "me" | "nos" | "lo" | "la" | "los" | "las")))
}

/// Whether a phrase list or a structural rule matches what the user typed.
pub(crate) fn matches_rule(words: &str) -> bool {
    let start = first_chars(words.trim_start(), MAX_PROMPT_CHARS);
    if question_burst(start) || dislike(start) || blames_what_was_done(start) {
        return true;
    }
    let tokens = tokenize(start);
    (0..tokens.len()).any(|i| correction_signal_at(&tokens, i))
}

fn first_chars(text: &str, limit: usize) -> &str {
    text.char_indices()
        .nth(limit)
        .map_or(text, |(end, _)| &text[..end])
}

/// What a prompt is, as far as its text tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptReading {
    /// It matches a phrase or a structure that corrections have.
    Correction,
    /// It resembles one: only the agent, who knows the conversation, can tell.
    Maybe,
    Other,
}

/// Reads a prompt the user sent. Text a harness wrote is never a correction.
#[must_use]
pub fn read_prompt(prompt: &str) -> PromptReading {
    let words = own_words(prompt);
    if words.trim().is_empty() || written_by_harness(&words) {
        PromptReading::Other
    } else if matches_rule(&words) {
        PromptReading::Correction
    } else if correction_model::resembles_correction(&words) {
        PromptReading::Maybe
    } else {
        PromptReading::Other
    }
}

#[must_use]
pub fn is_correction(prompt: &str) -> bool {
    read_prompt(prompt) == PromptReading::Correction
}

#[must_use]
pub fn written_by_harness(text: &str) -> bool {
    let trimmed = text.trim_start();
    SYNTHETIC_PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

fn is_memory_save_tool(name: &str, input: Option<&Value>) -> bool {
    if name.ends_with("save_memory") || name.contains("consolidate_memories") {
        return true;
    }
    if name.eq_ignore_ascii_case("bash")
        && let Some(cmd) = input.and_then(|v| v.get("command")).and_then(Value::as_str)
    {
        return cmd.contains("sai memory save") || cmd.contains("sai memory merge");
    }
    false
}

pub(crate) fn is_synthetic_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with('<') || written_by_harness(trimmed)
}

/// `is_error` when present; otherwise results whose text starts like an
/// error (some harnesses omit the flag).
pub(crate) fn is_failed_result(block: &Value, entry: &Value) -> bool {
    if failed_result_text(block, entry).is_some_and(|text| crate::recall::is_guard_denial(&text)) {
        return false;
    }
    if let Some(flag) = block.get("is_error").and_then(Value::as_bool) {
        return flag;
    }
    let looks_failed = |text: &str| {
        let t = text.trim_start();
        t.starts_with("Error:") || t.starts_with("<tool_use_error>")
    };
    let content = block.get("content");
    content.and_then(Value::as_str).is_some_and(looks_failed)
        || content
            .and_then(Value::as_array)
            .and_then(|parts| parts.first())
            .and_then(|part| part.get("text"))
            .and_then(Value::as_str)
            .is_some_and(looks_failed)
        || entry
            .get("toolUseResult")
            .and_then(Value::as_str)
            .is_some_and(looks_failed)
}

fn record_user_prompt(cleaned: &str, signals: &mut TranscriptSignals) {
    let words = own_words(cleaned);
    if !is_synthetic_text(&words) && matches_rule(&words) {
        signals.corrections += 1;
        signals.saved_after_last_correction = false;
    }
}

fn process_user_entry(entry: &Value, signals: &mut TranscriptSignals) {
    let Some(content) = entry.get("message").and_then(|m| m.get("content")) else {
        return;
    };
    let is_synthetic = entry
        .get("isMeta")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || entry
            .get("isCompactSummary")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    match content {
        Value::String(text) => {
            if !is_synthetic {
                let cleaned = strip_ignored_tags(text);
                record_user_prompt(&cleaned, signals);
            }
        }
        Value::Array(blocks) => {
            let mut texts = Vec::new();
            for block in blocks {
                let block_type = block.get("type").and_then(Value::as_str);
                if block_type == Some("tool_result") && is_failed_result(block, entry) {
                    signals.failed_tools += 1;
                } else if !is_synthetic
                    && block_type == Some("text")
                    && let Some(text) = block.get("text").and_then(Value::as_str)
                {
                    let cleaned = strip_ignored_tags(text);
                    let trimmed = cleaned.trim_start();
                    if !trimmed.is_empty() && !is_synthetic_text(trimmed) {
                        texts.push(cleaned);
                    }
                }
            }
            if !texts.is_empty() {
                record_user_prompt(&texts.join("\n"), signals);
            }
        }
        _ => {}
    }
}

fn process_assistant_entry(entry: &Value, signals: &mut TranscriptSignals) {
    let Some(blocks) = entry
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let Some(name) = block.get("name").and_then(Value::as_str) else {
            continue;
        };
        if is_memory_save_tool(name, block.get("input")) {
            signals.saved_after_last_correction = true;
        }
        if matches!(name, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
            signals.edits += 1;
        }
    }
}

#[must_use]
pub fn analyze_transcript(jsonl: &str) -> TranscriptSignals {
    let mut signals = TranscriptSignals::default();
    for line in jsonl.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("user") => process_user_entry(&entry, &mut signals),
            Some("assistant") => process_assistant_entry(&entry, &mut signals),
            _ => {}
        }
    }
    signals
}

/// Failures that happened more than once in a session, by signature (see
/// [`crate::recall::error_signature`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepeatedErrors {
    /// `(signature, count)` with `count >= 2`, most frequent first.
    pub repeated: Vec<(String, usize)>,
    /// The repeated ones seen again after the last memory save: their fix is
    /// not saved yet.
    pub unsaved: Vec<(String, usize)>,
}

pub(crate) fn failed_result_text(block: &Value, entry: &Value) -> Option<String> {
    let content = block.get("content");
    content
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            content.and_then(Value::as_array).and_then(|parts| {
                let text = parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                (!text.is_empty()).then_some(text)
            })
        })
        .or_else(|| {
            entry
                .get("toolUseResult")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// Same-session repeats of one failure: the cue to save its fix with a
/// trigger so the next session gets it before failing again.
#[must_use]
pub fn repeated_errors(jsonl: &str) -> RepeatedErrors {
    // (signature, count, position of its last occurrence)
    let mut counts: Vec<(String, usize, usize)> = Vec::new();
    let mut last_save: Option<usize> = None;
    let mut position = 0_usize;
    for line in jsonl.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(blocks) = entry
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("user") => {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result")
                        || !is_failed_result(block, &entry)
                    {
                        continue;
                    }
                    let Some(sig) = failed_result_text(block, &entry)
                        .as_deref()
                        .and_then(crate::recall::error_signature)
                    else {
                        continue;
                    };
                    position += 1;
                    match counts.iter_mut().find(|(s, _, _)| *s == sig) {
                        Some((_, n, last)) => {
                            *n += 1;
                            *last = position;
                        }
                        None => counts.push((sig, 1, position)),
                    }
                }
            }
            Some("assistant") => {
                let saved = blocks.iter().any(|b| {
                    b.get("type").and_then(Value::as_str) == Some("tool_use")
                        && b.get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| is_memory_save_tool(name, b.get("input")))
                });
                if saved {
                    position += 1;
                    last_save = Some(position);
                }
            }
            _ => {}
        }
    }
    counts.retain(|(_, n, _)| *n >= 2);
    counts.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    RepeatedErrors {
        unsaved: counts
            .iter()
            .filter(|(_, _, last)| last_save.is_none_or(|saved| *last > saved))
            .map(|(sig, n, _)| (sig.clone(), *n))
            .collect(),
        repeated: counts.into_iter().map(|(sig, n, _)| (sig, n)).collect(),
    }
}

/// Whether the session ends owing a lesson. Commands that fail in different
/// ways are ordinary work: only a correction or an error that came back counts.
#[must_use]
pub fn owes_a_lesson(signals: &TranscriptSignals, errors: &RepeatedErrors) -> bool {
    (signals.corrections > 0 && !signals.saved_after_last_correction) || !errors.unsaved.is_empty()
}

#[cfg(test)]
mod tests {
    use super::{
        CORRECTION_REMINDER, CORRECTION_REMINDER_AGAIN, DOUBT_REMINDER, PromptReading,
        RULE_REMINDER, STOP_REMINDER, TranscriptSignals, analyze_transcript, is_correction,
        read_prompt,
    };

    #[test]
    fn spanish_blame_in_the_present_perfect_is_a_correction() {
        for prompt in [
            "has roto el buscador otra vez",
            "Has roto el login.",
            "me has roto la tabla de pedidos",
            "ya has vuelto a poner el color viejo",
            "te has cargado los estilos del panel",
            "te has inventado ese parámetro",
            "te has equivocado de fichero",
            "has ignorado lo que te pedí",
            "lo has borrado todo",
            "no has cambiado el título",
            "¿por qué has borrado los tests?",
            "otra vez rompiste el buscador",
            "pero me estropeaste el menú",
        ] {
            assert!(is_correction(prompt), "{prompt}");
        }
        for prompt in [
            "¿has roto algo?",
            "¿Has borrado ya los logs?",
            "has borrado ya los logs?",
            "dime si has roto algo",
            "si has cambiado el puerto, reinicia",
            "cuando hayas roto el bucle, avisa",
            "no sé si has olvidado algo",
            "explícame lo que has cambiado",
            "has creado una tabla nueva, ahora añade el índice",
            "has un test y sube los cambios",
            "el buscador está en src/search, añade un filtro",
            "se ha roto la build de CI, mira el log",
            "¿no has terminado?",
            "mi jefe me dijo \"lo has liado más\", ayúdame a responder",
        ] {
            assert!(!is_correction(prompt), "{prompt}");
        }
    }

    #[test]
    fn reminder_constants_fit_budget() {
        assert!(CORRECTION_REMINDER.chars().count() <= 300);
        assert!(STOP_REMINDER.chars().count() <= 300);
        assert!(RULE_REMINDER.chars().count() <= 200);
        assert!(DOUBT_REMINDER.chars().count() <= 100);
        assert!(DOUBT_REMINDER.len() < CORRECTION_REMINDER_AGAIN.len());
        assert!(!DOUBT_REMINDER.contains('\n'));
        assert!(STOP_REMINDER.contains("if nothing lasting came out of it, finish without saving"));
    }

    #[test]
    fn detects_spanish_and_english_corrections_case_and_accent_insensitively() {
        for sample in [
            "No hagas eso",
            "??? lee lo que te puse",
            "mira el log\n?? pero eso le toca a él, no a nosotros",
            "EL BACKUP YA ERA UN BACKUP ????",
            "el layout no me gusta, prueba otra cosa",
            "no quiero esto",
            "quita el pie, no quiero eso en la portada",
            "cada vez que haces esta tarea lo haces mal",
            "estás ignorando el audio",
            "no me hables de eso",
            "sigue, ya deja de preguntarme",
            "los progress no van en párrafos, aprende esto",
            "dame la actualización otra vez, hasta cuándo te lo digo",
            "qué preguntas de mierda, haz preguntas de verdad",
            "no sobreexpliques",
            "TE DIJE que uses bun",
            "ya te dije ayer",
            "Otra vez lo mismo",
            "Eso está mal",
            "eso esta mal!",
            "No es así",
            "no es asi",
            "Deja de tocar ese fichero",
            "No vuelvas a hacer commit",
            "NUNCA uses unwrap",
            "Responde SIEMPRE en español",
            "¿Por qué hiciste eso?",
            "por que hiciste eso",
            "No te pedí que cambiaras eso",
            "no te pedi eso",
            "Te equivocaste de ruta",
            "Eso no es lo que quería",
            "Don't edit that file",
            "don’t do that",
            "I told you before",
            "That is WRONG",
            "Stop doing that please",
            "Never mock the database",
            "Always run clippy first",
            "Why did you delete it?",
            "That's not what I asked",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
    }

    #[test]
    fn avoids_noise_and_respects_word_boundaries() {
        for sample in [
            "run it again",
            "Sí, bórrala",
            "vale, quítalo y sube el cambio",
            "no no, me gustó, síguelo",
            "No quiero estofado",
            "cómo se configura aquí ?? ya tengo sesión",
            "qué falta por subir\n?? src/app/main.ts\n?? public/logo.webp",
            "¿te gusta más el azul?",
            "Handle wrong passwords correctly",
            "Explain why this never happens",
            "explica por qué nunca pasa",
            "Delegated task node:x completed: no hagas nada",
            "corre otra vez los tests",
            "Please try again later",
            "Implement the login endpoint",
            "Ejecuta cargo test --workspace",
            "Revisa la variable is_wrong y always_inline",
            "Use an always-on toggle",
            "Whenever you have time, check it",
            "Esto es normal y minimal",
            "",
            "   ",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn reads_only_the_user_comments_of_t3_citations() {
        let quote = |text: &str, comment: &str| {
            format!(
                "[assistant-quote-1]\n\n<assistant_citations>\nThe following citations refer to earlier assistant responses.\n[\n  {{\"id\": \"assistant-quote-1\", \"citation\": {{\"text\": \"{text}\", \"comment\": \"{comment}\"}}}}\n]\n</assistant_citations>"
            )
        };
        assert!(is_correction(&quote(
            "he quitado",
            "no hables asi, suena a que lo revisamos a mano"
        )));
        assert!(is_correction(&quote("Siguiente paso", "??? para que ?")));
        assert!(!is_correction(&quote("No hagas eso, never do that", "")));
        assert!(!is_correction(&quote(
            "Otra vez lo mismo",
            "me gusta, sigue"
        )));
    }

    #[test]
    fn ignores_pasted_content_system_reminders_and_tail_after_800_chars() {
        assert!(!is_correction(
            "<system-reminder>Always check rules and never fail</system-reminder>Hola, mira main.rs"
        ));
        assert!(!is_correction(
            "<pasted_content path=\"log.txt\">Esto está mal, don't touch</pasted_content>Resume esto"
        ));
        assert!(is_correction(
            "<system-reminder>ok</system-reminder>\nOtra vez lo mismo"
        ));
        assert!(is_correction(
            "<pasted_content>log</pasted_content> Por qué hiciste esto"
        ));
        assert!(is_correction(
            "<system-reminder>unclosed tag without end, no hagas caso"
        ));
        // T3 Code closes a paste with its id, and wraps attachments in context.
        assert!(!is_correction(
            "<pasted_content id=\"c07c\">\nno despliegues desde ella\n</pasted_content id=\"c07c\">\nresume esto"
        ));
        assert!(!is_correction(
            "mira <t3_context version=\"1\">no hagas caso</t3_context> la imagen"
        ));

        let padding = "palabra ".repeat(105);
        assert!(padding.chars().count() > 800);
        let with_tail = format!("{padding}never do that");
        assert!(!is_correction(&with_tail));
    }

    #[test]
    fn analyzes_transcript_signals_across_turns_and_malformed_lines() {
        let lines = [
            "not valid json {{{",
            r#"{"type":"system","message":{"content":"ignore"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"Never do this meta"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>wrong</command-name>"}}"#,
            r#"{"type":"user","message":{"content":"Te dije que uses bun"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{}},{"type":"tool_use","name":"Write","input":{}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true},{"type":"tool_result","is_error":false}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__saispace__save_memory","input":{}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"<ide_opened_file>x</ide_opened_file>"},{"type":"text","text":"otra vez lo mismo"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"MultiEdit","input":{}},{"type":"tool_use","name":"NotebookEdit","input":{}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true}]}}"#,
        ]
        .join("\n");

        assert_eq!(
            analyze_transcript(&lines),
            TranscriptSignals {
                corrections: 2,
                failed_tools: 3,
                saved_after_last_correction: false,
                edits: 4,
            }
        );
    }

    #[test]
    fn recognizes_all_memory_save_variants_and_zero_correction_saves() {
        let with_bash_save = [
            r#"{"type":"user","message":{"content":"don't do that"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"sai memory save --title t --content c"}}]}}"#,
        ]
        .join("\n");
        assert!(analyze_transcript(&with_bash_save).saved_after_last_correction);

        let with_bash_merge = [
            r#"{"type":"user","message":{"content":"don't do that"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"sai memory merge a b --title t --content -"}}]}}"#,
        ]
        .join("\n");
        assert!(analyze_transcript(&with_bash_merge).saved_after_last_correction);

        let with_consolidate = [
            r#"{"type":"user","message":{"content":"wrong"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__saispace__consolidate_memories","input":{}}]}}"#,
        ]
        .join("\n");
        assert!(analyze_transcript(&with_consolidate).saved_after_last_correction);

        let no_corrections_with_save = [
            r#"{"type":"user","message":{"content":"revisa esto"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true},{"type":"tool_result","is_error":true},{"type":"tool_result","is_error":true}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"save_memory","input":{}}]}}"#,
        ]
        .join("\n");
        let signals = analyze_transcript(&no_corrections_with_save);
        assert_eq!(signals.corrections, 0);
        assert_eq!(signals.failed_tools, 3);
        assert!(signals.saved_after_last_correction);
    }

    #[test]
    fn transcript_strips_ignored_tags_before_angle_filter_and_skips_compact_summaries() {
        let lines = [
            r#"{"type":"user","isCompactSummary":true,"message":{"content":"Always check tests and never ignore errors"}}"#,
            r#"{"type":"user","message":{"content":"<system-reminder>ok</system-reminder>\nOtra vez lo mismo"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"<pasted_content>log</pasted_content> No hagas eso"}]}}"#,
        ]
        .join("\n");
        let signals = analyze_transcript(&lines);
        assert_eq!(signals.corrections, 2);

        let repeated_unclosed = format!("{} no hagas", "<system-reminder>".repeat(5000));
        assert!(!is_correction(&repeated_unclosed));
        let prefixed_unclosed = format!("no hagas {}", "<system-reminder>".repeat(5000));
        assert!(is_correction(&prefixed_unclosed));
        assert!(is_correction("why didnt you run tests"));
        assert!(is_correction("ive told you twice"));
    }

    #[test]
    fn harness_messages_and_unflagged_errors_are_classified() {
        let jsonl = [
            r#"{"type":"user","message":{"content":"Delegated task node:x [completed]: no hagas eso"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"Used MCP tool: te dije"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"Error: exit 1"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"<tool_use_error>boom</tool_use_error>"}]}]}}"#,
            r#"{"type":"user","toolUseResult":"Error: no such file","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":false,"content":"Error: but flagged ok"}]}}"#,
        ]
        .join("\n");
        let signals = analyze_transcript(&jsonl);
        assert_eq!(signals.corrections, 0);
        assert_eq!(signals.failed_tools, 3);
    }

    #[test]
    fn detects_negated_subjunctive_imperatives() {
        for sample in [
            "no inventes rutas que no comprobaste",
            "No mezcles estilos de indentación",
            "no sigas con ese enfoque",
            "no escribas la clave en el fichero de config",
            "no dependas de la red para los tests",
            "no elimines el índice sin una migración",
            "no sobrescribas el snapshot manualmente",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "no gracias, deja el resto igual",
            "no issues found en el último análisis",
            "no changes detected después del parche",
            "usa las credenciales del staging, no las de producción",
            "no sabías que el módulo existía",
            "comprueba que no trabajas con datos reales",
            "explica por qué no puedes abrir ese puerto",
            "verifica que no tienes que regenerar el lockfile",
            "no indexes appear in the query plan",
            "no instances are running in staging",
            "no resources were created by the dry run",
            "no releases are tagged for this crate",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn detects_second_person_past_blame() {
        for sample in [
            "¿por qué moviste la constante de sitio?",
            "¿para qué quitaste esa validación?",
            "editaste el archivo equivocado",
            "borraste la migración sin avisar",
            "lo moviste y ahora fallan los imports",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "el fichero existe en dos rutas",
            "en contraste con el dataset grande, este es pequeño",
            "la librería persiste los datos entre sesiones",
            "el chiste del comentario explica el fixture",
            "la librería resiste picos de tráfico",
            "el consumidor insiste en reintentar",
            "¿qué comiste?",
            "¿cómo instalaste la dependencia?",
            "¿cómo lo borraste en tu entorno?",
            "explica qué cambiaste en el refactor",
            "explica cómo lo borraste sin afectar al índice",
            "resume qué borraste del fixture",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn quoted_text_and_attachment_markers_are_not_the_users_words() {
        for quoting in [
            "> no me gusta cómo queda\n\nejecuta los tests",
            "<!-- reply 4 -->\n> Nunca uses unwrap\n> esto no funciona\n\nvale, sigue",
            "mira esta captura [Image: esta mal.png; ref=1] y dime el ancho",
            "[Attached image \"no hagas.png\" is saved at: /tmp/a.png]\nqué ves",
        ] {
            assert_eq!(read_prompt(quoting), PromptReading::Other, "{quoting}");
        }
        for correcting in [
            "[assistant-quote-1] ??",
            "<!-- reply 4 -->\n> Uso npm para instalar\n\nno me gusta, usa bun",
            "> listo\n\nte dije que no lo subieras",
        ] {
            assert!(is_correction(correcting), "{correcting}");
        }
        assert!(is_correction("a > b? no hagas eso"), "a comparison");
        assert!(is_correction("vec[0] está mal"), "an index");
    }

    #[test]
    fn a_reply_that_opens_with_a_harness_comment_counts_in_the_transcript() {
        let line = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": "<!-- reply 2 -->\n> Listo\n\nno me gusta"}
        });
        assert_eq!(analyze_transcript(&line.to_string()).corrections, 1);
    }

    #[test]
    fn every_rule_reads_only_the_first_800_characters() {
        let padding = "palabra ".repeat(105);
        for tail in [
            "never do that",
            "no me gusta",
            "???",
            "\n?? de qué hablas",
            "deja de tocar eso",
        ] {
            assert!(is_correction(tail), "a rule matches: {tail:?}");
            let late = format!("{padding}{tail}");
            assert!(!is_correction(&late), "read past 800: {tail:?}");
        }
    }

    #[test]
    fn a_prompt_that_only_resembles_a_correction_is_neither_one_nor_ignored() {
        for (prompt, reading) in [
            ("no me gusta cómo queda", PromptReading::Correction),
            ("I said the footer, not the header", PromptReading::Maybe),
            (
                "siento que el fondo se ve muy apretado",
                PromptReading::Maybe,
            ),
            ("run the tests", PromptReading::Other),
            ("perfecto, súbelo", PromptReading::Other),
            ("", PromptReading::Other),
        ] {
            assert_eq!(read_prompt(prompt), reading, "{prompt}");
        }
    }

    #[test]
    fn deja_de_is_an_order_only_where_an_order_fits() {
        for order in [
            "deja de tocar ese fichero",
            "ya deja de preguntarme",
            "por favor deja de borrar los logs",
            "Compila bien. Deja de cambiar la versión",
        ] {
            assert!(is_correction(order), "an order: {order}");
        }
        for symptom in [
            "el botón deja de funcionar al girar el móvil",
            "si la API deja de responder, reintenta",
            "el servicio deja de escribir en el log a medianoche",
            "avisa cuando deja de cargar la página",
        ] {
            assert!(!is_correction(symptom), "a symptom: {symptom}");
        }
    }

    #[test]
    fn detects_corrective_enclitics() {
        for sample in [
            "Cámbialo a minúsculas en todos los textos",
            "reviértelo antes del deploy",
            "Quítala del grupo de servicios",
            "arreglalo y sube la rama",
            "déjalo en español",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "hazlo con cuidado mañana",
            "déjame revisar el plan",
            "ponla en la lista de pendientes",
            "quita los logs de debug del build",
            "déjalo así para mantener compatibilidad",
            "déjalo igual y añade un comentario",
            "déjalo como está hasta el próximo release",
            "déjala igual por ahora",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn detects_only_contrastive_no_era_reference_corrections() {
        for sample in [
            "no era el entero con signo, era el entero sin signo",
            "no era el puerto 80, era el 8080",
            "no era una copia sino una referencia",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "no, era el entero sin signo",
            "no era necesario reimprimir el ticket",
            "no era mi intención sonar brusco",
            "no era fácil adivinarlo",
            "el test no era estable antes del parche",
            "switch to the streaming reader",
            "add a kill switch to stop the indexer",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn detects_agreements_preferences_and_unfulfilled_requests() {
        for sample in [
            "we agreed on retries at the worker level",
            "como acordamos, la cabecera va primero",
            "mejor usa un pool de conexiones",
            "ese campo no debe exponerse en la respuesta",
            "no debería abrir el puerto en local",
            "te pedí el resumen en una sola línea",
            "no hace falta regenerar las migraciones",
            "ya lo habíamos acordado en el hilo anterior",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "we disagree about the naming convention",
            "usa el mejor algoritmo disponible",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn detects_wrong_references_and_rollback_commands() {
        for sample in [
            "I meant the staging bucket",
            "quería decir el modo oscuro",
            "that wasn't what I meant",
            "That's backwards, the mask should go last",
            "Wrong file: those constants live in config.rs",
            "revert that migration, it dropped rows",
            "undo the rename of the column",
            "tienes todo al revés con los signos",
            "es al revés: primero valida y después escribe",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "describe how to revert a commit step by step",
            "explain what undo does in the editor",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn detects_durable_rules_from_now_on() {
        for sample in [
            "going forward, lint before every push",
            "desde ahora incluye el número de build",
            "desde ya, usa bun en el repo",
            "a partir de ahora ejecuta los tests antes del push",
            "a partir de hoy responde en español",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "run it one more time",
            "la opción está disponible desde ya en nightly",
            "el módulo existe desde hoy en el registry",
            "el precio cambia a partir de hoy",
            "el cambio aplica a partir de este commit",
            "a partir de este archivo se genera el schema",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn detects_present_tense_blame_and_frustration() {
        for sample in [
            "eso rompe el modo offline",
            "you deleted the coverage script",
            "you've deleted the helper again",
            "estoy harto de pedir lo mismo",
            "you keep making the same mistake",
            "es el mismo error de la semana pasada",
            "otra vez más el formateo descuadrado",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "el usuario borra su token al salir",
            "the build keeps failing on CI",
            "you've moved the helper again",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn requires_code_actions_after_bare_english_negations() {
        for sample in [
            "don't edit the generated file",
            "do not use the production bucket",
            "dont touch that migration",
            "don't delete the fixture",
            "don't change the public API",
            "don't add another dependency",
            "don't run the deploy yet",
            "don't commit the credentials",
            "don't push this branch",
            "don't mock the database in integration tests",
            "don't create a new endpoint",
            "don't rename the column",
            "don't move the helper yet",
            "don't remove the validation",
            "don't rewrite the parser without tests",
            "don't install packages globally",
            "don't do that again",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "don't worry about the coverage drop",
            "don't forget to document the environment variable",
            "don't hesitate to ask about the API contract",
            "don't mind the old parser warning",
            "do not disturb the on-call engineer",
            "we don't think this cache is necessary",
            "don't know why the snapshot differs",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn requires_first_person_requests_and_destructive_second_person_blame() {
        for sample in [
            "I didn't ask for a new abstraction",
            "I did not ask you to change the schema",
            "you deleted the coverage script",
            "you overwrote my local changes",
            "you wiped the test database",
            "you clobbered the patch",
            "you reverted the fix",
            "you broke the Windows build",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "the API didn't ask for authentication",
            "the client did not ask for compression",
            "we didn't ask whether the cache was enabled",
            "show the diff where you changed the parser",
            "explain why you removed the deprecated option",
            "summarize what you edited in the last commit",
            "list the files you renamed for the release",
            "tell me which helper you moved into utils",
            "confirm that you touched only generated files",
            "check whether you overrode the default timeout",
            "show me where you swapped the arguments",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn requires_infinitives_after_deja_de_and_ignores_siempre_que() {
        for sample in [
            "deja de tocar ese fichero",
            "deja de modificar el test",
            "deja de borrar los logs",
            "siempre ejecuta clippy antes de terminar",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "deja de lado ese enfoque por ahora",
            "deja de lado los warnings y céntrate en el error",
            "siempre que pulses el botón, se abre el menú",
            "explica qué ocurre siempre que expira el token",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn guards_demonstrative_failure_blame() {
        for sample in [
            "this fails on every run",
            "that breaks the retry logic",
            "this causes a race in the scheduler",
            "that doesn't work with PostgreSQL",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "the test that fails on CI is the Unicode one",
            "the path that breaks Windows contains a colon",
            "a flag that causes contention is enabled",
            "the integration test that doesn't work on ARM is skipped",
            "check if this fails on Windows",
            "if that breaks the parser, add a regression test",
            "when this causes a timeout, increase the limit",
            "retry so this fails fast instead of hanging",
            "tell me whether that doesn't work with SQLite",
            "explain what this causes in the allocator",
            "investigate why this fails only under load",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn requires_complements_after_reference_discourse_markers() {
        for sample in [
            "no es lo que quería",
            "no es lo que te pedí",
            "eso no es lo que esperaba",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
        for sample in [
            "no es lo que",
            "verifica que no es lo que hace el parser con UTF-8",
            "no es lo que hace la función, sino cómo la probamos",
            "al contrario de la versión anterior, este parser es incremental",
            "explica si es al contrario en little-endian",
            "el orden es al contrario que en Python",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
    }

    #[test]
    fn suppresses_weak_phrases_inside_questions_and_conditionals() {
        for sample in [
            "¿qué está mal en este bloque?",
            "check if the date is wrong before exporting",
            "si el render sale mal, reintenta una vez",
            "mira si el checksum está mal en el manifiesto",
            "if the config is backwards, flip the flag",
            "si el cron no debe correr en staging, documéntalo",
        ] {
            assert!(!is_correction(sample), "unexpected match for: {sample}");
        }
        for sample in [
            "el despliegue salió mal otra vez",
            "esa validación está mal",
            "el campo secreto no debe exponerse en la API",
        ] {
            assert!(is_correction(sample), "expected match for: {sample}");
        }
    }

    #[test]
    fn repeated_errors_groups_by_signature_and_tracks_saves() {
        let fail = |text: &str| {
            format!(
                r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","is_error":true,"content":"{text}"}}]}}}}"#
            )
        };
        let save = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"mcp__saispace__save_memory","input":{}}]}}"#;
        let jsonl = [
            fail("Exit code 144"),
            fail("Exit code 144"),
            fail("Error: Could not open a connection to your authentication agent."),
            save.to_string(),
        ]
        .join("\n");
        let out = super::repeated_errors(&jsonl);
        assert_eq!(out.repeated, vec![("exit code 144".to_string(), 2)]);
        assert_eq!(out.unsaved, Vec::new());
        // An unrelated failure after the save does not reopen the saved one.
        let other = format!("{jsonl}\n{}", fail("Error: something else entirely"));
        assert_eq!(super::repeated_errors(&other).unsaved, Vec::new());
        let again = format!("{jsonl}\n{}", fail("Exit code 144"));
        let out = super::repeated_errors(&again);
        assert_eq!(out.unsaved, vec![("exit code 144".to_string(), 3)]);
        // A guard's denial is saispace at work, not a failure to learn from.
        let denied = fail(
            "PreToolUse:Bash hook error: saispace guard: this command repeats a known mistake.",
        );
        let guarded = [denied.clone(), denied].join("\n");
        assert_eq!(super::repeated_errors(&guarded).repeated, Vec::new());
        assert_eq!(super::analyze_transcript(&guarded).failed_tools, 0);
    }

    #[test]
    fn detects_frustration_brevity_and_scope_corrections() {
        for sample in [
            "coño que no, iniciemos sin eso",
            "irrelevante coño, el foco era otro",
            "mas corto, sobreexplicas cosas obvias",
            "muy largo, responde normal",
            "no entiendo ni vergas, resume",
            "oye pero eso se va del scope",
            "esto no tiene nada que ver con el proyecto",
            "porque no hiciste la copia si te la pedí?",
            "dímelo más fácil",
            "oye no cambia nada... sigue igual",
            "se ve horrible, límpialo",
            "la estás cagando",
            "se sigue viendo feo el hero, y odio esto",
            "el texto sigue viendose robotizado",
            "no los dupliques",
        ] {
            assert!(is_correction(sample), "{sample}");
        }
        assert!(!is_correction("no tengo la contraseña ahora"));
        assert!(!is_correction(
            "si la copia del server tiene cambios nuevos entonces si"
        ));
        assert!(!is_correction("el resto del archivo queda como está"));
        assert!(!is_correction(
            "agrega el permiso del scope de lectura de OAuth"
        ));
        assert!(!is_correction("si sigue igual, reinicia el contenedor"));
        assert!(!is_correction("¿qué es más fácil, bun o npm?"));
        assert!(!is_correction("no te olvides de correr los tests"));
    }
}
