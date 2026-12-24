//! What a shell command does with files, so a rule about a file holds when the
//! agent opens or changes it from the shell and not only with its own tools. It
//! knows the usual ways (`cat`, `>`, `tee`, `sed -i`, `mv`, `rm`); a script that
//! opens the file itself is not seen.

use std::iter::Peekable;
use std::str::Chars;

/// Words that may stand before the program.
const PREFIXES: &[&str] = &[
    "sudo", "env", "command", "time", "nohup", "then", "do", "else",
];

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    /// `>`, `>>`, `>|` or `&>`: the next word is a file written.
    Into,
    /// `<` or `2>`: the next word is a file that does not matter here.
    Aside,
    End,
}

/// Paths are as the command names them, joined to the folder of a `cd` before.
#[derive(Debug, Default)]
pub struct ShellFiles {
    pub written: Vec<String>,
    /// Arguments of the programs that print files. Some are not files.
    pub read: Vec<String>,
    /// Where the last `cd` leaves the shell; empty without one.
    pub folder: String,
    /// `git switch` or `git checkout`: what follows runs on another branch.
    pub switches_branch: bool,
}

#[must_use]
pub fn files_written_by(command: &str) -> Vec<String> {
    shell_files(command).written
}

#[must_use]
pub fn shell_files(command: &str) -> ShellFiles {
    let mut found = ShellFiles::default();
    let mut step: Vec<String> = Vec::new();
    let mut tokens = tokens(command).into_iter();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => step.push(word),
            Token::Into => {
                if let Some(Token::Word(path)) = tokens.next() {
                    push(&mut found.written, &found.folder, &path);
                }
            }
            Token::Aside => {
                tokens.next();
            }
            Token::End => finish(&mut step, &mut found),
        }
    }
    finish(&mut step, &mut found);
    found
}

