//! Highlighting line by line: where each line's scopes begin and end ([`ScopeStackOp`]s at byte offsets), with the
//! stack of contexts carried from one line to the next, as Sublime Text runs its syntax definitions.
//!
//! At each place in a line, the patterns of the context on top of the stack are searched: the `with_prototype`s in
//! force (those of the contexts on the stack from the bottom up, from where a match of one last pushed), the syntax's
//! prototype, then the context's own. The one matching earliest wins, the first listed of those matching at one
//! place. Its scopes are applied and its op done; the line goes on after its match. An empty match that does nothing
//! is no match; an empty pop that would undo an empty push made at the same place gives way to any other match there,
//! or else the line steps on a char.
//!
//! A `branch` pushes its first context and keeps where it was: a `fail` naming it, while its context is on the stack,
//! puts everything back as it was there and pushes its next context instead. That can be lines back (128 at most), so
//! a line's highlighting can redo the lines before it ([`ParsedLine::redone`]).

use crate::scope::{Scope, ScopeStackOp};
use crate::set::{Context, ContextId, LinkedOp, SyntaxInfo, SyntaxSet};
use std::sync::Arc;

/// The most contexts on the stack: a push past it ends the line's highlighting, as Sublime Text's does.
const MOST_DEPTH: usize = 100;
/// The most searches one line takes, those of the lines redone and of each rewind counted too: past it, the rest of
/// the line is left plain. (Counted for each rewind apart, a crafted line of 10,000 chars took 12 seconds.)
const MOST_SEARCHES: usize = 20_000;
/// The most lines a `fail` rewinds, as Sublime Text's.
const MOST_REWOUND_LINES: usize = 128;
/// The most rewinds one line's highlighting does: past it, a `fail` does nothing.
const MOST_REWINDS: usize = 1_000;

/// A line's highlighting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedLine {
    /// The changes to the scope stack over the line, at byte offsets in order.
    pub ops: Vec<(usize, ScopeStackOp)>,
    /// The lines before it highlighted again, when a `fail` rewound into them: the earliest first, the line just
    /// before this one last. Each replaces what that line was highlighted as before.
    pub redone: Vec<Vec<(usize, ScopeStackOp)>>,
}

/// Where highlighting stands between lines: the stack of contexts, each with what it was pushed with, and the branch
/// points a `fail` can still rewind to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseState {
    stack: Vec<Frame>,
    /// Where a match of a `with_prototype` pushed: the `with_prototype`s of the contexts under it aren't in force
    /// over it.
    proto_starts: Vec<usize>,
    top_scope: Option<Scope>,
    /// The branch points whose contexts are still on the stack, oldest first.
    branches: Vec<BranchPoint>,
    /// The lines from the oldest branch point's on, to highlight again when one's failed to (none when no branch
    /// point's held, so states at two places with the same stack are the same).
    lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Frame {
    context: ContextId,
    /// The `with_prototype` of the rule that pushed it (when it's the last context the rule pushed), and of the
    /// context a set replaced with it.
    prototypes: Vec<ContextId>,
    /// What the groups of the match that pushed it matched, for its patterns' backreferences.
    groups: Option<Arc<Vec<Option<String>>>>,
    /// Holding an embed: its escape, searched before anything over it, which pops it and all over it.
    escape: Option<u32>,
}

/// Where a `branch` matched: everything as it was before its match, and which of its contexts it pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BranchPoint {
    name: String,
    candidate: Candidate,
    groups: Groups,
    /// Its line, in the state's lines.
    line: usize,
    /// The context it pushed, of how many.
    alternative: usize,
    alternatives: usize,
    stack: Vec<Frame>,
    proto_starts: Vec<usize>,
    /// The line's changes before its match.
    ops: Vec<(usize, ScopeStackOp)>,
    /// The stack's length with its context on: below it, its context is popped and it can't be failed to.
    depth: usize,
}

/// One pattern a place is searched with: the frame whose groups its backreferences name, whether it's a
/// `with_prototype`'s, and whether it's the escape of the embed that frame holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Candidate {
    pattern: u32,
    frame: usize,
    from_prototype: bool,
    escape: bool,
}

/// A match: its groups' byte ranges (the whole match first).
type Groups = Vec<Option<(usize, usize)>>;

/// Where a line's highlighting goes on from.
struct Resume {
    line: usize,
    pos: usize,
    ops: Vec<(usize, ScopeStackOp)>,
    empty_push_at: Option<(usize, usize)>,
}

