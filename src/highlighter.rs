//! A text highlighted line by line with its scope stack kept: each line given back with the scopes it began with and
//! its changes, and with it the lines before it that a `fail` redid, so a caller never works out the stacks itself.

use crate::parse::ParseState;
use crate::scope::{ScopeStack, ScopeStackOp};
use crate::set::{SyntaxInfo, SyntaxSet};

/// Where highlighting stands between lines, scopes and all. Two at places with the same stacks and no branch point
/// held are equal, so a caller keeping them can tell when an edit's effect has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlighter {
    state: ParseState,
    stack: ScopeStack,
    /// The scope stacks the lines the state holds (for its branch points) began with.
    begun: Vec<ScopeStack>,
}

/// One line's highlighting: the scopes over its start, and the changes to them at byte offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedLine {
    pub stack: ScopeStack,
    pub ops: Vec<(usize, ScopeStackOp)>,
}

impl Highlighter {
    pub fn new(syntax: &SyntaxInfo) -> Highlighter {
        Highlighter { state: ParseState::new(syntax), stack: ScopeStack::new(), begun: Vec::new() }
    }

    /// Highlights the next line (with its `\n`). The lines whose highlighting is new: this one last, and before it
    /// any lines before it a `fail` redid, as many as the result's length less one, each replacing what it was.
    pub fn line(&mut self, line: &str, set: &SyntaxSet) -> Vec<HighlightedLine> {
        let parsed = self.state.parse_line(line, set);
        let redone = parsed.redone.len();
        let mut stack = match self.begun.len().checked_sub(redone) {
            Some(first) if redone > 0 => self.begun[first].clone(),
            _ => self.stack.clone(),
        };
        self.begun.truncate(self.begun.len().saturating_sub(redone));
        let mut out = Vec::with_capacity(redone + 1);
        for ops in parsed.redone.into_iter().chain(std::iter::once(parsed.ops)) {
            self.begun.push(stack.clone());
            out.push(HighlightedLine { stack: stack.clone(), ops: ops.clone() });
            for (_, op) in &ops {
                stack.apply(op);
            }
        }
        self.stack = stack;
        let held = self.state.held_lines();
        if self.begun.len() > held {
            self.begun.drain(..self.begun.len() - held);
        }
        out
    }

    /// How many of the lines highlighted last a later line's `fail` could still redo (0 when settled).
    pub fn held_lines(&self) -> usize {
        self.state.held_lines()
    }

    /// Whether no branch point is held: no line after can redo the lines before, so a caller can keep it to highlight
    /// on from.
    pub fn settled(&self) -> bool {
        self.state.held_lines() == 0
    }

    /// The scopes over the end of the last line highlighted.
    pub fn stack(&self) -> &ScopeStack {
        &self.stack
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::SyntaxDefinition;

    const SYNTAX: &str = r#"
name: B
scope: source.b
contexts:
  main:
    - match: (?=\()
      branch_point: parens
      branch: [arrow, group]
  arrow:
    - meta_scope: meta.arrow.b
    - match: \)\s*=>
      pop: true
    - match: \)
      fail: parens
  group:
    - meta_scope: meta.group.b
    - match: \)
      pop: true
"#;

    /// Each line's stack is the one the line before ended with, also for lines a `fail` redid; and once no branch
    /// point is held, two highlighters with the same stacks are equal.
    #[test]
    fn lines_redone_by_a_fail_come_back_with_the_stacks_they_began_with() {
        let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(SYNTAX, "B").unwrap()]);
        let syntax = set.find_by_name("B").unwrap();
        let mut h = Highlighter::new(syntax);
        let names = |stack: &ScopeStack| stack.as_slice().iter().map(|s| set.scopes().name(*s)).collect::<Vec<_>>().join(" ");
        assert_eq!(h.line("x\n", &set).len(), 1);
        let first = h.line("(a\n", &set);
        assert_eq!(names(&first[0].stack), "source.b");
        assert_eq!(names(h.stack()), "source.b meta.arrow.b", "the first context tried");
        assert!(!h.settled());
        assert_eq!(h.held_lines(), 1, "the branch's line");
        h.line("b\n", &set);
        let lines = h.line(")\n", &set);
        assert_eq!(lines.len(), 3, "the lines from the branch's on");
        assert_eq!(names(&lines[0].stack), "source.b");
        assert_eq!(names(&lines[1].stack), "source.b meta.group.b");
        assert_eq!(names(&lines[2].stack), "source.b meta.group.b");
        assert_eq!(names(h.stack()), "source.b");
        assert!(h.settled());
        let mut fresh = Highlighter::new(syntax);
        fresh.line("x\n", &set);
        assert_eq!(h, fresh, "nothing held: the same as any other at the top");
    }
}
