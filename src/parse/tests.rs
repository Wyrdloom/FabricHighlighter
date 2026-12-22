use super::*;
use crate::definition::SyntaxDefinition;
use crate::scope::ScopeStack;

const T: &str = r#"
name: T
scope: source.t
file_extensions: [t]
contexts:
  prototype:
    - match: '#.*$'
      scope: comment.t
  main:
    - match: '"'
      scope: punct.begin.t
      push: string
    - match: '<<(\w+)'
      scope: keyword.heredoc.t
      push: heredoc
    - match: '<js>'
      scope: tag.t
      embed: scope:source.u
      embed_scope: source.u.embedded
      escape: '</js>'
      escape_captures:
        0: tag.end.t
    - match: '\('
      push: parens
      with_prototype:
        - match: '!'
          scope: invalid.t
    - match: 'let\b'
      scope: keyword.let.t
      push: let_name
    - match: '(?=y)'
      push: look
    - match: '[xy]'
      scope: var.t
  string:
    - meta_include_prototype: false
    - meta_scope: string.t
    - match: '\\.'
      scope: escape.t
    - match: '\$\{'
      push: interp
    - match: '"'
      scope: punct.end.t
      pop: true
  interp:
    - clear_scopes: 1
    - meta_scope: meta.interp.t
    - match: '\}'
      pop: true
  heredoc:
    - meta_content_scope: string.heredoc.t
    - match: '^\1$'
      scope: keyword.heredoc.t
      pop: true
  parens:
    - match: '\)'
      pop: true
    - match: 'x'
      scope: var.t
  let_name:
    - meta_scope: meta.let.t
    - match: '\w+'
      scope: entity.name.t
      set: let_value
  let_value:
    - meta_content_scope: meta.value.t
    - match: ';'
      pop: true
    - match: '\d+'
      scope: number.t
  look:
    - match: ''
      pop: true
"#;

const U: &str = r#"
name: U
scope: source.u
hidden: true
contexts:
  main:
    - match: '\{'
      push: block
    - match: 'u'
      scope: keyword.u
  block:
    - meta_scope: block.u
    - match: '\}'
      pop: true
"#;

fn set() -> SyntaxSet {
    let defs = vec![SyntaxDefinition::from_yaml(T, "T").unwrap(), SyntaxDefinition::from_yaml(U, "U").unwrap()];
    let (set, warnings) = SyntaxSet::link(defs);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(set.regex_errors().is_empty(), "{:?}", set.regex_errors());
    set
}

/// Each line of `text` highlighted: its pieces, each with the scopes over it (the syntax's own left out).
fn highlight(set: &SyntaxSet, text: &str) -> Vec<Vec<(String, String)>> {
    let mut state = ParseState::new(set.find_by_name("T").unwrap());
    let mut stack = ScopeStack::new();
    let names = |stack: &ScopeStack| stack.as_slice().iter().map(|s| set.scopes().name(*s)).filter(|n| n != "source.t").collect::<Vec<_>>().join(" ");
    text.lines()
        .map(|line| {
            let line = format!("{line}\n");
            let mut out: Vec<(String, String)> = Vec::new();
            let mut at = 0;
            for (pos, op) in state.parse_line(&line, set).ops {
                if pos > at {
                    out.push((line[at..pos].to_string(), names(&stack)));
                    at = pos;
                }
                stack.apply(&op);
            }
            out.push((line[at..].to_string(), names(&stack)));
            out.retain(|(piece, _)| !piece.is_empty());
            out
        })
        .collect()
}

/// The scopes over `piece` in `line`.
fn over<'a>(line: &'a [(String, String)], piece: &str) -> &'a str {
    line.iter().find(|(p, _)| p == piece).map(|(_, s)| s.as_str()).unwrap_or_else(|| panic!("no piece {piece:?} in {line:?}"))
}