impl ParseState {
    /// The state at the start of a text in `syntax`.
    pub fn new(syntax: &SyntaxInfo) -> ParseState {
        ParseState {
            stack: vec![Frame { context: syntax.main, prototypes: Vec::new(), groups: None, escape: None }],
            proto_starts: Vec::new(),
            top_scope: Some(syntax.top),
            branches: Vec::new(),
            lines: Vec::new(),
        }
    }

    /// Highlights `line` (with its `\n`, as the syntaxes expect), the next line of the text.
    pub fn parse_line(&mut self, line: &str, set: &SyntaxSet) -> ParsedLine {
        // (A branch point too far back is let go)
        let number = self.lines.len();
        self.branches.retain(|b| number - b.line < MOST_REWOUND_LINES);
        self.keep_lines();
        let number = self.lines.len();
        self.lines.push(line.to_string());
        let mut ops = Vec::new();
        if let Some(top) = self.top_scope.take() {
            ops.push((0, ScopeStackOp::Push(top)));
        }
        // The lines highlighted, from `first` on
        let mut first = number;
        let mut done: Vec<Vec<(usize, ScopeStackOp)>> = Vec::new();
        let mut at = Resume { line: number, pos: 0, ops, empty_push_at: None };
        let mut rewinds = 0;
        let mut searches = 0;
        loop {
            let text = self.lines[at.line].clone();
            match self.run_line(set, &text, at, rewinds < MOST_REWINDS, &mut searches) {
                Ok((n, ops)) => {
                    done.push(ops);
                    if n == number {
                        break;
                    }
                    at = Resume { line: n + 1, pos: 0, ops: Vec::new(), empty_push_at: None };
                }
                Err(b) => {
                    rewinds += 1;
                    at = self.rewind(set, b);
                    if at.line < first {
                        first = at.line;
                        done.clear();
                    } else {
                        done.truncate(at.line - first);
                    }
                }
            }
        }
        self.keep_lines();
        let ops = done.pop().unwrap_or_default();
        ParsedLine { ops, redone: done }
    }

    /// How many lines it holds for its branch points (the last highlighted among them): those a `fail` can redo.
    pub fn held_lines(&self) -> usize {
        self.lines.len()
    }

    /// Keeps only the lines from the oldest branch point's on.
    fn keep_lines(&mut self) {
        let oldest = self.branches.first().map_or(self.lines.len(), |b| b.line);
        if oldest > 0 {
            self.lines.drain(..oldest);
            for b in &mut self.branches {
                b.line -= oldest;
            }
        }
    }

    /// Puts everything back as it was where branch point `b` matched, and pushes its next context. Where the line
    /// goes on from.
    fn rewind(&mut self, set: &SyntaxSet, b: usize) -> Resume {
        let point = self.branches[b].clone();
        self.branches.truncate(b);
        self.stack = point.stack;
        self.proto_starts = point.proto_starts;
        let line = self.lines[point.line].clone();
        let mut ops = point.ops;
        let empty_push_at = self.branch(set, point.candidate, &line, point.line, &point.groups, &mut ops, point.alternative + 1);
        Resume { line: point.line, pos: point.groups[0].map_or(0, |(_, e)| e), ops, empty_push_at }
    }

    /// Does a branch's match, pushing its context `alternative`, and keeps where it was. Where an empty match
    /// pushed, and how deep.
    #[allow(clippy::too_many_arguments)]
    fn branch(&mut self, set: &SyntaxSet, candidate: Candidate, line: &str, number: usize, groups: &Groups, ops: &mut Vec<(usize, ScopeStackOp)>, alternative: usize) -> Option<(usize, usize)> {
        let LinkedOp::Branch { name, targets } = &set.pattern(candidate.pattern).op else { return None };
        let (stack, proto_starts, before) = (self.stack.clone(), self.proto_starts.clone(), ops.clone());
        self.step(set, candidate, line, groups, ops, alternative);
        let depth = self.stack.len();
        self.branches.push(BranchPoint { name: name.clone(), candidate, groups: groups.clone(), line: number, alternative, alternatives: targets.len(), stack, proto_starts, ops: before, depth });
        let (start, end) = groups[0].unwrap_or_default();
        (start == end).then_some((end, depth))
    }

    /// The branch point a `fail` naming `name` rewinds to: the latest of that name, when it has a context left to try.
    fn can_fail(&self, name: &str) -> Option<usize> {
        let b = self.branches.iter().rposition(|b| b.name == name)?;
        let point = &self.branches[b];
        (point.alternative + 1 < point.alternatives).then_some(b)
    }

