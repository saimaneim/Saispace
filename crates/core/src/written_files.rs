//! What a shell command does with files, so a rule about a file holds when the
//! agent opens or changes it from the shell and not only with its own tools. It
//! knows the usual ways (`cat`, `>`, `tee`, `sed -i`, `mv`, `rm`); a script that
//! opens the file itself is not seen.

use crate::recall::glob_regex;
use crate::shell::heredoc_end;
use std::fmt::Write as _;
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::Chars;

/// Words that may stand before the program.
const PREFIXES: &[&str] = &[
    "sudo", "env", "command", "time", "nohup", "exec", "nice", "then", "do", "else", "if", "elif",
    "while", "until", "!", "{",
];
const MAX_GLOB_MATCHES: usize = 1000;
/// What `sudo` takes with a value.
const SUDO_VALUES: &[&str] = &["-u", "-g", "-h", "-p"];

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    /// `>`, `>>`, `>|` or `&>`: the next word is a file written.
    Into,
    /// `<` or `2>`: the next word is a file that does not matter here.
    Aside,
    End,
    /// What a subshell changes, it takes with it.
    Open,
    Close,
}

/// The branch where a command leaves the repository.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Branch {
    #[default]
    Unchanged,
    /// What `git switch` or `git checkout` was given: `git checkout a.js` names
    /// a file, and only the repository can tell.
    Named(String),
    Unknown,
}

/// Paths are as the command names them, joined to the folder of a `cd` before.
#[derive(Debug, Default)]
pub struct ShellFiles {
    pub written: Vec<String>,
    /// Files and folders that are no longer there afterwards.
    pub removed: Vec<String>,
    /// Arguments of the programs that print files. Some are not files.
    pub read: Vec<String>,
    /// Where the last `cd` leaves the shell; empty without one.
    pub folder: String,
    pub branch: Branch,
}

#[must_use]
pub fn shell_files(command: &str) -> ShellFiles {
    let mut found = ShellFiles::default();
    let mut step: Vec<String> = Vec::new();
    let mut outside: Vec<(Vec<String>, String, Branch)> = Vec::new();
    let mut tokens = tokens(command).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => step.push(word),
            Token::Into | Token::Aside => {
                let file = tokens.next_if(|next| matches!(next, Token::Word(_)));
                if let (Token::Into, Some(Token::Word(path))) = (token, file) {
                    push(&mut found.written, &found.folder, &path);
                }
            }
            Token::End => finish(&mut step, &mut found),
            Token::Open => outside.push((
                std::mem::take(&mut step),
                found.folder.clone(),
                found.branch.clone(),
            )),
            Token::Close => {
                finish(&mut step, &mut found);
                if let Some(before) = outside.pop() {
                    (step, found.folder, found.branch) = before;
                }
            }
        }
    }
    finish(&mut step, &mut found);
    found
}

/// The folder that `git -C` names in the step that `command` starts with.
#[must_use]
pub fn git_folder(command: &str) -> Option<String> {
    let words = tokens(command).into_iter().map_while(|token| match token {
        Token::Word(word) => Some(word),
        _ => None,
    });
    let words: Vec<String> = words.collect();
    let (program, args) = program_of(&words)?;
    (program == "git")
        .then(|| git_subcommand(&args).0.map(str::to_string))
        .flatten()
}

/// `path` as the shell in `folder` finds it.
#[must_use]
pub fn located(folder: &Path, path: &str) -> PathBuf {
    let in_home = ["~", "$HOME", "${HOME}"].iter().find_map(|home| {
        path.strip_prefix(home)
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
    });
    match (in_home, std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest.trim_start_matches('/')),
        _ => folder.join(path),
    }
}