#[test]
fn a_pushed_context_has_its_meta_scope_and_pops_with_its_last_token() {
    let set = set();
    let lines = highlight(&set, r#"hello "a\"b#" # c"#);
    let l = &lines[0];
    assert_eq!(over(l, "hello "), "");
    assert_eq!(over(l, "\""), "string.t punct.begin.t");
    assert_eq!(over(l, "a"), "string.t");
    assert_eq!(over(l, "\\\""), "string.t escape.t");
    assert_eq!(over(l, "b#"), "string.t", "the prototype isn't in a context that leaves it out");
    assert!(l.contains(&("\"".to_string(), "string.t punct.end.t".to_string())), "{l:?}");
    assert_eq!(over(l, "# c"), "comment.t");
}

#[test]
fn a_backreference_matches_what_the_push_matched_lines_later() {
    let set = set();
    let lines = highlight(&set, "<<EOF\nbody # x\nEOFX\nEOF\nx");
    assert_eq!(over(&lines[0], "<<EOF"), "keyword.heredoc.t", "the token has no content scope");
    assert_eq!(over(&lines[1], "body "), "string.heredoc.t");
    assert_eq!(over(&lines[1], "# x"), "string.heredoc.t comment.t");
    assert_eq!(over(&lines[2], "EOFX\n"), "string.heredoc.t");
    assert_eq!(over(&lines[3], "EOF"), "keyword.heredoc.t");
    assert_eq!(over(&lines[4], "x"), "var.t");
}

#[test]
fn an_embedded_syntax_runs_until_its_escape_which_pops_whatever_it_pushed() {
    let set = set();
    let lines = highlight(&set, "<js>u{u}</js> u\n<js>{u</js>x");
    let l = &lines[0];
    assert_eq!(over(l, "<js>"), "tag.t");
    assert_eq!(l[1], ("u".to_string(), "source.u.embedded source.u keyword.u".to_string()), "the embedded syntax's own scope under the embed scope");
    assert_eq!(over(l, "{u}"), "source.u.embedded source.u block.u", "the block's own rules only");
    assert_eq!(over(l, "</js>"), "tag.end.t");
    assert_eq!(over(l, " u\n"), "");
    let l = &lines[1];
    assert_eq!(over(l, "</js>"), "tag.end.t", "the escape pops the block it's in too");
    assert_eq!(over(l, "x"), "var.t");
}

#[test]
fn with_prototype_reaches_only_the_contexts_its_rule_pushed() {
    let set = set();
    let l = &highlight(&set, "(x!)!")[0];
    assert_eq!(over(l, "x"), "var.t");
    assert_eq!(l[2], ("!".to_string(), "invalid.t".to_string()));
    assert_eq!(l[3], (")!\n".to_string(), String::new()));
}

#[test]
fn a_set_token_has_both_contexts_meta_scopes_and_a_pop_token_no_content_scope() {
    let set = set();
    let l = &highlight(&set, "let a 1;")[0];
    assert_eq!(over(l, "let"), "meta.let.t keyword.let.t");
    assert_eq!(over(l, " "), "meta.let.t");
    assert_eq!(over(l, "a"), "meta.let.t entity.name.t");
    assert_eq!(over(l, "1"), "meta.value.t number.t");
    assert_eq!(over(l, ";\n"), "");
}

#[test]
fn cleared_scopes_come_back_when_the_clearing_context_pops() {
    let set = set();
    let l = &highlight(&set, "\"a${b}c\"")[0];
    assert_eq!(over(l, "a"), "string.t");
    assert_eq!(over(l, "${b}"), "meta.interp.t", "the string's scope cleared");
    assert_eq!(over(l, "c"), "string.t");
}

/// An empty push undone at once by an empty pop would start over without end: Sublime Text steps on a char.
#[test]
fn an_empty_push_undone_by_an_empty_pop_steps_on_a_char() {
    let set = set();
    let l = &highlight(&set, "y x")[0];
    assert_eq!(over(l, "y "), "", "stepped over");
    assert_eq!(over(l, "x"), "var.t");
}

/// A context the prototype pushes doesn't have the prototype itself: one whose rule pushes on a lookahead would
/// otherwise push again before its own rules, without end (YAML's comments, 2026-12-12).
#[test]
fn a_context_pushed_from_the_prototype_doesnt_get_the_prototype() {
    let text = r#"
name: P
scope: source.p
contexts:
  prototype:
    - include: comment
  comment:
    - match: '(?=#)'
      push:
        - match: '#'
          scope: punctuation.p
          set:
            - meta_scope: comment.p
            - match: \n
              pop: true
  main:
    - match: x
      scope: var.p
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "P").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("P").unwrap());
    let mut stack = ScopeStack::new();
    for (_, op) in state.parse_line("# a\n", &set).ops {
        stack.apply(&op);
    }
    let after: Vec<String> = state.parse_line("x\n", &set).ops.into_iter().filter_map(|(_, op)| match op {
        ScopeStackOp::Push(s) => Some(set.scopes().name(s)),
        _ => None,
    }).collect();
    assert_eq!(after, vec!["var.p"], "the comment ended with its line");
    assert_eq!(state, { let mut s = ParseState::new(set.find_by_name("P").unwrap()); s.parse_line("", &set); s }, "back to main alone");
}