    /// Highlights from `at` to the end of its line, or until a `fail` rewinds (to the branch point it names). The
    /// line's number and changes.
    fn run_line(&mut self, set: &SyntaxSet, line: &str, at: Resume, may_rewind: bool, searches: &mut usize) -> Result<(usize, Vec<(usize, ScopeStackOp)>), usize> {
        let Resume { line: number, mut pos, mut ops, mut empty_push_at } = at;
        // What each candidate found last, from where, for the stack as it is (dropped when it changes)
        let mut candidates = self.candidates(set);
        let mut found: Vec<Option<(usize, Option<Groups>)>> = vec![None; candidates.len()];
        while pos <= line.len() {
            // (Where the last push that took nothing was made, and how deep the stack was with the first context it
            // pushed on: an empty pop there would go back to where it began, and start over)
            let check_loop = empty_push_at == Some((pos, self.stack.len()));
            let mut best: Option<(usize, Groups)> = None;
            // (The best is a pop that would undo an empty push made here: one matching at the same place replaces it)
            let mut best_loops = false;
            for (i, candidate) in candidates.iter().enumerate() {
                let pattern = set.pattern(candidate.pattern);
                let regex = &pattern.regex;
                let reusable = match &found[i] {
                    Some((from, result)) if *from <= pos && !regex.search_start => match result {
                        Some(g) => g[0].is_some_and(|(s, _)| s >= pos),
                        None => true,
                    },
                    _ => false,
                };
                let op = &pattern.op;
                let inert = self.inert(op, may_rewind);
                if !reusable {
                    // (An empty match that does nothing is no match: the pattern's next match after it is searched
                    // for, as an iteration of its matches would)
                    let mut from = pos;
                    let result = loop {
                        if *searches >= MOST_SEARCHES {
                            return Ok((number, ops));
                        }
                        *searches += 1;
                        #[cfg(test)]
                        tests::SEARCHES.with(|n| n.set(n.get() + 1));
                        let result = self.search(set, *candidate, line, from);
                        match result.as_ref().and_then(|g| g[0]) {
                            Some((s, e)) if s == e && inert && !regex.search_start => match line[s..].chars().next() {
                                Some(c) => from = s + c.len_utf8(),
                                None => break None,
                            },
                            _ => break result,
                        }
                    };
                    found[i] = Some((pos, result));
                }
                let Some((_, Some(groups))) = &found[i] else { continue };
                let Some((start, end)) = groups[0] else { continue };
                if start == end && inert {
                    continue;
                }
                // (Past the line's newline, contexts are popped but none pushed: what's pushed there would begin the
                // next line's contexts at this one's end)
                if start == line.len() && line.ends_with('\n') && matches!(op, LinkedOp::Push(_) | LinkedOp::Branch { .. }) {
                    continue;
                }
                let best_start = best.as_ref().and_then(|(_, b)| b[0]).map_or(usize::MAX, |r| r.0);
                if start < best_start || (start == best_start && best_loops) {
                    best_loops = check_loop && end == pos && matches!(op, LinkedOp::Pop(_));
                    best = Some((i, groups.clone()));
                    if start == pos && !best_loops {
                        break;
                    }
                }
            }
            let Some((i, groups)) = best else { break };
            if best_loops {
                // (The pop would start the same matches over: the line steps on a char instead)
                match line[pos..].chars().next() {
                    Some(c) => {
                        pos += c.len_utf8();
                        continue;
                    }
                    None => break,
                }
            }
            let candidate = candidates[i];
            let (start, end) = groups[0].unwrap_or((pos, pos));
            let op = &set.pattern(candidate.pattern).op;
            if let LinkedOp::Fail(name) = op
                && may_rewind
                && let Some(b) = self.can_fail(name)
            {
                return Err(b);
            }
            let pushes = match op {
                LinkedOp::Push(targets) => targets.len(),
                LinkedOp::Branch { .. } => 1,
                _ => 0,
            };
            if pushes > 0 && self.stack.len() >= MOST_DEPTH {
                break;
            }
            pos = end;
            if matches!(op, LinkedOp::Branch { .. }) {
                if let Some(empty) = self.branch(set, candidate, line, number, &groups, &mut ops, 0) {
                    empty_push_at = Some(empty);
                }
                candidates = self.candidates(set);
                found = vec![None; candidates.len()];
                continue;
            }
            let changed = self.step(set, candidate, line, &groups, &mut ops, 0);
            if start == end && pushes > 0 {
                empty_push_at = Some((end, self.stack.len() + 1 - pushes));
            }
            if changed {
                candidates = self.candidates(set);
                found = vec![None; candidates.len()];
            }
        }
        Ok((number, ops))
    }

