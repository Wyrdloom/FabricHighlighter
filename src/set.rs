//! Syntaxes linked into one set: every context a rule goes to or includes found by its id, includes written out into
//! each context's patterns, `embed` made a push of a context holding the embed scope and its escape under the embedded
//! context, and each pattern's regex compiled the first time it's searched with.

use crate::definition::{ContextDef, ContextRef, Item, Merge, Op, SyntaxDefinition, substitute};
use crate::scope::{ClearAmount, Scope, Scopes};
use fabric_regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

/// A context in a [`SyntaxSet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextId(pub(crate) u32);

/// One syntax of a set: what it's called and found by, and the context it starts in.
#[derive(Debug)]
pub struct SyntaxInfo {
    pub name: String,
    /// Its top scope's name (`source.rust`).
    pub scope: String,
    pub file_extensions: Vec<String>,
    pub first_line_match: Option<String>,
    pub hidden: bool,
    pub file_name: String,
    pub(crate) top: Scope,
    pub(crate) main: ContextId,
    first_line: OnceLock<Option<Regex>>,
}

#[derive(Debug, Default)]
pub(crate) struct Context {
    pub meta_scope: Vec<Scope>,
    pub meta_content_scope: Vec<Scope>,
    pub clear_scopes: Option<ClearAmount>,
    /// The prototype searched before its own patterns (none when it doesn't include it, or is part of it).
    pub prototype: Option<ContextId>,
    /// Its patterns, includes written out, by id.
    pub patterns: Vec<u32>,
    /// One of its patterns names groups of the match that pushed it (`\1`).
    pub backrefs: bool,
}

#[derive(Debug)]
pub(crate) struct Pattern {
    pub regex: PatternRegex,
    pub scope: Vec<Scope>,
    pub captures: Vec<(usize, Vec<Scope>)>,
    pub op: LinkedOp,
    pub with_prototype: Option<ContextId>,
    /// Contexts popped before its push, set or branch is done.
    pub pop_first: usize,
    /// Its syntax's version (1 or 2).
    pub version: u32,
    /// An embed's escape (a pattern popping one context): searched before anything over the context holding the
    /// embed scope, it pops that and everything over it.
    pub escape: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkedOp {
    None,
    Push(Vec<ContextId>),
    Set(Vec<ContextId>),
    Pop(usize),
    /// A push of one of its contexts, the first until a `fail` naming it rewinds to try the next.
    Branch { name: String, targets: Vec<ContextId> },
    Fail(String),
}

/// A pattern's regex as written, compiled when first searched with. One naming the groups of the match that pushed
/// its context (`\1`) is compiled for each match, with what they matched written in.
#[derive(Debug)]
pub(crate) struct PatternRegex {
    pub source: String,
    pub backrefs: bool,
    /// It holds `\G`, which matches where each search starts: what one search found says nothing of the next.
    pub search_start: bool,
    compiled: OnceLock<Option<Arc<Regex>>>,
}

/// The most regexes with groups written in kept compiled.
const MOST_KEPT: usize = 512;

impl PatternRegex {
    /// A regex as a set kept it (in [`SyntaxSet::to_bytes`]).
    pub(crate) fn kept(source: String, backrefs: bool, search_start: bool) -> PatternRegex {
        PatternRegex { source, backrefs, search_start, compiled: OnceLock::new() }
    }

    /// A rule's regex: `pops` says whether it's a pop's (or an escape's), the only rules whose `\1` names the match
    /// that pushed the context, as Sublime Text reads them; in any other, `\1` is the regex's own group.
    fn new(source: String, pops: bool) -> PatternRegex {
        let backrefs = pops && has_backrefs(&source);
        let search_start = source.contains("\\G");
        PatternRegex { source, backrefs, search_start, compiled: OnceLock::new() }
    }

    /// Its regex (None when it can't be read), with `groups` written in for its backreferences.
    pub fn regex(&self, set: &SyntaxSet, groups: Option<&[Option<String>]>) -> Option<Arc<Regex>> {
        if !self.backrefs {
            return self.compiled.get_or_init(|| Regex::oniguruma(&self.source).ok().map(Arc::new)).clone();
        }
        let source = with_groups(&self.source, groups.unwrap_or_default());
        let mut kept = set.with_groups.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(regex) = kept.get(&source) {
            return regex.clone();
        }
        if kept.len() >= MOST_KEPT {
            kept.clear();
        }
        let regex = Regex::oniguruma(&source).ok().map(Arc::new);
        kept.insert(source, regex.clone());
        regex
    }