/// Only a rule that pops reads `\1` as the match that pushed its context; any other rule's `\1` is its own group
/// (Perl's heredoc tags, `(['"]?)HTML(\1)`, 2026-12-12).
#[test]
fn a_backreference_in_a_rule_that_doesnt_pop_is_the_regexs_own_group() {
    let text = r#"
name: B
scope: source.b
contexts:
  main:
    - match: '<<'
      push: tag
  tag:
    - match: (['"]?)TAG(\1)
      scope: entity.name.tag.b
      set: done
  done:
    - match: ''
      pop: true
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "B").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("B").unwrap());
    let ops = state.parse_line("<<'TAG'\n", &set).ops;
    let tag = set.scopes().intern("entity.name.tag.b");
    assert!(ops.contains(&(2, ScopeStackOp::Push(tag))), "{ops:?}");
    assert!(ops.contains(&(7, ScopeStackOp::Pop(1))), "the closing quote is the tag's: {ops:?}");
}

/// A context that cleared scopes, set to another, takes its own meta scope off before what it cleared comes back
/// (JSON's mapping values, 2026-12-12: the restored scope was popped in its place).
#[test]
fn a_clearing_context_set_away_gives_back_what_it_cleared_under_the_next() {
    let text = r#"
name: J
scope: source.j
contexts:
  main:
    - match: '\{'
      push:
        - meta_scope: meta.mapping.j
        - match: '\}'
          pop: true
        - match: ':'
          push:
            - match: (?=\S)
              set:
                - clear_scopes: 1
                - meta_scope: meta.mapping.value.j
                - match: '\w+'
                  scope: string.j
                - match: ''
                  set:
                    - match: \s*(?=\})
                      pop: true
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "J").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("J").unwrap());
    let line = "{:v }\n";
    let mut stack = ScopeStack::new();
    let mut at_space = String::new();
    for (pos, op) in state.parse_line(line, &set).ops {
        if pos > 3 && at_space.is_empty() {
            at_space = stack.as_slice().iter().map(|s| set.scopes().name(*s)).collect::<Vec<_>>().join(" ");
        }
        stack.apply(&op);
    }
    assert_eq!(at_space, "source.j meta.mapping.j", "the value's scope off, the mapping's back");
}



/// A pop that would undo an empty push made at the same place gives way to a later rule matching there (Fish's
/// `$(`, 2026-12-12: the step past a char was taken, leaving the `$` unscoped).
#[test]
fn a_looping_pop_gives_way_to_a_rule_matching_at_the_same_place() {
    let text = r#"
name: F
scope: source.f
contexts:
  main:
    - match: (?=\$\()
      push:
        - match: (?!\()
          pop: true
        - match: \$
          scope: punctuation.f
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "F").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("F").unwrap());
    let ops = state.parse_line("$(x)\n", &set).ops;
    let dollar = set.scopes().intern("punctuation.f");
    assert!(ops.contains(&(0, ScopeStackOp::Push(dollar))), "{ops:?}");
}