    /// Whether a match of `op` does nothing but scope it: an empty one is no match.
    fn inert(&self, op: &LinkedOp, may_rewind: bool) -> bool {
        match op {
            LinkedOp::None => true,
            LinkedOp::Fail(name) => !may_rewind || self.can_fail(name).is_none(),
            _ => false,
        }
    }

    /// Does a match, and keeps what's in force over the stack it leaves. Whether the patterns searched change.
    fn step(&mut self, set: &SyntaxSet, candidate: Candidate, line: &str, groups: &Groups, ops: &mut Vec<(usize, ScopeStackOp)>, alternative: usize) -> bool {
        // (A context a with_prototype's match pushes is under none of the with_prototypes below it; one that pushes
        // nothing changes nothing)
        let starts = self.proto_starts.len();
        if candidate.from_prototype {
            self.proto_starts.push(self.stack.len());
        }
        let changed = self.exec(set, candidate, line, groups, ops, alternative);
        while self.proto_starts.last().is_some_and(|at| *at >= self.stack.len()) {
            self.proto_starts.pop();
        }
        // (A branch point whose context is popped can't be failed to)
        let depth = self.stack.len();
        self.branches.retain(|b| b.depth <= depth);
        changed || self.proto_starts.len() != starts
    }

    /// The patterns searched with the stack as it is, in the order they're preferred.
    fn candidates(&self, set: &SyntaxSet) -> Vec<Candidate> {
        let plain = |pattern: u32, frame: usize| Candidate { pattern, frame, from_prototype: false, escape: false };
        // Embeds' escapes first, the outermost first
        let mut out: Vec<Candidate> = self.stack.iter().enumerate().filter_map(|(frame, f)| f.escape.map(|pattern| Candidate { escape: true, ..plain(pattern, frame) })).collect();
        let from = self.proto_starts.last().copied().unwrap_or(0);
        for (frame, f) in self.stack.iter().enumerate().skip(from) {
            for proto in &f.prototypes {
                out.extend(set.context(*proto).patterns.iter().map(|p| Candidate { from_prototype: true, ..plain(*p, frame) }));
            }
        }
        let top = self.stack.len() - 1;
        let context = set.context(self.stack[top].context);
        if let Some(proto) = context.prototype {
            out.extend(set.context(proto).patterns.iter().map(|p| plain(*p, top)));
        }
        out.extend(context.patterns.iter().map(|p| plain(*p, top)));
        out
    }

    fn search(&self, set: &SyntaxSet, candidate: Candidate, line: &str, pos: usize) -> Option<Groups> {
        let groups = self.stack[candidate.frame].groups.as_deref();
        let regex = set.pattern(candidate.pattern).regex.regex(set, groups.map(Vec::as_slice))?;
        let caps = regex.captures_at(line, pos).ok()??;
        Some(caps.iter().map(|m| m.map(|m| (m.start(), m.end()))).collect())
    }