    /// Why it can't be read, if it can't (with its groups left empty).
    pub fn error(&self) -> Option<String> {
        let source = if self.backrefs { with_groups(&self.source, &[]) } else { self.source.clone() };
        Regex::oniguruma(&source).err().map(|e| format!("{}: {e}", self.source))
    }
}

/// Whether `source` names a group by number outside a class (`\1`): Sublime's backreference to the match that pushed
/// the context it's in.
fn has_backrefs(source: &str) -> bool {
    !backref_places(source).is_empty()
}

/// Where `\1`..`\9` are in `source` (outside classes), with their numbers.
fn backref_places(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut class = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                if class == 0 && bytes[i + 1].is_ascii_digit() && bytes[i + 1] != b'0' {
                    out.push((i, (bytes[i + 1] - b'0') as usize));
                }
                i += 2;
                continue;
            }
            b'[' => class += 1,
            b']' if class > 0 => class -= 1,
            _ => {}
        }
        i += 1;
    }
    out
}

/// `source` with each `\N` replaced by what group N matched, as text to match.
fn with_groups(source: &str, groups: &[Option<String>]) -> String {
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for (i, n) in backref_places(source) {
        out.push_str(&source[at..i]);
        let text = groups.get(n).and_then(Option::as_deref).unwrap_or_default();
        out.push_str(&quote(text));
        at = i + 2;
    }
    out.push_str(&source[at..]);
    out
}

/// The groups of `regex` that aren't inside a lookahead or lookbehind (group 0, the match, among them), numbered as
/// they open.
fn consuming_groups(regex: &str) -> Vec<usize> {
    let bytes = regex.as_bytes();
    let mut out = vec![0];
    let mut number = 0;
    // (Whether each open group is inside a lookaround)
    let mut stack: Vec<bool> = Vec::new();
    let mut inside = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'[' => {
                // (A class to its end, `]` first in it being itself)
                i += 1;
                if bytes.get(i) == Some(&b'^') {
                    i += 1;
                }
                if bytes.get(i) == Some(&b']') {
                    i += 1;
                }
                let mut depth = 0;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 1,
                        b'[' => depth += 1,
                        b']' if depth == 0 => break,
                        b']' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            b'(' => {
                stack.push(inside);
                let rest = &bytes[i + 1..];
                if rest.first() != Some(&b'?') {
                    number += 1;
                    if !inside {
                        out.push(number);
                    }
                } else if rest.get(1).is_some_and(|c| *c == b'=' || *c == b'!') || (rest.get(1) == Some(&b'<') && rest.get(2).is_some_and(|c| *c == b'=' || *c == b'!')) {
                    inside = true;
                } else if (rest.get(1) == Some(&b'<') || rest.get(1) == Some(&b'\'') || (rest.get(1) == Some(&b'P') && rest.get(2) == Some(&b'<'))) && !inside {
                    number += 1;
                    out.push(number);
                } else if rest.get(1) == Some(&b'<') || rest.get(1) == Some(&b'\'') || rest.get(1) == Some(&b'P') {
                    number += 1;
                }
            }
            b')' => inside = stack.pop().unwrap_or(false),
            _ => {}
        }
        i += 1;
    }
    out
}

/// `text` as a pattern matching it exactly, in Oniguruma's syntax.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#-/ ".contains(c) {
            out.push('\\');
        } else if c == '\n' {
            out.push_str("\\n");
            continue;
        } else if c == '\t' {
            out.push_str("\\t");
            continue;
        }
        out.push(c);
    }
    out
}

/// Linked syntaxes, ready to highlight with ([`crate::ParseState`]).
#[derive(Debug)]
pub struct SyntaxSet {
    syntaxes: Vec<SyntaxInfo>,
    pub(crate) contexts: Vec<Context>,
    pub(crate) patterns: Vec<Pattern>,
    scopes: Scopes,
    with_groups: Mutex<HashMap<String, Option<Arc<Regex>>>>,
}

/// The name of the syntax every set has, for text of no other.
pub const PLAIN_TEXT: &str = "Plain Text";

