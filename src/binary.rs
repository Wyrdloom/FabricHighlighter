//! A [`SyntaxSet`] as bytes, so an app embeds its syntaxes linked ahead of time and never reads YAML: our own layout,
//! beginning with a mark and a format number, a set from another format refused.
//!
//! Numbers are little-endian `u32`s; text is its length then its UTF-8; a list is its length then its items; a
//! choice is a byte saying which.

use crate::scope::{ClearAmount, Scope, Scopes};
use crate::set::{Context, ContextId, LinkedOp, Pattern, PatternRegex, SyntaxInfo, SyntaxSet};

const MARK: &[u8; 4] = b"FHSS";
/// The layout's number: a change to it is a new number, and sets of an older one are refused.
const FORMAT: u32 = 1;

struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, n: u32) {
        self.0.extend_from_slice(&n.to_le_bytes());
    }
    fn usize(&mut self, n: usize) {
        self.u32(n as u32);
    }
    fn bool(&mut self, b: bool) {
        self.0.push(u8::from(b));
    }
    fn text(&mut self, text: &str) {
        self.usize(text.len());
        self.0.extend_from_slice(text.as_bytes());
    }
    fn texts(&mut self, list: &[String]) {
        self.usize(list.len());
        for t in list {
            self.text(t);
        }
    }
    fn maybe_u32(&mut self, n: Option<u32>) {
        self.bool(n.is_some());
        if let Some(n) = n {
            self.u32(n);
        }
    }
    fn scopes(&mut self, list: &[Scope]) {
        self.usize(list.len());
        for s in list {
            self.u32(s.0);
        }
    }
    fn contexts(&mut self, list: &[ContextId]) {
        self.usize(list.len());
        for c in list {
            self.u32(c.0);
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

type Read<T> = Result<T, String>;

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Read<&[u8]> {
        let end = self.at.checked_add(n).filter(|end| *end <= self.bytes.len()).ok_or("the syntax set ends early")?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn u32(&mut self) -> Read<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn usize(&mut self) -> Read<usize> {
        Ok(self.u32()? as usize)
    }
    /// A list's length, refused when it couldn't fit in what's left (each item at least `least` bytes).
    fn len(&mut self, least: usize) -> Read<usize> {
        let n = self.usize()?;
        if n.saturating_mul(least) > self.bytes.len() - self.at {
            return Err(String::from("the syntax set names a list longer than itself"));
        }
        Ok(n)
    }
    fn bool(&mut self) -> Read<bool> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(format!("the syntax set has {b} where a yes or no goes")),
        }
    }
    fn text(&mut self) -> Read<String> {
        let n = self.len(1)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| String::from("the syntax set has text that isn't UTF-8"))
    }
    fn texts(&mut self) -> Read<Vec<String>> {
        let n = self.len(4)?;
        (0..n).map(|_| self.text()).collect()
    }
    fn maybe_u32(&mut self) -> Read<Option<u32>> {
        Ok(if self.bool()? { Some(self.u32()?) } else { None })
    }
    fn scopes(&mut self, count: usize) -> Read<Vec<Scope>> {
        let n = self.len(4)?;
        (0..n).map(|_| self.u32().and_then(|s| check(s, count, "scope").map(Scope))).collect()
    }
    fn context(&mut self, count: usize) -> Read<ContextId> {
        self.u32().and_then(|c| check(c, count, "context").map(ContextId))
    }
    fn contexts(&mut self, count: usize) -> Read<Vec<ContextId>> {
        let n = self.len(4)?;
        (0..n).map(|_| self.context(count)).collect()
    }
    fn pattern(&mut self, count: usize) -> Read<u32> {
        self.u32().and_then(|p| check(p, count, "pattern"))
    }
}

/// `n`, when it's one of `count` things.
fn check(n: u32, count: usize, what: &str) -> Read<u32> {
    if (n as usize) < count { Ok(n) } else { Err(format!("the syntax set names a {what} it doesn't have")) }
}