    /// Does `candidate`'s match: its scopes and op (a branch's pushing its context `alternative`). Whether the stack
    /// changed.
    fn exec(&mut self, set: &SyntaxSet, candidate: Candidate, line: &str, groups: &Groups, ops: &mut Vec<(usize, ScopeStackOp)>, alternative: usize) -> bool {
        let (start, end) = groups[0].unwrap_or_default();
        let pattern = set.pattern(candidate.pattern);
        let mut changed = false;
        if candidate.escape {
            // Every context over the embed's holder is popped as the escape begins, then the holder, as a pop's match
            for f in (candidate.frame + 1..self.stack.len()).rev() {
                pop_all(set.context(self.stack[f].context), start, ops);
            }
            self.stack.truncate(candidate.frame + 1);
        }
        // (A pop with another action pops first, as the match begins: the match isn't in the popped contexts' scopes)
        let popping = pattern.pop_first.min(self.stack.len() - 1);
        for _ in 0..popping {
            if let Some(f) = self.stack.pop() {
                pop_all(set.context(f.context), start, ops);
            }
            changed = true;
        }
        let pushed;
        let none = LinkedOp::None;
        let op = match &pattern.op {
            LinkedOp::Branch { targets, .. } => {
                pushed = LinkedOp::Push(vec![targets[alternative.min(targets.len() - 1)]]);
                &pushed
            }
            LinkedOp::Fail(_) => &none,
            op => op,
        };
        let current = set.context(self.stack.last().expect("a context").context);
        let popped: Vec<&Context> = match op {
            LinkedOp::Pop(n) => self.stack.iter().rev().take((*n).min(self.stack.len() - 1)).map(|f| set.context(f.context)).collect(),
            _ => Vec::new(),
        };
        meta_ops(set, pattern.version, true, start, current, &popped, op, ops);
        for s in &pattern.scope {
            ops.push((start, ScopeStackOp::Push(*s)));
        }
        capture_ops(&pattern.captures, groups, ops);
        if !pattern.scope.is_empty() {
            ops.push((end, ScopeStackOp::Pop(pattern.scope.len())));
        }
        meta_ops(set, pattern.version, false, end, current, &popped, op, ops);
        changed
            | match op {
                LinkedOp::Pop(_) => {
                    let keep = self.stack.len() - popped.len();
                    self.stack.truncate(keep);
                    !popped.is_empty()
                }
                LinkedOp::Push(targets) | LinkedOp::Set(targets) => {
                    // (A set's context's with_prototypes stay in force over the first context it's set to)
                    let kept = if matches!(op, LinkedOp::Set(_)) { self.stack.pop().map(|f| f.prototypes) } else { None };
                    let last = targets.len() - 1;
                    for (k, target) in targets.iter().enumerate() {
                        let mut prototypes = if k == 0 { kept.clone().unwrap_or_default() } else { Vec::new() };
                        // (A rule's with_prototype is the last context's it pushes: the one it's said to push to)
                        if k == last {
                            prototypes.extend(pattern.with_prototype);
                        }
                        // (The first context an embed pushes holds it, and its escape)
                        let escape = if k == 0 { pattern.escape } else { None };
                        let wants_groups = set.context(*target).backrefs || prototypes.iter().any(|p| set.context(*p).backrefs) || escape.is_some_and(|e| set.pattern(e).regex.backrefs);
                        let matched = wants_groups.then(|| Arc::new(groups.iter().map(|g| g.map(|(a, b)| line[a..b].to_string())).collect::<Vec<_>>()));
                        self.stack.push(Frame { context: *target, prototypes, groups: matched, escape });
                    }
                    true
                }
                LinkedOp::None | LinkedOp::Branch { .. } | LinkedOp::Fail(_) => false,
            }
    }
}

/// Pops a context's meta scopes, and restores what it cleared.
fn pop_all(c: &Context, at: usize, ops: &mut Vec<(usize, ScopeStackOp)>) {
    let n = c.meta_content_scope.len() + c.meta_scope.len();
    if n > 0 {
        ops.push((at, ScopeStackOp::Pop(n)));
    }
    if c.clear_scopes.is_some() {
        ops.push((at, ScopeStackOp::Restore));
    }
}

/// The scopes of a match's groups: each group's pushed at its start and popped at its end, the longer of two
/// starting together outside the other, an empty group's left out.
fn capture_ops(captures: &[(usize, Vec<Scope>)], groups: &Groups, ops: &mut Vec<(usize, ScopeStackOp)>) {
    if captures.is_empty() {
        return;
    }
    let mut map: Vec<((usize, i64), ScopeStackOp)> = Vec::new();
    for (n, scopes) in captures {
        let Some(Some((a, b))) = groups.get(*n) else { continue };
        if a == b || scopes.is_empty() {
            continue;
        }
        for s in scopes {
            map.push(((*a, -((b - a) as i64)), ScopeStackOp::Push(*s)));
        }
        map.push(((*b, i64::MIN), ScopeStackOp::Pop(scopes.len())));
    }
    map.sort_by_key(|(k, _)| *k);
    ops.extend(map.into_iter().map(|((at, _), op)| (at, op)));
}