/// A with_prototype's match that pushes nothing leaves the with_prototypes in force (Python's SQL strings,
/// 2026-12-12: after a `%s` placeholder, the SQL's own escapes took `\t`).
#[test]
fn a_with_prototype_match_pushing_nothing_leaves_them_in_force() {
    let text = r#"
name: W
scope: source.w
contexts:
  main:
    - match: '"'
      push: inner
      with_prototype:
        - match: '%s'
          scope: placeholder.w
        - match: '\\t'
          scope: escape.outer.w
  inner:
    - match: "'"
      push:
        - match: "'"
          pop: true
        - match: '\\.'
          scope: escape.inner.w
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "W").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("W").unwrap());
    let ops = state.parse_line("\"%s '\\t'\n", &set).ops;
    let outer = set.scopes().intern("escape.outer.w");
    assert!(ops.contains(&(5, ScopeStackOp::Push(outer))), "{ops:?}");
}

/// A pattern whose first match is empty and does nothing still matches where it next takes something (LaTeX's
/// package names, `[A-Za-z]*` after `, `, 2026-12-12: the rest of the line was passed over to the closing brace).
#[test]
fn a_pattern_matching_empty_first_still_matches_further_on() {
    let text = r#"
name: L
scope: text.l
contexts:
  main:
    - match: '\}'
      scope: punctuation.l
    - match: '[a-z]*'
      scope: support.l
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "L").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("L").unwrap());
    let ops = state.parse_line("a, b}\n", &set).ops;
    let name = set.scopes().intern("support.l");
    assert!(ops.contains(&(3, ScopeStackOp::Push(name))), "{ops:?}");
}

/// Past a line's newline contexts are popped but none pushed: an empty push there would begin the next line's
/// contexts at this one's end (CSV's records and HTTP bodies, 2026-12-12).
#[test]
fn nothing_is_pushed_past_a_lines_newline() {
    let text = r#"
name: C
scope: text.c
contexts:
  main:
    - match: \n
    - match: ''
      push:
        - meta_content_scope: meta.field.c
        - match: (?=\n)
          pop: true
"#;
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(text, "C").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("C").unwrap());
    let ops = state.parse_line("a\n", &set).ops;
    let field = set.scopes().intern("meta.field.c");
    assert_eq!(ops.iter().filter(|(_, op)| *op == ScopeStackOp::Push(field)).count(), 1, "{ops:?}");
    assert!(ops.iter().all(|(at, _)| *at <= 1), "{ops:?}");
}

/// Runs a syntax test of `text` (its header naming one of `syntaxes`), which must pass.
fn passes(syntaxes: &[(&str, &str)], text: &str) {
    let defs = syntaxes.iter().map(|(name, yaml)| SyntaxDefinition::from_yaml(yaml, name).unwrap()).collect();
    let (set, warnings) = SyntaxSet::link(defs);
    assert!(warnings.is_empty(), "{warnings:?}");
    let outcome = crate::syntax_test::run(&set, text).unwrap();
    assert!(outcome.assertions > 0);
    assert!(outcome.failures.is_empty(), "{:#?}", outcome.failures);
}

const BRANCHES: &str = r#"
name: B
scope: source.b
contexts:
  prototype:
    - match: '#.*\n'
      scope: comment.b
  main:
    - match: (?=\()
      branch_point: parens
      branch: [arrow, group]
    - match: '!'
      scope: keyword.b
      fail: parens
    - match: \[
      push: list
  arrow:
    - meta_scope: meta.arrow.b
    - match: \)\s*=>
      pop: true
    - match: \)
      fail: parens
    - match: \w+
      scope: variable.parameter.b
  group:
    - meta_scope: meta.group.b
    - match: \)
      pop: true
    - match: '%'
      scope: invalid.b
      fail: parens
    - match: \w+
      scope: variable.other.b
  list:
    - meta_scope: meta.list.b
    - match: \]
      scope: punctuation.b
      pop: 1
      push: tail
  tail:
    - meta_scope: meta.tail.b
    - match: (?=\n)
      pop: true
