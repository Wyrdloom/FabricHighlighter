//! Sublime Text's syntax tests (`syntax_test_*` files): a file of the language whose comments assert the scopes of
//! the line above them, run against a [`SyntaxSet`].
//!
//! The first line names the syntax: `// SYNTAX TEST "Packages/Rust/Rust.sublime-syntax"`, its comment token (here
//! `//`) starting every assertion after it. An assertion's `^` marks the columns of the last line that isn't one, and
//! `<-` the column its comment token starts at; the selector after it is what the scopes there must match.

use crate::parse::ParseState;
use crate::scope::{Scope, ScopeStack, Scopes};
use crate::set::SyntaxSet;

/// What a syntax test found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The syntax named, by its file's name.
    pub syntax: String,
    pub assertions: usize,
    /// Each assertion that failed: its line (from 1), the column, the selector, and the scopes there.
    pub failures: Vec<String>,
}

/// Runs the syntax test `text`. An error when its first line names no syntax, or one the set hasn't.
pub fn run(set: &SyntaxSet, text: &str) -> Result<Outcome, String> {
    let first = text.lines().next().unwrap_or_default();
    let at = first.find("SYNTAX TEST").ok_or("the first line isn't a SYNTAX TEST header")?;
    let token = first[..at].trim().to_string();
    if token.is_empty() {
        return Err(String::from("the header has no comment token before SYNTAX TEST"));
    }
    let named = first[at..].split('"').nth(1).ok_or("the header names no syntax in quotes")?;
    let file = named.rsplit('/').next().unwrap_or(named);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let syntax = set.syntaxes().iter().find(|s| s.file_name == stem).or_else(|| set.find_by_name(stem)).ok_or_else(|| format!("no syntax {named}"))?;
    let mut outcome = Outcome { syntax: stem.to_string(), ..Outcome::default() };
    // Every line highlighted first, with the scopes over each of its chars (its newline last): a column past a line's
    // end is a char of the lines after it, as Sublime Text checks one in its buffer
    let mut state = ParseState::new(syntax);
    let mut lines: Vec<(String, Vec<Vec<Scope>>)> = Vec::new();
    // (The scope stack after each line, for those after the lines a fail rewinds into)
    let mut after: Vec<ScopeStack> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    for line in text.split_inclusive('\n') {
        let shown = line.strip_suffix('\n').unwrap_or(line);
        let shown = shown.strip_suffix('\r').unwrap_or(shown);
        texts.push(format!("{shown}\n"));
        let parsed = state.parse_line(texts.last().map_or("", String::as_str), set);
        let from = texts.len() - 1 - parsed.redone.len();
        lines.truncate(from);
        after.truncate(from);
        let mut stack = after.last().cloned().unwrap_or_default();
        for (number, ops) in (from..).zip(parsed.redone.into_iter().chain(std::iter::once(parsed.ops))) {
            let with_newline = &texts[number];
            let mut over: Vec<Vec<Scope>> = Vec::new();
            let mut next = ops.into_iter().peekable();
            for (byte, _) in with_newline.char_indices() {
                while let Some((_, op)) = next.next_if(|(pos, _)| *pos <= byte) {
                    stack.apply(&op);
                }
                over.push(stack.as_slice().to_vec());
            }
            for (_, op) in next {
                stack.apply(&op);
            }
            lines.push((with_newline[..with_newline.len() - 1].to_string(), over));
            after.push(stack.clone());
        }
    }
    // The scopes at column `col` of line `tested`, or as far past its end into the lines after
    let at = |tested: usize, col: usize| -> Option<&Vec<Scope>> {
        let (mut line, mut col) = (tested, col);
        while let Some((_, over)) = lines.get(line) {
            if col < over.len() {
                return over.get(col);
            }
            col -= over.len();
            line += 1;
        }
        lines.last().and_then(|(_, over)| over.last())
    };
    // The last line that isn't an assertion
    let mut tested: Option<usize> = None;
    for (number, (shown, _)) in lines.iter().enumerate() {
        // (An assertion is the line's first comment token with `^` or `<-` after it, code before it or not)
        let assertion = (number > 0)
            .then(|| shown.find(&token))
            .flatten()
            .and_then(|at| {
                let after = &shown[at + token.len()..];
                let rest = after.trim_start();
                (rest.starts_with('^') || rest.starts_with("<-")).then_some((at, after, rest))
            });
        let Some((token_at, after, rest)) = assertion else {
            tested = Some(number);
            continue;
        };
        let Some(tested) = tested else { continue };
        let token_col = shown[..token_at].chars().count();
        let rest_col = token_col + token.chars().count() + (after.chars().count() - rest.chars().count());
        let (columns, selector): (Vec<usize>, &str) = if let Some(sel) = rest.strip_prefix("<-") {
            (vec![token_col], sel)
        } else {
            let carets = rest.chars().take_while(|c| *c == '^').count();
            ((rest_col..rest_col + carets).collect(), &rest[carets..])
        };
        let selector = selector.trim();
        // (A selector ending in the language's closing comment token, `-->`, `*/`, leaves it out)
        let selector = closing_token(&token).and_then(|end| selector.find(end).map(|at| &selector[..at])).unwrap_or(selector).trim();
        let parsed = Selector::parse(selector).unwrap_or_else(|| Selector::parse_loose(selector));
        outcome.assertions += 1;
        for col in columns {
            let Some(scopes) = at(tested, col) else { break };
            if !parsed.matches(scopes, set.scopes()) {
                let names: Vec<String> = scopes.iter().map(|s| set.scopes().name(*s)).collect();
                outcome.failures.push(format!("line {}, column {}: {selector:?} isn't matched by {}", number + 1, col + 1, names.join(" ")));
                break;
            }
        }
    }
    Ok(outcome)
}