/// The meta scopes an op brings in or takes off, before its match (`initial`) or after it, as Sublime Text applies
/// them: a pop's match keeps the popped context's meta scope, not its content scope; a push's match has the pushed
/// contexts' meta scopes, their content scopes after it; a set's match has both contexts' meta scopes, and in a
/// version 1 syntax the set context's content scope too.
#[allow(clippy::too_many_arguments)]
fn meta_ops(set: &SyntaxSet, version: u32, initial: bool, at: usize, current: &Context, popped: &[&Context], op: &LinkedOp, ops: &mut Vec<(usize, ScopeStackOp)>) {
    match op {
        LinkedOp::None | LinkedOp::Branch { .. } | LinkedOp::Fail(_) => {}
        LinkedOp::Pop(_) => {
            let Some((top, deeper)) = popped.split_first() else { return };
            if initial {
                if !top.meta_content_scope.is_empty() {
                    ops.push((at, ScopeStackOp::Pop(top.meta_content_scope.len())));
                }
            } else {
                if !top.meta_scope.is_empty() {
                    ops.push((at, ScopeStackOp::Pop(top.meta_scope.len())));
                }
                if top.clear_scopes.is_some() {
                    ops.push((at, ScopeStackOp::Restore));
                }
                for c in deeper {
                    pop_all(c, at, ops);
                }
            }
        }
        LinkedOp::Set(targets) if version >= 2 && targets.iter().any(|t| set.context(*t).clear_scopes.is_some()) => {
            // (Version 2: a set to a context clearing scopes takes the replaced context off before the match, so the
            // clearing reaches the scopes under it, the match's own included)
            if initial {
                let n = current.meta_content_scope.len() + current.meta_scope.len();
                if n > 0 {
                    ops.push((at, ScopeStackOp::Pop(n)));
                }
                if current.clear_scopes.is_some() {
                    ops.push((at, ScopeStackOp::Restore));
                }
                for t in targets {
                    let c = set.context(*t);
                    if let Some(amount) = c.clear_scopes {
                        ops.push((at, ScopeStackOp::Clear(amount)));
                    }
                    for s in &c.meta_scope {
                        ops.push((at, ScopeStackOp::Push(*s)));
                    }
                }
            } else if targets.iter().any(|t| !set.context(*t).meta_content_scope.is_empty()) {
                // The meta scopes come off so the content scopes go on in order, the clearing kept
                let n: usize = targets.iter().map(|t| set.context(*t).meta_scope.len()).sum();
                if n > 0 {
                    ops.push((at, ScopeStackOp::Pop(n)));
                }
                for t in targets {
                    for s in set.context(*t).meta_scope.iter().chain(&set.context(*t).meta_content_scope) {
                        ops.push((at, ScopeStackOp::Push(*s)));
                    }
                }
            }
        }
        LinkedOp::Push(targets) | LinkedOp::Set(targets) => {
            let is_set = matches!(op, LinkedOp::Set(_));
            // (In a version 2 syntax, a set's match isn't in the content scope of the context it replaces)
            let content_off = is_set && version >= 2 && !current.meta_content_scope.is_empty();
            if initial {
                if content_off {
                    ops.push((at, ScopeStackOp::Pop(current.meta_content_scope.len())));
                }
                for t in targets {
                    let c = set.context(*t);
                    if !is_set && let Some(amount) = c.clear_scopes {
                        ops.push((at, ScopeStackOp::Clear(amount)));
                    }
                    for s in &c.meta_scope {
                        ops.push((at, ScopeStackOp::Push(*s)));
                    }
                }
            } else {
                let repush = (is_set && (!current.meta_scope.is_empty() || !current.meta_content_scope.is_empty() || current.clear_scopes.is_some()))
                    || targets.iter().any(|t| {
                        let c = set.context(*t);
                        !c.meta_content_scope.is_empty() || (c.clear_scopes.is_some() && is_set)
                    });
                if repush {
                    // The meta scopes pushed before the match come off (and a set's context's own), so the content
                    // scopes go on in order; what the set's context cleared comes back once its own scopes are off
                    let mut n: usize = targets.iter().map(|t| set.context(*t).meta_scope.len()).sum();
                    if is_set {
                        n += current.meta_scope.len();
                        if !content_off {
                            n += current.meta_content_scope.len();
                        }
                    }
                    if n > 0 {
                        ops.push((at, ScopeStackOp::Pop(n)));
                    }
                    if is_set && current.clear_scopes.is_some() {
                        ops.push((at, ScopeStackOp::Restore));
                    }
                    for t in targets {
                        let c = set.context(*t);
                        if is_set && let Some(amount) = c.clear_scopes {
                            ops.push((at, ScopeStackOp::Clear(amount)));
                        }
                        for s in c.meta_scope.iter().chain(&c.meta_content_scope) {
                            ops.push((at, ScopeStackOp::Push(*s)));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