"#;

/// A `fail` puts everything back as it was where its branch matched and pushes the branch's next context, on the
/// branch's own line or lines back (whose highlighting is redone).
#[test]
fn a_fail_rewinds_to_its_branch_point_and_tries_the_next_context() {
    passes(
        &[("B", BRANCHES)],
        "# SYNTAX TEST \"B.sublime-syntax\"
(a) => b
# <- meta.arrow.b
#^ meta.arrow.b variable.parameter.b
(a) b
# <- meta.group.b
#^ meta.group.b variable.other.b
(a
# <- meta.group.b
#^ meta.group.b variable.other.b
b)
#^ meta.group.b
",
    );
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(BRANCHES, "B").unwrap()]);
    let mut state = ParseState::new(set.find_by_name("B").unwrap());
    for line in ["x\n", "(a\n", "b\n", "c\n"] {
        assert!(state.parse_line(line, &set).redone.is_empty());
    }
    assert_eq!(state.parse_line(")\n", &set).redone.len(), 3, "the lines from the branch's on are redone");
    assert!(state.parse_line("(a) => b\n", &set).redone.is_empty());
}

/// A `fail` naming a branch point not held, or one with no context left to try, does nothing but scope its match.
#[test]
fn a_fail_with_nothing_to_rewind_to_does_nothing() {
    passes(
        &[("B", BRANCHES)],
        "# SYNTAX TEST \"B.sublime-syntax\"
! (a % b)
# <- keyword.b
# ^ meta.group.b
#    ^ meta.group.b invalid.b
#      ^ meta.group.b variable.other.b
",
    );
}

/// A pop with a push pops first, as the match begins: the match isn't in the popped context's meta scope.
#[test]
fn a_pop_with_a_push_pops_before_pushing() {
    passes(
        &[("B", BRANCHES)],
        "# SYNTAX TEST \"B.sublime-syntax\"
[x]y
#^ meta.list.b
# ^ meta.tail.b punctuation.b - meta.list
#  ^ meta.tail.b - meta.list
",
    );
}

const PARENT: &str = r#"
name: Parent
scope: source.parent
variables:
  word: a
contexts:
  main:
    - match: '#.*\n'
      scope: comment.p
    - match: '{{word}}'
      scope: keyword.p
      push: after
    - match: '\('
      push: group
  after:
    - match: '\w'
      scope: name.p
      pop: true
  group:
    - meta_scope: meta.group.p
    - match: '\)'
      pop: true
"#;

const CHILD: &str = r#"
name: Child
scope: source.child
extends: Packages/Parent/Parent.sublime-syntax
variables:
  word: b
contexts:
  after:
    - match: '\w'
      scope: name.c
      pop: true
  group:
    - meta_prepend: true
    - match: 'x'
      scope: var.c
"#;

/// A syntax extending another has its variables and contexts under its own: its variables written into the
/// other's rules, its contexts in place of the other's, or prepended to them, and the other's rules going to its own.
#[test]
fn a_syntax_extending_another_has_its_rules_under_its_own() {
    passes(
        &[("Parent", PARENT), ("Child", CHILD)],
        "# SYNTAX TEST \"Child.sublime-syntax\"
a bc (x)
# <- source.child - keyword
# ^ keyword.p
#  ^ name.c
#     ^ meta.group.p var.c
",
    );
    passes(
        &[("Parent", PARENT), ("Child", CHILD)],
        "# SYNTAX TEST \"Parent.sublime-syntax\"
ab b
# <- keyword.p
#^ name.p
#  ^ source.parent - keyword
",
    );
}