struct Linker<'a> {
    defs: &'a [SyntaxDefinition],
    /// Each syntax's variables, with those they name written in.
    variables: Vec<BTreeMap<String, String>>,
    scopes: Scopes,
    ids: HashMap<(usize, String), ContextId>,
    contexts: Vec<Context>,
    patterns: Vec<Pattern>,
    /// Each context's items as linked, before includes are written out.
    raw: Vec<Vec<Raw>>,
    /// The syntax each context is in (by its place in `defs`).
    owner: Vec<usize>,
    /// Each syntax's main context.
    mains: Vec<ContextId>,
    /// Mains without their syntax's scope, for version 2 embeds naming an embed scope, with the main each is of.
    bare_mains: Vec<(ContextId, ContextId)>,
    warnings: Vec<String>,
}

enum Raw {
    Pattern(u32),
    Include { target: ContextId, apply_prototype: bool },
}

impl Linker<'_> {
    fn syntax_named(&self, by: &ContextRef) -> Option<usize> {
        match by {
            ContextRef::Named(_) => None,
            ContextRef::ByScope { scope, .. } => self.defs.iter().position(|d| d.scope == *scope),
            ContextRef::File { name, .. } => self.defs.iter().position(|d| d.file_name == *name).or_else(|| self.defs.iter().position(|d| d.name == *name)),
        }
    }

    /// The context `r`, written in syntax `d`, refers to.
    fn resolve(&mut self, d: usize, r: &ContextRef) -> Option<ContextId> {
        let (syntax, name) = match r {
            // (The main context of the syntax being highlighted: this one's, when it's highlighted on its own)
            ContextRef::Named(name) if name == "$top_level_main" || name == "$base" => (Some(d), "main"),
            ContextRef::Named(name) => (Some(d), name.as_str()),
            ContextRef::ByScope { context, .. } | ContextRef::File { context, .. } => (self.syntax_named(r), context.as_deref().unwrap_or("main")),
        };
        let found = syntax.and_then(|s| self.ids.get(&(s, name.to_string())).copied());
        if found.is_none() {
            self.warnings.push(format!("{}: no context {r:?}", self.defs[d].file_name));
        }
        found
    }

    fn scopes(&self, text: &str) -> Vec<Scope> {
        self.scopes.intern_all(text)
    }

    /// A rule's captures' scopes, leaving out groups inside a lookaround of `regex`, which Sublime Text never scopes
    /// (they can lie outside the match).
    fn captures(&self, list: &[(usize, String)], regex: &str) -> Vec<(usize, Vec<Scope>)> {
        let consuming = consuming_groups(regex);
        list.iter().filter(|(n, _)| consuming.contains(n)).map(|(n, s)| (*n, self.scopes(s))).collect()
    }

    /// A context made in syntax `d` (not one its file names), with `raw` items.
    fn context_of(&mut self, d: usize, context: Context, raw: Vec<Raw>) -> ContextId {
        let id = ContextId(self.contexts.len() as u32);
        self.contexts.push(context);
        self.raw.push(raw);
        self.owner.push(d);
        id
    }

    fn link_context(&mut self, d: usize, def: &ContextDef) -> Vec<Raw> {
        let mut raw = Vec::new();
        for item in &def.items {
            match item {
                Item::Include { target, apply_prototype } => {
                    if let Some(target) = self.resolve(d, target) {
                        raw.push(Raw::Include { target, apply_prototype: *apply_prototype });
                    }
                }
                Item::Rule(rule) => {
                    let mut embed_escape = None;
                    let regex = substitute(&rule.regex, &self.variables[d]);
                    let version = self.defs[d].version;
                    let op = match &rule.op {
                        Op::None => LinkedOp::None,
                        Op::Pop(n) => LinkedOp::Pop(*n),
                        Op::Fail(name) => LinkedOp::Fail(name.clone()),
                        Op::Branch { name, targets } => {
                            let ids: Vec<ContextId> = targets.iter().filter_map(|t| self.resolve(d, t)).collect();
                            if ids.is_empty() { LinkedOp::None } else { LinkedOp::Branch { name: name.clone(), targets: ids } }
                        }
                        Op::Push(targets) | Op::Set(targets) => {
                            let ids: Vec<ContextId> = targets.iter().filter_map(|t| self.resolve(d, t)).collect();
                            match (&rule.op, ids.is_empty()) {
                                (_, true) => LinkedOp::None,
                                (Op::Push(_), _) => LinkedOp::Push(ids),
                                _ => LinkedOp::Set(ids),
                            }
                        }
                        Op::Embed { target, escape: until, embed_scope, escape_captures } => match self.resolve(d, target) {
                            None => LinkedOp::None,
                            Some(target_id) => {
                                // (In a version 2 syntax, an embed scope takes the place of the embedded syntax's)
                                let target_id = if version >= 2 && !embed_scope.is_empty() { self.bare_main(target_id) } else { target_id };
                                // An embed is a push of a context holding the embed scope, then the embedded context;
                                // its escape, searched before anything over the holder, pops all of it, as Sublime
                                // Text's escape does
                                let escape = self.patterns.len() as u32;
                                let until = substitute(until, &self.variables[d]);
                                let captures = self.captures(escape_captures, &until);
                                self.patterns.push(Pattern { regex: PatternRegex::new(until, true), scope: Vec::new(), captures, op: LinkedOp::Pop(1), with_prototype: None, pop_first: 0, version, escape: None });
                                let holder = self.context_of(d, Context { meta_content_scope: self.scopes(embed_scope), ..Context::default() }, Vec::new());
                                embed_escape = Some(escape);
                                LinkedOp::Push(vec![holder, target_id])
                            }
                        },
                    };
                    let with_prototype = rule.with_prototype.as_ref().and_then(|w| self.resolve(d, w));
                    let id = self.patterns.len() as u32;
                    let pops = matches!(op, LinkedOp::Pop(_));
                    let captures = self.captures(&rule.captures, &regex);
                    self.patterns.push(Pattern { regex: PatternRegex::new(regex, pops), scope: self.scopes(&rule.scope), captures, op, with_prototype, pop_first: rule.pop_first, version, escape: embed_escape });
                    raw.push(Raw::Pattern(id));
                }
            }
        }
        raw
    }

    /// `main` without its syntax's scope, when it's a syntax's main; any other context as it is.
    fn bare_main(&mut self, main: ContextId) -> ContextId {
        let Some(d) = self.mains.iter().position(|m| *m == main) else { return main };
        if let Some(&(bare, _)) = self.bare_mains.iter().find(|(_, m)| *m == main) {
            return bare;
        }
        let m = &self.contexts[main.0 as usize];
        let context = Context { meta_scope: m.meta_scope.clone(), meta_content_scope: m.meta_content_scope.iter().skip(1).copied().collect(), clear_scopes: m.clear_scopes, ..Context::default() };
        let bare = self.context_of(d, context, vec![Raw::Include { target: main, apply_prototype: false }]);
        self.bare_mains.push((bare, main));
        bare
    }

    /// The contexts the prototype `proto` reaches in its own syntax, by include, push or set: none of them has the
    /// prototype (a context it pushes would otherwise match the prototype again before its own patterns, without end).
    fn reached_from(&self, proto: ContextId) -> BTreeSet<ContextId> {
        let syntax = self.owner[proto.0 as usize];
        let mut seen = BTreeSet::new();
        let mut todo = vec![proto];
        while let Some(c) = todo.pop() {
            if self.owner[c.0 as usize] != syntax || !seen.insert(c) {
                continue;
            }
            for item in &self.raw[c.0 as usize] {
                match item {
                    Raw::Include { target, .. } => todo.push(*target),
                    Raw::Pattern(p) => {
                        let pattern = &self.patterns[*p as usize];
                        if let LinkedOp::Push(targets) | LinkedOp::Set(targets) | LinkedOp::Branch { targets, .. } = &pattern.op {
                            todo.extend(targets.iter().copied());
                        }
                        todo.extend(pattern.with_prototype);
                    }
                }
            }
        }
        seen
    }

    /// Context `c`'s patterns with its includes written out, each once.
    fn flatten(&self, c: ContextId, seen: &mut BTreeSet<ContextId>, out: &mut Vec<u32>) {
        if !seen.insert(c) {
            return;
        }
        for item in &self.raw[c.0 as usize] {
            match item {
                Raw::Pattern(p) => out.push(*p),
                Raw::Include { target, apply_prototype } => {
                    if *apply_prototype && let Some(proto) = self.contexts[target.0 as usize].prototype {
                        self.flatten(proto, seen, out);
                    }
                    self.flatten(*target, seen, out);
                }
            }
        }
    }
}