/// What the shell puts in place of a path with `*` or `?`: the files and folders
/// it matches. Any other path is itself.
#[must_use]
pub fn on_disk(path: PathBuf) -> Vec<PathBuf> {
    let is_glob = |text: &str| text.contains(['*', '?']);
    if !is_glob(&path.to_string_lossy()) {
        return vec![path];
    }
    let mut found = vec![PathBuf::new()];
    for part in path.components() {
        let name = part.as_os_str().to_string_lossy();
        if !is_glob(&name) {
            for folder in &mut found {
                folder.push(part);
            }
            continue;
        }
        let Some(glob) = glob_regex(&name) else {
            return Vec::new();
        };
        found = found
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flat_map(Iterator::flatten)
            .filter(|entry| {
                let entry = entry.file_name();
                let entry = entry.to_string_lossy();
                glob.is_match(&entry) && entry.starts_with('.') == name.starts_with('.')
            })
            .map(|entry| entry.path())
            .take(MAX_GLOB_MATCHES)
            .collect();
    }
    found
}

/// The words of every step of `command`, in order. What it only quotes or
/// writes through a heredoc is no step.
pub(crate) fn steps(command: &str) -> Vec<Vec<String>> {
    let mut found = Vec::new();
    let mut step = Vec::new();
    let mut tokens = tokens(command).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => step.push(word),
            Token::Into | Token::Aside => {
                tokens.next_if(|next| matches!(next, Token::Word(_)));
            }
            Token::End | Token::Open | Token::Close => found.push(std::mem::take(&mut step)),
        }
    }
    found.push(step);
    found.retain(|step| !step.is_empty());
    found
}

/// The program of a step, without its folder, and its arguments.
pub(crate) fn program_of(words: &[String]) -> Option<(&str, Vec<&str>)> {
    let mut words = words.iter().map(String::as_str).peekable();
    loop {
        let word = words.next()?;
        if word == "timeout" {
            while words.next_if(|word| word.starts_with('-')).is_some() {}
            words.next();
        } else if PREFIXES.contains(&word) {
            while let Some(option) = words.next_if(|word| word.starts_with('-')) {
                if word == "sudo" && SUDO_VALUES.contains(&option) {
                    words.next();
                }
            }
        } else if !is_assignment(word) {
            return Some((word.rsplit('/').next().unwrap_or(word), words.collect()));
        }
    }
}

/// The folder of `-C`, the subcommand and what comes after it.
fn git_subcommand<'a>(args: &[&'a str]) -> (Option<&'a str>, &'a str, Vec<&'a str>) {
    let mut folder = None;
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "-C" => folder = args.next(),
            "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                args.next();
            }
            option if option.starts_with('-') => {}
            subcommand => return (folder, subcommand, args.collect()),
        }
    }
    (folder, "", Vec::new())
}

fn branch_after(args: &[&str]) -> Branch {
    const CREATE: &[&str] = &[
        "-b",
        "-B",
        "-c",
        "-C",
        "--create",
        "--force-create",
        "--orphan",
    ];
    if let Some(at) = args.iter().position(|arg| CREATE.contains(arg)) {
        return args
            .get(at + 1)
            .map_or(Branch::Unknown, |name| Branch::Named((*name).to_string()));
    }
    if args.contains(&"--") {
        return Branch::Unchanged;
    }
    if args
        .iter()
        .any(|arg| matches!(*arg, "-" | "-d" | "--detach"))
    {
        return Branch::Unknown;
    }
    let tracks = args.iter().any(|arg| matches!(*arg, "-t" | "--track"));
    let mut names = args.iter().filter(|arg| !arg.starts_with('-'));
    match (names.next(), names.next()) {
        (Some(&"HEAD") | None, None) | (_, Some(_)) => Branch::Unchanged,
        (Some(name), None) => {
            let local = name.split_once('/').filter(|_| tracks);
            Branch::Named(local.map_or(*name, |(_, local)| local).to_string())
        }
    }
}

