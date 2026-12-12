//! Scopes sorted into the few classes a code editor colors (FabricUI's code classes), and the names a syntax gives
//! what a file defines (`entity.name.function`) sorted into kinds of symbol, for Go to Symbol where no language server
//! is.

use crate::scope::{Scope, ScopeStack, ScopeStackOp, Scopes};
use std::collections::HashMap;

/// The classes a scope can be sorted into; any other is plain text ("").
pub const CLASSES: [&str; 13] = ["comment", "string", "keyword", "number", "function", "type", "constant", "variable", "operator", "tag", "attr", "punct", "heading"];

/// The class of one scope, from the start of its name: particular names before the general ones they start with.
pub fn class_of(scope: &str) -> &'static str {
    const RULES: &[(&str, &str)] = &[
        ("comment", "comment"),
        ("string", "string"),
        ("constant.numeric", "number"),
        ("constant.character.escape", "string"),
        ("constant", "constant"),
        ("keyword.operator", "operator"),
        ("keyword", "keyword"),
        ("storage.type", "type"),
        ("storage", "keyword"),
        ("entity.name.function", "function"),
        ("support.function", "function"),
        ("variable.function", "function"),
        ("entity.name.tag", "tag"),
        ("entity.other.attribute-name", "attr"),
        ("entity.name", "type"),
        ("entity.other.inherited-class", "type"),
        ("support.type", "type"),
        ("support.class", "type"),
        ("variable.language", "constant"),
        ("variable", "variable"),
        ("markup.heading", "heading"),
        ("punctuation", "punct"),
    ];
    RULES.iter().find(|(prefix, _)| starts(scope, prefix)).map_or("", |(_, class)| class)
}

/// The kind of symbol a scope names, for scopes naming what's defined (`entity.name.*`).
pub fn symbol_kind(scope: &str) -> Option<&'static str> {
    const KINDS: &[(&str, &str)] = &[
        ("function", "function"),
        ("method", "method"),
        ("class", "class"),
        ("struct", "struct"),
        ("enum", "enum"),
        ("trait", "interface"),
        ("interface", "interface"),
        ("type", "class"),
        ("impl", "class"),
        ("namespace", "namespace"),
        ("module", "module"),
        ("section", "string"),
    ];
    let rest = scope.strip_prefix("entity.name.")?;
    KINDS.iter().find(|(prefix, _)| starts(rest, prefix)).map(|(_, kind)| *kind)
}