/// `defs` with each extending others made whole: the variables and contexts of those it extends (and of those they
/// extend) under its own, its contexts in place of theirs of the same name, or its rules before or after theirs when
/// it says to prepend or append. Contexts the extended syntaxes' rules name are then this one's, as in Sublime Text.
fn extended(defs: Vec<SyntaxDefinition>, warnings: &mut Vec<String>) -> Vec<SyntaxDefinition> {
    fn whole(i: usize, defs: &[SyntaxDefinition], done: &mut Vec<Option<SyntaxDefinition>>, depth: usize, warnings: &mut Vec<String>) -> SyntaxDefinition {
        if let Some(def) = &done[i] {
            return def.clone();
        }
        let def = &defs[i];
        let mut out = def.clone();
        if !def.extends.is_empty() {
            let mut variables = BTreeMap::new();
            let mut contexts = BTreeMap::new();
            for parent in &def.extends {
                match defs.iter().position(|d| d.file_name == *parent) {
                    Some(p) if p != i && depth < 16 => {
                        let parent = whole(p, defs, done, depth + 1, warnings);
                        variables.extend(parent.variables);
                        contexts.extend(parent.contexts);
                    }
                    _ => warnings.push(format!("{}: it extends {parent}, which isn't in the set", def.file_name)),
                }
            }
            variables.extend(def.variables.clone());
            for (name, context) in &def.contexts {
                let joined = match (context.merge, contexts.get(name)) {
                    (Merge::Prepend | Merge::Append, Some(theirs)) => joined(theirs, context),
                    _ => context.clone(),
                };
                contexts.insert(name.clone(), joined);
            }
            out.variables = variables;
            out.contexts = contexts;
        }
        done[i] = Some(out.clone());
        out
    }
    let mut done = vec![None; defs.len()];
    (0..defs.len()).map(|i| whole(i, &defs, &mut done, 0, warnings)).collect()
}