fn finish(step: &mut Vec<String>, found: &mut ShellFiles) {
    let ShellFiles {
        written,
        read,
        folder,
        switches_branch,
    } = found;
    let words = std::mem::take(step);
    let mut words = words
        .iter()
        .map(String::as_str)
        .skip_while(|word| PREFIXES.contains(word) || is_assignment(word));
    let Some(program) = words.next() else {
        return;
    };
    let args: Vec<&str> = words.collect();
    let mut paths = args.iter().copied().filter(|arg| !arg.starts_with('-'));
    let edits_in_place = args
        .iter()
        .any(|arg| arg.starts_with("--in-place") || is_short_flag(arg, 'i'));
    match program.rsplit('/').next().unwrap_or(program) {
        "cd" => {
            if let Some(target) = paths.next_back() {
                *folder = join(folder, target);
            }
        }
        "tee" | "rm" | "mv" | "truncate" | "unlink" => {
            paths.for_each(|path| push(written, folder, path));
        }
        "sed" | "perl" if edits_in_place => paths.for_each(|path| push(written, folder, path)),
        "cat" | "head" | "tail" | "sed" | "less" | "bat" | "nl" | "awk" => {
            paths.for_each(|path| push(read, folder, path));
        }
        "git" => *switches_branch |= matches!(paths.next(), Some("switch" | "checkout")),
        "cp" | "install" => {
            if let Some(target) = paths.next_back() {
                push(written, folder, target);
            }
        }
        _ => {}
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// `-i`, `-i.bak` and `-pi`, but not `--quiet`.
fn is_short_flag(arg: &str, flag: char) -> bool {
    arg.strip_prefix('-').is_some_and(|rest| {
        !rest.starts_with('-')
            && rest
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .any(|c| c == flag)
    })
}

fn join(folder: &str, path: &str) -> String {
    if folder.is_empty() || path.starts_with(['/', '~']) {
        path.to_string()
    } else {
        format!("{}/{path}", folder.trim_end_matches('/'))
    }
}

fn push(found: &mut Vec<String>, folder: &str, path: &str) {
    let path = join(folder, path);
    if !path.is_empty() && !path.starts_with("/dev/") && !found.contains(&path) {
        found.push(path);
    }
}

fn tokens(command: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut heredocs: Vec<String> = Vec::new();
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => quoted(&mut chars, c, word.get_or_insert_with(String::new)),
            '\\' => {
                if let Some(next) = chars.next().filter(|next| *next != '\n') {
                    word.get_or_insert_with(String::new).push(next);
                }
            }
            '#' if word.is_none() => while chars.next_if(|c| *c != '\n').is_some() {},
            '<' if chars.peek() == Some(&'<') => {
                end_word(&mut word, &mut out);
                chars.next();
                if chars.next_if_eq(&'<').is_none() {
                    heredocs.extend(heredoc_mark(&mut chars));
                }
            }
            '<' => {
                end_word(&mut word, &mut out);
                out.push(Token::Aside);
            }
            '>' => {
                let errors = word.take_if(|word| word == "2").is_some();
                end_word(&mut word, &mut out);
                while chars.next_if(|c| matches!(c, '>' | '|')).is_some() {}
                if chars.next_if_eq(&'&').is_some() {
                    while chars.next_if(|c| c.is_ascii_digit() || *c == '-').is_some() {}
                } else {
                    out.push(if errors { Token::Aside } else { Token::Into });
                }
            }
            '&' if chars.peek() == Some(&'>') => end_word(&mut word, &mut out),
            '\n' => {
                end_word(&mut word, &mut out);
                out.push(Token::End);
                for mark in heredocs.drain(..) {
                    skip_heredoc(&mut chars, &mark);
                }
            }
            ';' | '|' | '&' | '(' | ')' => {
                end_word(&mut word, &mut out);
                out.push(Token::End);
            }
            c if c.is_whitespace() => end_word(&mut word, &mut out),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    end_word(&mut word, &mut out);
    out
}

fn end_word(word: &mut Option<String>, out: &mut Vec<Token>) {
    out.extend(word.take().map(Token::Word));
}

fn quoted(chars: &mut Peekable<Chars<'_>>, quote: char, word: &mut String) {
    while let Some(c) = chars.next() {
        match c {
            '\\' if quote == '"' => word.extend(chars.next()),
            c if c == quote => return,
            c => word.push(c),
        }
    }
}

/// The end word of a heredoc, read after its `<<`.
fn heredoc_mark(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    while chars.next_if(|c| matches!(c, '-' | ' ')).is_some() {}
    let mut mark = String::new();
    while let Some(c) =
        chars.next_if(|c| c.is_alphanumeric() || matches!(c, '_' | '\'' | '"' | '\\'))
    {
        if c.is_alphanumeric() || c == '_' {
            mark.push(c);
        }
    }
    (!mark.is_empty()).then_some(mark)
}

fn skip_heredoc(chars: &mut Peekable<Chars<'_>>, mark: &str) {
    while chars.peek().is_some() {
        let line: String = chars.by_ref().take_while(|c| *c != '\n').collect();
        if line.trim_start_matches('\t') == mark {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_the_usual_commands_write() {
        for (command, expected) in [
            ("echo x > a.txt", vec!["a.txt"]),
            ("echo x >> 'my file.txt' 2>/dev/null", vec!["my file.txt"]),
            ("cat a | tee -a b.txt c.txt", vec!["b.txt", "c.txt"]),
            ("sed -i 's/a/b/' src/x.js", vec!["s/a/b/", "src/x.js"]),
            ("sed -i.bak -e s/a/b/ x.js", vec!["s/a/b/", "x.js"]),
            ("perl -pi -e 's/a/b/' x.js", vec!["s/a/b/", "x.js"]),
            ("cd api && rm -f old.js", vec!["api/old.js"]),
            ("mv a.js b.js; cp c.js d/", vec!["a.js", "b.js", "d/"]),
            ("cat > m.sql <<'EOF'\nrm x > y\nEOF\nls", vec!["m.sql"]),
            ("sudo rm /etc/x", vec!["/etc/x"]),
            ("FOO=1 rm x", vec!["x"]),
            ("make &> build.log", vec!["build.log"]),
        ] {
            assert_eq!(files_written_by(command), expected, "{command}");
        }
    }

    #[test]
    fn reading_writes_nothing() {
        for command in [
            "cat a.txt",
            "sed -n 1,5p x.js",
            "grep -rn 'rm x' src",
            "cargo test 2>&1 | tail -5",
            "echo 'a > b'",
            "ls 2>/dev/null",
            "wc -l < a.txt",
            "git commit -m \"rm old.js > new\"",
            "# rm x",
            "",
        ] {
            assert_eq!(files_written_by(command), Vec::<String>::new(), "{command}");
        }
    }

    #[test]
    fn odd_input_never_panics() {
        for command in [
            "'", "\"", "\\", ">", "2>", "<<", "<<EOF", "cd", "rm", ">&", "é>ñ\\",
        ] {
            let _ = files_written_by(command);
        }
    }
}