impl SyntaxSet {
    /// The set as bytes, for [`SyntaxSet::from_bytes`].
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer(MARK.to_vec());
        w.u32(FORMAT);
        w.texts(&self.scopes().names());
        w.usize(self.contexts.len());
        w.usize(self.patterns.len());
        w.usize(self.syntaxes().len());
        for s in self.syntaxes() {
            w.text(&s.name);
            w.text(&s.scope);
            w.texts(&s.file_extensions);
            w.bool(s.first_line_match.is_some());
            w.text(s.first_line_match.as_deref().unwrap_or_default());
            w.bool(s.hidden);
            w.text(&s.file_name);
            w.u32(s.top.0);
            w.u32(s.main.0);
        }
        for c in &self.contexts {
            w.scopes(&c.meta_scope);
            w.scopes(&c.meta_content_scope);
            match c.clear_scopes {
                None => w.0.push(0),
                Some(ClearAmount::All) => w.0.push(1),
                Some(ClearAmount::TopN(n)) => {
                    w.0.push(2);
                    w.usize(n);
                }
            }
            w.maybe_u32(c.prototype.map(|p| p.0));
            w.usize(c.patterns.len());
            for p in &c.patterns {
                w.u32(*p);
            }
            w.bool(c.backrefs);
        }
        for p in &self.patterns {
            w.text(&p.regex.source);
            w.bool(p.regex.backrefs);
            w.bool(p.regex.search_start);
            w.scopes(&p.scope);
            w.usize(p.captures.len());
            for (n, scopes) in &p.captures {
                w.usize(*n);
                w.scopes(scopes);
            }
            match &p.op {
                LinkedOp::None => w.0.push(0),
                LinkedOp::Push(targets) => {
                    w.0.push(1);
                    w.contexts(targets);
                }
                LinkedOp::Set(targets) => {
                    w.0.push(2);
                    w.contexts(targets);
                }
                LinkedOp::Pop(n) => {
                    w.0.push(3);
                    w.usize(*n);
                }
                LinkedOp::Branch { name, targets } => {
                    w.0.push(4);
                    w.text(name);
                    w.contexts(targets);
                }
                LinkedOp::Fail(name) => {
                    w.0.push(5);
                    w.text(name);
                }
            }
            w.maybe_u32(p.with_prototype.map(|c| c.0));
            w.usize(p.pop_first);
            w.u32(p.version);
            w.maybe_u32(p.escape);
        }
        w.0
    }

    /// A set from [`SyntaxSet::to_bytes`], or why it can't be read: another format, or bytes that aren't a set.
    pub fn from_bytes(bytes: &[u8]) -> Result<SyntaxSet, String> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != MARK {
            return Err(String::from("these bytes aren't a Fabric Highlighter syntax set"));
        }
        let format = r.u32()?;
        if format != FORMAT {
            return Err(format!("the syntax set is of format {format}; this Fabric Highlighter reads format {FORMAT}"));
        }
        let names = r.texts()?;
        let scope_count = names.len();
        let scopes = Scopes::from_names(names);
        let context_count = r.len(1)?;
        let pattern_count = r.len(1)?;
        let syntax_count = r.len(1)?;
        let mut syntaxes = Vec::with_capacity(syntax_count);
        for _ in 0..syntax_count {
            let name = r.text()?;
            let scope = r.text()?;
            let file_extensions = r.texts()?;
            let has_first_line = r.bool()?;
            let first_line = r.text()?;
            let hidden = r.bool()?;
            let file_name = r.text()?;
            let top = Scope(check(r.u32()?, scope_count, "scope")?);
            let main = r.context(context_count)?;
            syntaxes.push(SyntaxInfo::new(name, scope, file_extensions, has_first_line.then_some(first_line), hidden, file_name, top, main));
        }
        let mut contexts = Vec::with_capacity(context_count);
        for _ in 0..context_count {
            let meta_scope = r.scopes(scope_count)?;
            let meta_content_scope = r.scopes(scope_count)?;
            let clear_scopes = match r.take(1)?[0] {
                0 => None,
                1 => Some(ClearAmount::All),
                2 => Some(ClearAmount::TopN(r.usize()?)),
                b => return Err(format!("the syntax set has {b} where a clear_scopes goes")),
            };
            let prototype = r.maybe_u32()?.map(|p| check(p, context_count, "context").map(ContextId)).transpose()?;
            let n = r.len(4)?;
            let patterns = (0..n).map(|_| r.pattern(pattern_count)).collect::<Read<Vec<u32>>>()?;
            let backrefs = r.bool()?;
            contexts.push(Context { meta_scope, meta_content_scope, clear_scopes, prototype, patterns, backrefs });
        }
        let mut patterns = Vec::with_capacity(pattern_count);
        for _ in 0..pattern_count {
            let source = r.text()?;
            let backrefs = r.bool()?;
            let search_start = r.bool()?;
            let scope = r.scopes(scope_count)?;
            let n = r.len(8)?;
            let captures = (0..n).map(|_| Ok((r.usize()?, r.scopes(scope_count)?))).collect::<Read<Vec<_>>>()?;
            let op = match r.take(1)?[0] {
                0 => LinkedOp::None,
                1 => LinkedOp::Push(r.contexts(context_count)?),
                2 => LinkedOp::Set(r.contexts(context_count)?),
                3 => LinkedOp::Pop(r.usize()?),
                4 => LinkedOp::Branch { name: r.text()?, targets: r.contexts(context_count)? },
                5 => LinkedOp::Fail(r.text()?),
                b => return Err(format!("the syntax set has {b} where a rule's action goes")),
            };
            if matches!(&op, LinkedOp::Push(t) | LinkedOp::Set(t) | LinkedOp::Branch { targets: t, .. } if t.is_empty()) {
                return Err(String::from("the syntax set has a rule going to no context"));
            }
            let with_prototype = r.maybe_u32()?.map(|c| check(c, context_count, "context").map(ContextId)).transpose()?;
            let pop_first = r.usize()?;
            let version = r.u32()?;
            let escape = r.maybe_u32()?.map(|p| check(p, pattern_count, "pattern")).transpose()?;
            patterns.push(Pattern { regex: PatternRegex::kept(source, backrefs, search_start), scope, captures, op, with_prototype, pop_first, version, escape });
        }
        if r.at != bytes.len() {
            return Err(String::from("the syntax set has bytes after its end"));
        }
        if syntaxes.is_empty() {
            return Err(String::from("the syntax set has no syntaxes"));
        }
        Ok(SyntaxSet::from_parts(syntaxes, contexts, patterns, scopes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::SyntaxDefinition;
    use crate::parse::ParseState;

    const SYNTAX: &str = r#"
name: B
scope: source.b
file_extensions: [b]
first_line_match: '^#!.*\bb\b'
contexts:
  prototype:
    - match: '#.*\n'
      scope: comment.b
  main:
    - match: (?=\()
      branch_point: parens
      branch: [arrow, group]
    - match: '"'
      push: string
    - match: '<<(\w+)'
      push: heredoc
  string:
    - meta_scope: string.b
    - clear_scopes: 1
    - match: '"'
      pop: true
  heredoc:
    - meta_content_scope: string.heredoc.b
    - match: '^\1$'
      pop: true
  arrow:
    - meta_scope: meta.arrow.b
    - match: \)\s*=>
      pop: 1
      push: string
    - match: \)
      fail: parens
    - match: (\w+)
      captures:
        1: variable.parameter.b
  group:
    - meta_scope: meta.group.b
    - match: \)
      pop: true