/// A context prepended or appended to the one it extends: its rules before or after those, its settings over those.
fn joined(theirs: &ContextDef, ours: &ContextDef) -> ContextDef {
    let mut out = theirs.clone();
    if !ours.meta_scope.is_empty() {
        out.meta_scope = ours.meta_scope.clone();
    }
    if !ours.meta_content_scope.is_empty() {
        out.meta_content_scope = ours.meta_content_scope.clone();
    }
    if ours.clear_scopes.is_some() {
        out.clear_scopes = ours.clear_scopes;
    }
    out.meta_include_prototype &= ours.meta_include_prototype;
    out.items = match ours.merge {
        Merge::Prepend => ours.items.iter().chain(&theirs.items).cloned().collect(),
        _ => theirs.items.iter().chain(&ours.items).cloned().collect(),
    };
    out.merge = Merge::Replace;
    out
}

impl SyntaxInfo {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(name: String, scope: String, file_extensions: Vec<String>, first_line_match: Option<String>, hidden: bool, file_name: String, top: Scope, main: ContextId) -> SyntaxInfo {
        SyntaxInfo { name, scope, file_extensions, first_line_match, hidden, file_name, top, main, first_line: OnceLock::new() }
    }
}

impl SyntaxSet {
    pub(crate) fn from_parts(syntaxes: Vec<SyntaxInfo>, contexts: Vec<Context>, patterns: Vec<Pattern>, scopes: Scopes) -> SyntaxSet {
        SyntaxSet { syntaxes, contexts, patterns, scopes, with_groups: Mutex::new(HashMap::new()) }
    }