/// The token that closes a block comment opened with `token`.
fn closing_token(token: &str) -> Option<&'static str> {
    match token {
        "<!--" => Some("-->"),
        "<!---" => Some("--->"),
        "/*" => Some("*/"),
        "(*" => Some("*)"),
        "{-" => Some("-}"),
        "{#" => Some("#}"),
        "--[[" => Some("]]"),
        _ => None,
    }
}

/// A scope selector: `source.rust meta.function - comment`, `string | constant`, `(a, b) & c`.
#[derive(Debug, Clone, PartialEq)]
pub enum Selector {
    /// Scopes that must be on the stack in this order, each a prefix of one by its dot-separated parts.
    Path(Vec<String>),
    Or(Vec<Selector>),
    And(Box<Selector>, Box<Selector>),
    Without(Box<Selector>, Box<Selector>),
    /// Matches anything (an empty selector).
    Any,
}

impl Selector {
    pub fn parse(text: &str) -> Option<Selector> {
        let tokens = tokenize(text);
        let mut at = 0;
        let s = parse_or(&tokens, &mut at)?;
        (at == tokens.len()).then_some(s)
    }

    /// A selector read as syntect reads them, for one with text `parse` can't read (`-comment() {}`): alternatives by
    /// `,` or `|`, each a path of scopes with exclusions after ` -`, an empty exclusion excluding everything.
    pub fn parse_loose(text: &str) -> Selector {
        let alternatives = format!(" {text}")
            .split([',', '|'])
            .map(|alt| {
                let mut parts = alt.split(" -");
                let path: Vec<String> = parts.next().unwrap_or_default().split_whitespace().map(String::from).collect();
                let path = if path.is_empty() { Selector::Any } else { Selector::Path(path) };
                parts.fold(path, |kept, exclude| {
                    let names: Vec<String> = exclude.split_whitespace().map(String::from).collect();
                    let excluded = if names.is_empty() { Selector::Any } else { Selector::Path(names) };
                    Selector::Without(Box::new(kept), Box::new(excluded))
                })
            })
            .collect();
        Selector::Or(alternatives)
    }

    /// Whether the scopes `stack` (outermost first) match.
    pub fn matches(&self, stack: &[Scope], scopes: &Scopes) -> bool {
        match self {
            Selector::Any => true,
            Selector::Or(all) => all.iter().any(|s| s.matches(stack, scopes)),
            Selector::And(a, b) => a.matches(stack, scopes) && b.matches(stack, scopes),
            Selector::Without(a, b) => a.matches(stack, scopes) && !b.matches(stack, scopes),
            Selector::Path(parts) => {
                let mut i = 0;
                for scope in stack {
                    if i < parts.len() && is_prefix(&parts[i], &scopes.name(*scope)) {
                        i += 1;
                    }
                }
                i == parts.len()
            }
        }
    }
}

/// Whether `prefix` names `scope` or a scope it's in by its dot-separated parts (`string` of `string.quoted`).
fn is_prefix(prefix: &str, scope: &str) -> bool {
    scope == prefix || (scope.starts_with(prefix) && scope.as_bytes().get(prefix.len()) == Some(&b'.')) || prefix.ends_with('.') && scope.starts_with(prefix)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Name(String),
    Or,
    And,
    Minus,
    Open,
    Close,
}

fn tokenize(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '|' | ',' => {
                out.push(Token::Or);
                i += 1;
            }
            '&' => {
                out.push(Token::And);
                i += 1;
            }
            '(' => {
                out.push(Token::Open);
                i += 1;
            }
            ')' => {
                out.push(Token::Close);
                i += 1;
            }
            // (A `-` begins an exclusion where a name can't go on: `a - b`, `a -b`; `meta.a-b` is one name)
            '-' => {
                out.push(Token::Minus);
                i += 1;
            }
            _ => {
                let from = i;
                while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], '|' | ',' | '&' | '(' | ')') && !(chars[i] == '-' && i > from && chars[i - 1].is_whitespace()) {
                    i += 1;
                }
                out.push(Token::Name(chars[from..i].iter().collect()));
            }
        }
    }
    out
}