"#;

    fn ops(set: &SyntaxSet, text: &str) -> Vec<String> {
        let mut state = ParseState::new(set.find_by_name("B").unwrap());
        let mut out = Vec::new();
        for line in text.split_inclusive('\n') {
            let parsed = state.parse_line(line, set);
            out.truncate(out.len() - parsed.redone.len());
            for ops in parsed.redone.into_iter().chain(std::iter::once(parsed.ops)) {
                out.push(format!("{ops:?}"));
            }
        }
        out
    }

    /// A set read back from its bytes is the same set: the same bytes again, and the same highlighting.
    #[test]
    fn a_set_read_back_from_its_bytes_highlights_the_same() {
        let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(SYNTAX, "B").unwrap()]);
        let bytes = set.to_bytes();
        let back = SyntaxSet::from_bytes(&bytes).unwrap();
        assert_eq!(back.to_bytes(), bytes);
        let text = "# c\n(a) => \"s\"\n(a\nb)\n<<END\nx\nEND\n";
        assert_eq!(ops(&back, text), ops(&set, text));
        assert_eq!(back.find_by_first_line("#!/bin/b").map(|s| s.name.as_str()), Some("B"));
        assert_eq!(back.find_by_extension("b").map(|s| s.scope.as_str()), Some("source.b"));
    }

    /// Bytes that aren't a set, of another format, or cut short are refused, never read as a set or panicking.
    #[test]
    fn bytes_that_arent_a_set_are_refused() {
        let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(SYNTAX, "B").unwrap()]);
        let bytes = set.to_bytes();
        assert!(SyntaxSet::from_bytes(b"nope").unwrap_err().contains("aren't"));
        let mut other = bytes.clone();
        other[4] = 99;
        assert!(SyntaxSet::from_bytes(&other).unwrap_err().contains("format 99"));
        for cut in 0..bytes.len() {
            assert!(SyntaxSet::from_bytes(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(SyntaxSet::from_bytes(&longer).is_err());
    }
}