    /// Links `defs` into a set (with Plain Text, when none of them is it), and what couldn't be found: contexts
    /// named that no syntax has, left out.
    pub fn link(defs: Vec<SyntaxDefinition>) -> (SyntaxSet, Vec<String>) {
        let mut warnings = Vec::new();
        let mut defs = extended(defs, &mut warnings);
        defs.retain(|d| {
            let whole = d.contexts.contains_key("main");
            if !whole {
                warnings.push(format!("{}: it has no main context, nor does a syntax it extends", d.file_name));
            }
            whole
        });
        if !defs.iter().any(|d| d.name == PLAIN_TEXT) {
            let mut contexts = BTreeMap::new();
            contexts.insert(String::from("main"), ContextDef { meta_include_prototype: true, ..ContextDef::default() });
            defs.push(SyntaxDefinition { name: PLAIN_TEXT.into(), scope: "text.plain".into(), file_extensions: vec!["txt".into()], file_name: "Plain text".into(), version: 1, contexts, ..SyntaxDefinition::default() });
        }
        let variables = defs.iter().map(SyntaxDefinition::resolved_variables).collect();
        let mut linker = Linker { defs: &defs, variables, scopes: Scopes::default(), ids: HashMap::new(), contexts: Vec::new(), patterns: Vec::new(), raw: Vec::new(), owner: Vec::new(), mains: Vec::new(), bare_mains: Vec::new(), warnings };
        for (d, def) in defs.iter().enumerate() {
            for (name, context) in &def.contexts {
                let id = ContextId(linker.contexts.len() as u32);
                linker.ids.insert((d, name.clone()), id);
                linker.contexts.push(Context { meta_scope: linker.scopes(&context.meta_scope), meta_content_scope: linker.scopes(&context.meta_content_scope), clear_scopes: context.clear_scopes, ..Context::default() });
                linker.raw.push(Vec::new());
                linker.owner.push(d);
            }
        }
        // Each syntax starts in a context of its own, as Sublime Text's top level does: holding the syntax's scope, it
        // pushes an outer main (main's settings, its rules included) whenever nothing's over it, so main popped at
        // the top is pushed again at once, and main set over leaves the syntax's scope. Main itself gets the
        // syntax's scope first in its content scope, so a push of it from another syntax brings that scope.
        let mut starts: Vec<(ContextId, ContextId, ContextId)> = Vec::new();
        for (d, def) in defs.iter().enumerate() {
            let main = linker.ids[&(d, String::from("main"))];
            let top = linker.scopes.intern(&def.scope);
            let outer = ContextId(linker.contexts.len() as u32);
            let m = &linker.contexts[main.0 as usize];
            let outer_context = Context { meta_scope: m.meta_scope.clone(), meta_content_scope: m.meta_content_scope.clone(), clear_scopes: m.clear_scopes, ..Context::default() };
            linker.contexts.push(outer_context);
            linker.raw.push(vec![Raw::Include { target: main, apply_prototype: false }]);
            linker.owner.push(d);
            let start = ContextId(linker.contexts.len() as u32);
            let push = linker.patterns.len() as u32;
            linker.patterns.push(Pattern { regex: PatternRegex::new(String::new(), false), scope: Vec::new(), captures: Vec::new(), op: LinkedOp::Push(vec![outer]), with_prototype: None, pop_first: 0, version: def.version, escape: None });
            linker.contexts.push(Context { meta_content_scope: vec![top], ..Context::default() });
            linker.raw.push(vec![Raw::Pattern(push)]);
            linker.owner.push(d);
            linker.contexts[main.0 as usize].meta_content_scope.insert(0, top);
            linker.mains.push(main);
            starts.push((main, outer, start));
        }
        for (d, def) in defs.iter().enumerate() {
            for (name, context) in &def.contexts {
                let raw = linker.link_context(d, context);
                let id = linker.ids[&(d, name.clone())];
                linker.raw[id.0 as usize] = raw;
            }
        }
        // Each syntax's prototype, in its contexts that include it but not those the prototype is made of
        for (d, def) in defs.iter().enumerate() {
            let Some(&proto) = linker.ids.get(&(d, String::from("prototype"))) else { continue };
            let in_proto = linker.reached_from(proto);
            for (name, context) in &def.contexts {
                let id = linker.ids[&(d, name.clone())];
                if context.meta_include_prototype && !in_proto.contains(&id) {
                    linker.contexts[id.0 as usize].prototype = Some(proto);
                }
            }
        }
        // (The outer main, and a main without its scope, have the prototype main has)
        let copies: Vec<(ContextId, ContextId)> = starts.iter().map(|&(main, outer, _)| (outer, main)).chain(linker.bare_mains.iter().copied()).collect();
        for (copy, main) in copies {
            linker.contexts[copy.0 as usize].prototype = linker.contexts[main.0 as usize].prototype;
        }
        for c in 0..linker.contexts.len() {
            let mut patterns = Vec::new();
            linker.flatten(ContextId(c as u32), &mut BTreeSet::new(), &mut patterns);
            linker.contexts[c].backrefs = patterns.iter().any(|p| linker.patterns[*p as usize].regex.backrefs);
            linker.contexts[c].patterns = patterns;
        }
        let syntaxes = defs
            .iter()
            .enumerate()
            .map(|(d, def)| SyntaxInfo {
                name: def.name.clone(),
                scope: def.scope.clone(),
                file_extensions: def.file_extensions.clone(),
                first_line_match: def.first_line_match.as_ref().map(|m| substitute(m, &linker.variables[d])),
                hidden: def.hidden,
                file_name: def.file_name.clone(),
                top: linker.scopes.intern(&def.scope),
                main: starts[d].2,
                first_line: OnceLock::new(),
            })
            .collect();
        let Linker { contexts, patterns, scopes, warnings, .. } = linker;
        (SyntaxSet { syntaxes, contexts, patterns, scopes, with_groups: Mutex::new(HashMap::new()) }, warnings)
    }