/// Whether `scope` is `prefix` or begins with it and a dot.
fn starts(scope: &str, prefix: &str) -> bool {
    scope.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Sorts stacks of scopes into classes and symbol kinds, keeping what each scope was sorted into.
#[derive(Debug, Default)]
pub struct Classifier {
    classes: HashMap<Scope, &'static str>,
    kinds: HashMap<Scope, Option<&'static str>>,
}

impl Classifier {
    /// The class of text under `stack` (innermost last): a comment's everything in it; a string's its own and its
    /// punctuation's, while what it interpolates keeps its own class; otherwise the innermost scope with a class.
    pub fn class(&mut self, stack: &[Scope], scopes: &Scopes) -> &'static str {
        let mut top = "";
        for scope in stack.iter().rev() {
            let class = *self.classes.entry(*scope).or_insert_with(|| class_of(&scopes.name(*scope)));
            if class == "comment" {
                return class;
            }
            if class == "string" {
                return if top.is_empty() || top == "punct" { class } else { top };
            }
            if top.is_empty() {
                top = class;
            }
        }
        top
    }

    /// The kind of symbol text under `stack` names, from its innermost scope naming one.
    pub fn symbol(&mut self, stack: &[Scope], scopes: &Scopes) -> Option<&'static str> {
        stack.iter().rev().find_map(|scope| *self.kinds.entry(*scope).or_insert_with(|| symbol_kind(&scopes.name(*scope))))
    }

    /// A line's runs of one class: `(byte length, class)` over `line` (without its newline), from the stack it began
    /// with and its changes. Runs of one class next to each other are one.
    pub fn runs(&mut self, line: &str, start: &ScopeStack, ops: &[(usize, ScopeStackOp)], scopes: &Scopes) -> Vec<(usize, &'static str)> {
        let mut stack = start.clone();
        let mut runs: Vec<(usize, &'static str)> = Vec::new();
        let mut push = |length: usize, class: &'static str| match runs.last_mut() {
            _ if length == 0 => {}
            Some(last) if last.1 == class => last.0 += length,
            _ => runs.push((length, class)),
        };
        let mut at = 0;
        for (position, op) in ops {
            let position = (*position).min(line.len());
            if position > at {
                push(position - at, self.class(stack.as_slice(), scopes));
                at = position;
            }
            stack.apply(op);
        }
        if at < line.len() {
            push(line.len() - at, self.class(stack.as_slice(), scopes));
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_sorted_into_classes_particular_names_first() {
        assert_eq!(class_of("comment.line.double-slash.rust"), "comment");
        assert_eq!(class_of("constant.numeric.integer"), "number");
        assert_eq!(class_of("constant.character.escape.rust"), "string");
        assert_eq!(class_of("constant.language"), "constant");
        assert_eq!(class_of("keyword.operator.arithmetic"), "operator");
        assert_eq!(class_of("storage.type.rust"), "type");
        assert_eq!(class_of("storage.modifier"), "keyword");
        assert_eq!(class_of("entity.name.function.rust"), "function");
        assert_eq!(class_of("entity.name.tag.html"), "tag");
        assert_eq!(class_of("entity.name.struct"), "type");
        assert_eq!(class_of("variable.language.this"), "constant");
        assert_eq!(class_of("keywordish"), "", "a name only starting with one isn't it");
        assert_eq!(class_of("source.rust"), "");
        for scope in ["comment", "string", "keyword", "constant.numeric", "support.function", "support.type", "constant", "variable", "keyword.operator", "entity.name.tag", "entity.other.attribute-name", "punctuation", "markup.heading"] {
            assert!(CLASSES.contains(&class_of(scope)), "{scope}");
        }
    }

    #[test]
    fn names_of_what_is_defined_are_kinds_of_symbol() {
        assert_eq!(symbol_kind("entity.name.function.rust"), Some("function"));
        assert_eq!(symbol_kind("entity.name.trait"), Some("interface"));
        assert_eq!(symbol_kind("entity.name.impl.rust"), Some("class"));
        assert_eq!(symbol_kind("entity.name.tag.html"), None);
        assert_eq!(symbol_kind("variable.function"), None);
    }

    /// A comment's everything in it, a string's punctuation is the string, and what a string interpolates keeps its
    /// class; runs of one class are one.
    #[test]
    fn a_stack_is_the_class_of_what_holds_it() {
        let scopes = Scopes::default();
        let s = |text: &str| scopes.intern_all(text);
        let mut c = Classifier::default();
        assert_eq!(c.class(&s("source.x comment.line punctuation.definition"), &scopes), "comment");
        assert_eq!(c.class(&s("source.x string.quoted punctuation.definition.string"), &scopes), "string");
        assert_eq!(c.class(&s("source.x string.quoted variable.other"), &scopes), "variable");
        assert_eq!(c.class(&s("source.x meta.block keyword.control"), &scopes), "keyword");
        assert_eq!(c.symbol(&s("source.x meta.function entity.name.function"), &scopes), Some("function"));
        let start = ScopeStack::default();
        let key = scopes.intern("keyword.control");
        let ops = vec![(0, ScopeStackOp::Push(key)), (2, ScopeStackOp::Pop(1)), (5, ScopeStackOp::Push(key)), (7, ScopeStackOp::Pop(1)), (8, ScopeStackOp::Pop(1))];
        assert_eq!(c.runs("if x if", &start, &ops, &scopes), vec![(2, "keyword"), (3, ""), (2, "keyword")], "the newline's changes are past the line");
    }
}
