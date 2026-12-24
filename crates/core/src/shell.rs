//! Tells the code of a shell command from the text it only carries, so a
//! `cmd:` guard stops `pkill -f x` but not a commit message, a comment or a
//! script written through a heredoc that mentions it.

use std::ops::Range;

/// Programs that run the text handed to them: what they get quoted or through
/// a heredoc is still code.
const RUNNERS: &[&str] = &[
    "bash", "dash", "eval", "fish", "ksh", "sh", "ssh", "su", "watch", "zsh",
];

/// Byte ranges of `command` that no shell runs: quoted arguments, heredoc
/// bodies and comments. A `$(…)` inside double quotes is code.
#[must_use]
pub fn text_spans(command: &str) -> Vec<Range<usize>> {
    let mut scanner = Scanner {
        src: command,
        bytes: command.as_bytes(),
        spans: Vec::new(),
    };
    scanner.code(0, None);
    scanner.spans.sort_by_key(|span| span.start);
    scanner.spans
}

struct Heredoc<'a> {
    end: &'a str,
    runs: bool,
}

struct Scanner<'a> {
    src: &'a str,
    bytes: &'a [u8],
    spans: Vec<Range<usize>>,
}

impl<'a> Scanner<'a> {
    /// Scans code from `at` up to `close` (or the end) and returns the
    /// position after it.
    fn code(&mut self, mut at: usize, close: Option<u8>) -> usize {
        let mut word = at;
        let mut runs = false;
        let mut line_runs = false;
        let mut heredocs: Vec<Heredoc<'a>> = Vec::new();
        while let Some(&byte) = self.bytes.get(at) {
            if matches!(
                byte,
                b' ' | b'\t' | b'\n' | b';' | b'|' | b'&' | b'(' | b')'
            ) {
                runs |= is_runner(&self.src[word..at]);
                line_runs |= runs;
            }
            if close == Some(byte) {
                return at + 1;
            }
            match byte {
                b'\\' => at = self.after_char(at + 1),
                b'\'' => at = self.single_quoted(at, runs),
                b'"' => at = self.double_quoted(at, runs),
                b'#' if at == word => at = self.text_until(at, self.line_end(at)),
                b'<' if self.src[at..].starts_with("<<<") => at += 3,
                b'<' if self.src[at..].starts_with("<<") => {
                    let (next, end) = self.heredoc_mark(at + 2);
                    heredocs.extend(end.map(|end| Heredoc { end, runs }));
                    at = next;
                }
                b'(' => {
                    at = self.code(at + 1, Some(b')'));
                    word = at;
                }
                b'`' => at = self.code(at + 1, Some(b'`')),
                b'\n' => {
                    at += 1;
                    for doc in heredocs.drain(..) {
                        at = self.heredoc_body(at, doc.end, doc.runs || line_runs);
                    }
                    (word, runs, line_runs) = (at, false, false);
                }
                b' ' | b'\t' => {
                    at += 1;
                    word = at;
                }
                b';' | b'|' | b'&' | b')' => {
                    at += 1;
                    (word, runs) = (at, false);
                }
                _ => at = self.after_char(at),
            }
        }
        at
    }

    fn after_char(&self, at: usize) -> usize {
        self.src
            .get(at..)
            .and_then(|rest| rest.chars().next())
            .map_or(self.bytes.len(), |c| at + c.len_utf8())
    }

    fn line_end(&self, at: usize) -> usize {
        self.src[at..]
            .find('\n')
            .map_or(self.bytes.len(), |len| at + len)
    }

    fn text_until(&mut self, at: usize, end: usize) -> usize {
        if at < end {
            self.spans.push(at..end);
        }
        end
    }

    fn single_quoted(&mut self, at: usize, runs: bool) -> usize {
        let escapes = at > 0 && self.bytes[at - 1] == b'$';
        let mut end = at + 1;
        while let Some(&byte) = self.bytes.get(end) {
            match byte {
                b'\\' if escapes => end = self.after_char(end + 1),
                b'\'' => break,
                _ => end = self.after_char(end),
            }
        }
        let next = (end + 1).min(self.bytes.len());
        if runs {
            next
        } else {
            self.text_until(at, next)
        }
    }

    fn double_quoted(&mut self, at: usize, runs: bool) -> usize {
        let mut text = at;
        let mut end = at + 1;
        while let Some(&byte) = self.bytes.get(end) {
            let nested = match byte {
                b'"' => break,
                b'`' => Some((end + 1, b'`')),
                b'$' if self.src[end..].starts_with("$(") => Some((end + 2, b')')),
                _ => None,
            };
            if let Some((code, close)) = nested {
                if !runs {
                    self.text_until(text, end);
                }
                end = self.code(code, Some(close));
                text = end;
            } else if byte == b'\\' {
                end = self.after_char(end + 1);
            } else {
                end = self.after_char(end);
            }
        }
        let next = (end + 1).min(self.bytes.len());
        if runs {
            next
        } else {
            self.text_until(text, next)
        }
    }