    pub fn scopes(&self) -> &Scopes {
        &self.scopes
    }

    pub fn syntaxes(&self) -> &[SyntaxInfo] {
        &self.syntaxes
    }

    pub fn find_by_name(&self, name: &str) -> Option<&SyntaxInfo> {
        self.syntaxes.iter().find(|s| s.name == name)
    }

    pub fn find_by_scope(&self, scope: &str) -> Option<&SyntaxInfo> {
        self.syntaxes.iter().find(|s| s.scope == scope)
    }

    /// The syntax listing `extension` (or a whole file name, `Makefile`), case not minded.
    pub fn find_by_extension(&self, extension: &str) -> Option<&SyntaxInfo> {
        self.syntaxes.iter().find(|s| s.file_extensions.iter().any(|e| e.eq_ignore_ascii_case(extension)))
    }

    /// The syntax whose `first_line_match` matches `line` (`#!/usr/bin/env node`).
    pub fn find_by_first_line(&self, line: &str) -> Option<&SyntaxInfo> {
        self.syntaxes.iter().find(|s| {
            let regex = s.first_line.get_or_init(|| s.first_line_match.as_deref().and_then(|m| Regex::oniguruma(m).ok()));
            regex.as_ref().is_some_and(|r| r.is_match(line).unwrap_or(false))
        })
    }

    pub fn plain_text(&self) -> &SyntaxInfo {
        self.find_by_name(PLAIN_TEXT).unwrap_or(&self.syntaxes[0])
    }

    pub(crate) fn context(&self, id: ContextId) -> &Context {
        &self.contexts[id.0 as usize]
    }

    pub(crate) fn pattern(&self, id: u32) -> &Pattern {
        &self.patterns[id as usize]
    }

    /// Each regex the set's syntaxes hold that can't be read, with why.
    pub fn regex_errors(&self) -> Vec<String> {
        let mut out: Vec<String> = self.patterns.iter().map(|p| &p.regex).filter_map(PatternRegex::error).collect();
        out.sort();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backreferences_are_found_outside_classes_and_written_in_quoted() {
        assert!(has_backrefs(r"^\1$"));
        assert!(!has_backrefs(r"[\1]x\\1"), "in a class, or an escaped backslash");
        assert_eq!(with_groups(r"^\1\b", &[None, Some(String::from("E.O+F"))]), r"^E\.O\+F\b");
        assert_eq!(with_groups(r"\2", &[]), "");
    }

    /// Groups inside lookarounds aren't scoped (C++'s `(?=(<.*>)?\s*(::))`, 2026-12-12: scoped past the match).
    #[test]
    fn groups_inside_lookarounds_are_left_out_of_captures() {
        assert_eq!(consuming_groups(r"(a)(?=(b)(c))(d)"), vec![0, 1, 4]);
        assert_eq!(consuming_groups(r"(?<!(x))[(](?<n>y)(?:z)"), vec![0, 2]);
        assert_eq!(consuming_groups(r"\((a)[)(]"), vec![0, 1]);
    }

    #[test]
    fn syntaxes_are_found_by_name_extension_and_first_line_and_plain_text_is_always_there() {
        let def = SyntaxDefinition::from_yaml("name: Shell\nscope: source.shell\nfile_extensions: [sh]\nfirst_line_match: '^#!.*\\bbash'\ncontexts:\n  main: []\n", "Shell").unwrap();
        let (set, warnings) = SyntaxSet::link(vec![def]);
        assert!(warnings.is_empty());
        assert_eq!(set.find_by_extension("SH").map(|s| s.name.as_str()), Some("Shell"));
        assert_eq!(set.find_by_first_line("#!/usr/bin/env bash").map(|s| s.scope.as_str()), Some("source.shell"));
        assert!(set.find_by_first_line("#!/usr/bin/env node").is_none());
        assert_eq!(set.plain_text().name, PLAIN_TEXT);
        assert_eq!(set.find_by_scope("text.plain").map(|s| s.name.as_str()), Some(PLAIN_TEXT));
    }
}