fn finish(step: &mut Vec<String>, found: &mut ShellFiles) {
    let words = std::mem::take(step);
    let Some((program, args)) = program_of(&words) else {
        return;
    };
    let ShellFiles {
        written,
        removed,
        read,
        folder,
        branch,
    } = found;
    let mut paths = args.iter().copied().filter(|arg| !arg.starts_with('-'));
    let edits_in_place = args.iter().any(|arg| {
        arg.starts_with("--in-place")
            || is_short_flag(arg, 'i') && !arg.starts_with("-M") && !arg.starts_with("-m")
    });
    match program {
        // The branch is the same there, and files are looked for from the root.
        "cd" | "pushd" if args.iter().any(|arg| arg.contains("--show-toplevel")) => folder.clear(),
        "cd" | "pushd" => {
            if let Some(target) = paths.next_back() {
                *folder = join(folder, target);
            }
        }
        "tee" | "truncate" => paths.for_each(|path| push(written, folder, path)),
        "rm" | "unlink" => paths.for_each(|path| push(removed, folder, path)),
        "mv" => {
            let paths: Vec<&str> = paths.collect();
            moves(&paths, folder, written, Some(removed));
        }
        "sed" | "perl" if edits_in_place => paths.for_each(|path| push(written, folder, path)),
        "cat" | "head" | "tail" | "sed" | "less" | "bat" | "nl" | "awk" => {
            paths.for_each(|path| push(read, folder, path));
        }
        "git" => {
            let (elsewhere, subcommand, args) = git_subcommand(&args);
            let folder = elsewhere.map_or_else(|| folder.clone(), |other| join(folder, other));
            let paths = || args.iter().copied().filter(|arg| !arg.starts_with('-'));
            match subcommand {
                "switch" | "checkout" if elsewhere.is_none() => match branch_after(&args) {
                    Branch::Unchanged => {}
                    after => *branch = after,
                },
                "rm" if !args.contains(&"--cached") => {
                    paths().for_each(|path| push(removed, &folder, path));
                }
                "mv" => moves(
                    &paths().collect::<Vec<_>>(),
                    &folder,
                    written,
                    Some(removed),
                ),
                _ => {}
            }
        }
        "gh" if args.starts_with(&["pr", "checkout"]) => *branch = Branch::Unknown,
        "cp" | "install" => moves(&paths.collect::<Vec<_>>(), folder, written, None),
        _ => {}
    }
}

/// `mv a b dir` leaves `dir/a` and `dir/b`; whether the last one is a folder,
/// only the disk can tell.
fn moves(
    paths: &[&str],
    folder: &str,
    written: &mut Vec<String>,
    removed: Option<&mut Vec<String>>,
) {
    let Some((target, sources)) = paths.split_last() else {
        return;
    };
    push(written, folder, target);
    for source in sources {
        if let Some(name) = source.trim_end_matches('/').rsplit('/').next() {
            push(
                written,
                folder,
                &format!("{}/{name}", target.trim_end_matches('/')),
            );
        }
    }
    if let Some(removed) = removed {
        for path in sources {
            push(removed, folder, path);
        }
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
    if folder.is_empty() || path.starts_with(['/', '~', '$']) {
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
                    let rest: String = chars.clone().collect();
                    let (skipped, mark) = heredoc_end(&rest);
                    heredocs.extend(mark.map(str::to_string));
                    chars.nth(rest[..skipped].chars().count().wrapping_sub(1));
                }
            }
            // `<(…)` and `>(…)` run a command, they name no file.
            '<' | '>' if chars.peek() == Some(&'(') => end_word(&mut word, &mut out),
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
            '(' if word.as_ref().is_some_and(|word| word.ends_with('$')) => {
                let inner = until_closed(&mut chars);
                out.push(Token::Open);
                out.extend(tokens(&inner));
                out.push(Token::Close);
                let _ = write!(word.get_or_insert_default(), "({inner})");
            }
            ';' | '|' | '&' | '(' | ')' => {
                end_word(&mut word, &mut out);
                out.push(match c {
                    '(' => Token::Open,
                    ')' => Token::Close,
                    _ => Token::End,
                });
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

/// What `$(…)` holds, read after its opening.
fn until_closed(chars: &mut Peekable<Chars<'_>>) -> String {
    let mut depth = 1;
    chars
        .by_ref()
        .take_while(|c| {
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            depth > 0
        })
        .collect()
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

    /// What a command changes, the files it takes away too.
    fn files_written_by(command: &str) -> Vec<String> {
        let mut found = shell_files(command);
        found.removed.append(&mut found.written);
        found.removed
    }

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
            (
                "mv a.js b.js; cp c.js d/",
                vec!["a.js", "b.js", "b.js/a.js", "d/", "d/c.js"],
            ),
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