    /// Reads the end word of a heredoc, from the byte after its `<<`.
    fn heredoc_mark(&self, at: usize) -> (usize, Option<&'a str>) {
        let (len, mark) = heredoc_end(&self.src[at..]);
        (at + len, mark)
    }

    fn heredoc_body(&mut self, start: usize, end: &str, runs: bool) -> usize {
        let len = self.bytes.len();
        let mut at = start;
        while at < len {
            let line_end = self.line_end(at);
            let next = (line_end + 1).min(len);
            if self.src[at..line_end].trim_start_matches('\t') == end {
                if !runs {
                    self.text_until(start, at);
                }
                return next;
            }
            at = next;
        }
        if !runs {
            self.text_until(start, len);
        }
        len
    }
}

/// The word that ends a heredoc, from what comes after its `<<`, and how much
/// of it was read. In quotes it may be any text; without them, a number after
/// `<<` is arithmetic.
pub(crate) fn heredoc_end(rest: &str) -> (usize, Option<&str>) {
    let word = rest.strip_prefix('-').unwrap_or(rest);
    let word = word.trim_start_matches([' ', '\t']);
    let from = rest.len() - word.len();
    let quote = word.chars().next().filter(|c| matches!(c, '\'' | '"'));
    if let Some(quote) = quote {
        let word = &word[1..];
        let len = word.find([quote, '\n']).unwrap_or(word.len());
        let closing = usize::from(word[len..].starts_with(quote));
        return (from + 1 + len + closing, (len > 0).then(|| &word[..len]));
    }
    let escaped = usize::from(word.starts_with('\\'));
    let word = &word[escaped..];
    let len = word
        .find(|c: char| c.is_whitespace() || ";&|()<>'\"`".contains(c))
        .unwrap_or(word.len());
    if len == 0 || word.starts_with(|c: char| c.is_ascii_digit()) {
        return (0, None);
    }
    (from + escaped + len, Some(&word[..len]))
}

fn is_runner(word: &str) -> bool {
    let name = word.rsplit('/').next().unwrap_or(word);
    RUNNERS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(command: &str) -> Vec<&str> {
        text_spans(command)
            .into_iter()
            .map(|span| &command[span])
            .collect()
    }

    #[test]
    fn quotes_comments_and_heredocs_are_text() {
        assert_eq!(
            text_of("grep 'a b' f; echo \"c d\""),
            vec!["'a b'", "\"c d\""]
        );
        assert_eq!(text_of("ls # rm -rf /\npwd"), vec!["# rm -rf /"]);
        assert_eq!(text_of("echo a#b $# ${#x}"), Vec::<&str>::new());
        assert_eq!(
            text_of("cat > f <<'EOF' && ls\nrm -rf /\nEOF\npwd"),
            vec!["rm -rf /\n"]
        );
        assert_eq!(
            text_of("cat <<-A <<B\none\n\tA\ntwo\nB\nls"),
            vec!["one\n", "two\n"]
        );
        assert_eq!(text_of(r"echo $'it\'s' x"), vec![r"'it\'s'"]);
        assert_eq!(
            text_of("git commit -m \"$(cat <<'EOF'\nfix (a)\nEOF\n)\""),
            vec!["\"", "fix (a)\n", "\""]
        );
    }

    #[test]
    fn code_inside_quotes_stays_code() {
        assert_eq!(
            text_of("x=\"a $(kill -9 1) b\""),
            vec!["\"a ", " b\""],
            "a command substitution runs"
        );
        assert_eq!(text_of("x=\"a `kill 1`\""), vec!["\"a ", "\""]);
        for runs in [
            "bash -c 'rm x'",
            "/usr/bin/ssh host \"rm -rf /srv\"",
            "sudo su app -c 'rm x'",
            "ssh host bash <<EOF\nrm -rf /srv\nEOF",
            "cat <<EOF | ssh host sh\nrm x\nEOF",
        ] {
            assert_eq!(text_of(runs), Vec::<&str>::new(), "{runs}");
        }
        assert_eq!(text_of("ssh host ls; echo 'rm x'"), vec!["'rm x'"]);
        assert_eq!(text_of("(ssh host 'rm x'; echo 'rm x')"), vec!["'rm x'"]);
    }

    #[test]
    fn odd_input_never_panics() {
        for command in [
            "",
            "'",
            "\"",
            "\\",
            "$(",
            "`",
            "<<",
            "<<'",
            "<<-",
            "<<EOF",
            "<<EOF\n",
            "\"$(",
            "ñ\\",
            "\"ñ\\",
            "$'ñ\\",
            "1<<2",
            "a) b;;",
            "echo \"é $(echo 'ü\" x",
            "<<'ñ\nñ",
            "((1<<n))",
        ] {
            for span in text_spans(command) {
                assert!(command.get(span).is_some(), "{command}");
            }
        }
    }
}