const VERSION_2: &str = r#"
name: V
scope: source.v
version: 2
contexts:
  main:
    - match: '#.*\n'
      scope: comment.v
    - match: '@'
      push: first
    - match: '<u>'
      embed: scope:source.u
      embed_scope: source.u.embedded
      escape: '</u>'
  first:
    - meta_content_scope: meta.first.v
    - match: '\.'
      scope: punctuation.v
      set: second
  second:
    - meta_scope: meta.second.v
    - match: '\s'
      pop: true
"#;

/// In a version 2 syntax, a set's match isn't in the content scope of the context it replaces, and an embed scope
/// takes the place of the embedded syntax's scope.
#[test]
fn a_version_2_syntax_applies_set_content_scopes_and_embed_scopes_as_sublime_text_4() {
    passes(
        &[("V", VERSION_2), ("U", U)],
        "# SYNTAX TEST \"V.sublime-syntax\"
@x.y <u>u</u>
#^ meta.first.v
# ^ meta.second.v punctuation.v - meta.first
#       ^ source.u.embedded keyword.u - source.u.embedded source.u
",
    );
}

const VERSION_2_LIST: &str = r#"
name: L
scope: source.lang
version: 2
contexts:
  main:
    - meta_content_scope: meta.main
    - match: '#.*\n'
      scope: comment.l
    - match: \bdef\b
      scope: keyword
      push:
        - function
        - function-name
    - match: '@'
      push: context1
    - match: '\bid\b'
      scope: identifier
      push: [context2, context3]
    - match: '(?:(x)|(y))+'
      captures:
        1: identifier.x
        2: identifier.y
  function:
    - meta_scope: meta.function
  function-name:
    - match: '[a-zA-Z0-9_]+'
      scope: variable.function
    - match: \(
      scope: punctuation.section.group.begin
      set: function-params
  function-params:
    - meta_scope: meta.function.params
    - clear_scopes: 1
    - match: \)
      scope: punctuation.section.group.end
      pop: 2
  context1:
    - meta_scope: meta.group
    - meta_content_scope: meta.content
    - match: "'"
      scope: punctuation.begin
      embed: embed
      escape: "'"
      escape_captures:
        0: punctuation.end
    - match: \n
      pop: true
  embed:
    - match: '[a-z]+'
      scope: word
  context2:
    - meta_scope: meta.ctx2
    - clear_scopes: 1
    - match: ''
      pop: true
  context3:
    - meta_scope: meta.ctx3
    - clear_scopes: 1
    - match: \n
      pop: true
"#;

/// Sublime Text's list of how version 2 differs, each its example: a set to a context clearing scopes clears those
/// of the context under it for the match too; an escape's match is in its embed's meta scopes; contexts pushed
/// together clear in turn; and a group matching after a later-numbered one still gets its scope.
#[test]
fn version_2_syntaxes_do_what_sublime_texts_list_of_its_differences_says() {
    passes(
        &[("L", VERSION_2_LIST)],
        "# SYNTAX TEST \"L.sublime-syntax\"
def abc()
#      ^ meta.function.params punctuation.section.group.begin - meta.function meta.function.params
@'abc'
#^ meta.group meta.content punctuation.begin
#    ^ meta.group meta.content punctuation.end
id
# <- source.lang meta.ctx3 identifier - meta.ctx2 - meta.main
yx
# <- identifier.y
#^ identifier.x
",
    );
}

thread_local! {
    /// How many searches this thread has done.
    pub(super) static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A line's searches are counted over its rewinds: each counted apart, a crafted line took a thousand times the most.
#[test]
fn a_lines_searches_are_limited_over_all_its_rewinds() {
    let (set, _) = SyntaxSet::link(vec![SyntaxDefinition::from_yaml(BRANCHES, "B").unwrap()]);
    let mut state = ParseState::new(set.syntaxes().first().unwrap());
    let before = SEARCHES.with(std::cell::Cell::get);
    state.parse_line(&format!("({})\n", "a ".repeat(15_000)), &set);
    let done = SEARCHES.with(std::cell::Cell::get) - before;
    assert!(done > MOST_SEARCHES / 2 && done <= MOST_SEARCHES, "{done}");
}