fn parse_or(tokens: &[Token], at: &mut usize) -> Option<Selector> {
    let mut all = vec![parse_and(tokens, at)?];
    while tokens.get(*at) == Some(&Token::Or) {
        *at += 1;
        all.push(parse_and(tokens, at)?);
    }
    Some(if all.len() == 1 { all.remove(0) } else { Selector::Or(all) })
}

fn parse_and(tokens: &[Token], at: &mut usize) -> Option<Selector> {
    let mut left = if tokens.get(*at) == Some(&Token::Minus) { Selector::Any } else { parse_path(tokens, at)? };
    loop {
        match tokens.get(*at) {
            Some(Token::And) => {
                *at += 1;
                left = Selector::And(Box::new(left), Box::new(parse_path(tokens, at)?));
            }
            Some(Token::Minus) => {
                *at += 1;
                left = Selector::Without(Box::new(left), Box::new(parse_path(tokens, at)?));
            }
            _ => return Some(left),
        }
    }
}

fn parse_path(tokens: &[Token], at: &mut usize) -> Option<Selector> {
    if tokens.get(*at) == Some(&Token::Open) {
        *at += 1;
        let inner = parse_or(tokens, at)?;
        if tokens.get(*at) != Some(&Token::Close) {
            return None;
        }
        *at += 1;
        return Some(inner);
    }
    let mut parts = Vec::new();
    while let Some(Token::Name(name)) = tokens.get(*at) {
        parts.push(name.clone());
        *at += 1;
    }
    Some(if parts.is_empty() { Selector::Any } else { Selector::Path(parts) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::SyntaxDefinition;

    #[test]
    fn selectors_match_paths_alternatives_and_exclusions() {
        let scopes = Scopes::default();
        let stack = scopes.intern_all("source.rust meta.function.rust string.quoted.double.rust");
        let m = |s: &str| Selector::parse(s).unwrap().matches(&stack, &scopes);
        assert!(m("source meta.function string"));
        assert!(m("string.quoted"));
        assert!(!m("string.quoted.single"));
        assert!(!m("string meta.function"), "in order");
        assert!(m("constant | string"));
        assert!(m("source - comment"));
        assert!(!m("source - string"));
        assert!(m("(comment, string) & meta"));
        assert!(m("meta.function-call | source"), "a - in a name is part of it");
        assert!(!m("meta.function-call"));
    }

    /// A selector `parse` can't read is read as syntect reads it (JavaScript's `-comment() {}`).
    #[test]
    fn a_selector_that_cant_be_read_is_read_loosely() {
        let scopes = Scopes::default();
        let stack = scopes.intern_all("source.js string.quoted");
        assert!(Selector::parse("-comment() {}").is_none());
        assert!(Selector::parse_loose("-comment() {}").matches(&stack, &scopes));
        assert!(!Selector::parse_loose("source - string").matches(&stack, &scopes));
        assert!(!Selector::parse_loose("source -").matches(&stack, &scopes), "an empty exclusion excludes all");
    }

    /// An assertion can follow code on its line (ASP's ` ,def _ '^^^`), and a line with one isn't a line tested.
    #[test]
    fn an_assertion_after_code_on_its_line_is_read() {
        let def = SyntaxDefinition::from_yaml("name: K\nscope: source.k\ncontexts:\n  main:\n    - match: '\\d+'\n      scope: constant.numeric.k\n", "K").unwrap();
        let (set, _) = SyntaxSet::link(vec![def]);
        let text = "# SYNTAX TEST \"K.sublime-syntax\"\n12 x\nzz # ^ source - constant\n#^ - constant\n";
        let outcome = run(&set, text).unwrap();
        assert_eq!(outcome.assertions, 2);
        assert_eq!(outcome.failures.len(), 1, "the second checks line 2 (its 2 is a number), not the line with code: {:?}", outcome.failures);
    }

    #[test]
    fn a_syntax_tests_assertions_are_checked_against_the_line_above() {
        let def = SyntaxDefinition::from_yaml("name: K\nscope: source.k\ncontexts:\n  main:\n    - match: '#.*'\n      scope: comment.k\n    - match: '\\d+'\n      scope: constant.numeric.k\n", "K").unwrap();
        let (set, _) = SyntaxSet::link(vec![def]);
        let text = "# SYNTAX TEST \"K.sublime-syntax\"\nx 12 y\n# ^^ constant.numeric\n#    ^ source - constant\n#<- source - comment\n  12\n# ^ comment\n#     ^ comment\n";
        let outcome = run(&set, text).unwrap();
        assert_eq!(outcome.assertions, 5);
        assert_eq!(outcome.failures.len(), 1, "{:?}", outcome.failures);
        assert!(outcome.failures[0].starts_with("line 7"), "{:?}", outcome.failures);
        // (Line 8's column 7 is past line 6's end: the char of the buffer there is the `#` of line 7, a comment)
    }
}
