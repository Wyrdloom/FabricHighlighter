//! A `.sublime-syntax` file read: its name, scope, the files it's for, the syntaxes it extends, its variables, and its
//! contexts of rules. Contexts written inline (`push: [{match: ...}]`) are named here and kept with the
//! others, so every context a rule goes to is one by name.

use crate::scope::ClearAmount;
use fabric_yaml::{Value, Yaml};
use std::collections::BTreeMap;
use std::fmt;

/// A syntax definition as its file writes it. Its regexes are kept as written, `{{variables}}` and all: they're written
/// in when it's linked, once the variables of the syntaxes it extends are known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyntaxDefinition {
    pub name: String,
    /// Its top scope (`source.rust`).
    pub scope: String,
    pub file_extensions: Vec<String>,
    pub first_line_match: Option<String>,
    /// Not offered by name (a syntax only others embed).
    pub hidden: bool,
    /// What other syntaxes name it by in `Packages/.../Name.sublime-syntax` (its file's name, without the extension).
    pub file_name: String,
    /// Sublime Text's syntax version: 1, or 2 (which changes how some meta scopes are applied).
    pub version: u32,
    /// The syntaxes it extends, by file name (`Packages/C/C.sublime-syntax` is `C`), in order.
    pub extends: Vec<String>,
    /// Its variables as written.
    pub variables: BTreeMap<String, String>,
    pub contexts: BTreeMap<String, ContextDef>,
}

/// One context: its scopes and its rules in order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextDef {
    pub meta_scope: String,
    pub meta_content_scope: String,
    pub meta_include_prototype: bool,
    pub clear_scopes: Option<ClearAmount>,
    /// How it joins the context of the same name in a syntax this one extends.
    pub merge: Merge,
    pub items: Vec<Item>,
}

/// How a context joins the one of its name in the syntax extended: in its place, or its rules before or after those.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Merge {
    #[default]
    Replace,
    Prepend,
    Append,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Include { target: ContextRef, apply_prototype: bool },
    Rule(Box<Rule>),
}

/// A `match` rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub regex: String,
    pub scope: String,
    pub captures: Vec<(usize, String)>,
    pub op: Op,
    /// Contexts popped before a push, set, embed or branch is done (`pop: 1` with `push:`).
    pub pop_first: usize,
    pub with_prototype: Option<ContextRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    None,
    Push(Vec<ContextRef>),
    Set(Vec<ContextRef>),
    Pop(usize),
    Embed { target: ContextRef, escape: String, embed_scope: String, escape_captures: Vec<(usize, String)> },
    /// A push of the first of `targets`, which a `fail` naming `name` rewinds to, to push the next instead.
    Branch { name: String, targets: Vec<ContextRef> },
    /// A rewind to the branch point named, to try its next context.
    Fail(String),
}

/// A context named by a rule: this syntax's, another syntax's main (or named) context by scope or by file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ContextRef {
    Named(String),
    ByScope { scope: String, context: Option<String> },
    File { name: String, context: Option<String> },
}

impl ContextRef {
    /// A reference as written: `name`, `scope:source.c`, `scope:source.c#ctx`, `Packages/C/C.sublime-syntax#ctx`.
    pub fn parse(text: &str) -> ContextRef {
        let (target, context) = match text.split_once('#') {
            Some((t, c)) if text.starts_with("scope:") || text.ends_with(".sublime-syntax") || t.ends_with(".sublime-syntax") => (t, Some(c.to_string())),
            _ => (text, None),
        };
        if let Some(scope) = target.strip_prefix("scope:") {
            return ContextRef::ByScope { scope: scope.to_string(), context };
        }
        if target.ends_with(".sublime-syntax") || target.ends_with(".tmLanguage") {
            let file = target.rsplit('/').next().unwrap_or(target);
            let name = file.rsplit_once('.').map_or(file, |(n, _)| n).to_string();
            return ContextRef::File { name, context };
        }
        ContextRef::Named(text.to_string())
    }
}

/// Why a syntax couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionError(pub String);

impl fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DefinitionError {}

struct Reader<'a> {
    file_name: &'a str,
    contexts: BTreeMap<String, ContextDef>,
    anonymous: usize,
}

impl SyntaxDefinition {
    /// Reads a `.sublime-syntax` file's text; `file_name` is its file's name without the extension.
    pub fn from_yaml(text: &str, file_name: &str) -> Result<SyntaxDefinition, DefinitionError> {
        let doc = fabric_yaml::load(text).map_err(|e| DefinitionError(format!("{file_name}: {e}")))?;
        let err = |message: &str| DefinitionError(format!("{file_name}: {message}"));
        let scope = doc["scope"].as_str().ok_or_else(|| err("it names no scope"))?.trim().to_string();
        let name = doc["name"].as_str().map(String::from).unwrap_or_else(|| file_name.to_string());
        let mut file_extensions: Vec<String> = Vec::new();
        for key in ["file_extensions", "hidden_file_extensions"] {
            for ext in doc[key].as_seq().unwrap_or_default() {
                if let Some(text) = ext.to_text() {
                    file_extensions.push(text);
                }
            }
        }
        let variables: BTreeMap<String, String> = doc["variables"].as_map().unwrap_or_default().iter().filter_map(|(k, v)| Some((k.to_text()?, v.to_text()?))).collect();
        let first_line_match = doc["first_line_match"].as_str().map(String::from);
        let extends = match doc.get("extends") {
            Some(one) if one.as_str().is_some() => vec![one.as_str().unwrap_or_default().to_string()],
            Some(list) => list.as_seq().unwrap_or_default().iter().filter_map(Yaml::to_text).collect(),
            None => Vec::new(),
        };
        let extends: Vec<String> = extends.iter().map(|path| file_stem(path)).collect();
        let mut reader = Reader { file_name, contexts: BTreeMap::new(), anonymous: 0 };
        let contexts = doc["contexts"].as_map().ok_or_else(|| err("it has no contexts"))?;
        for (key, value) in contexts {
            let Some(name) = key.to_text() else { continue };
            let context = reader.context(value).map_err(|e| err(&format!("context {name}: {}", e.0)))?;
            reader.contexts.insert(name, context);
        }
        // (One extending another can take its main from it)
        if !reader.contexts.contains_key("main") && extends.is_empty() {
            return Err(err("it has no main context"));
        }
        Ok(SyntaxDefinition {
            name,
            scope,
            file_extensions,
            first_line_match,
            hidden: doc["hidden"].as_bool().unwrap_or(false),
            file_name: file_name.to_string(),
            version: match doc["version"].value {
                Value::Int(2) => 2,
                _ => 1,
            },
            extends,
            variables,
            contexts: reader.contexts,
        })
    }

    /// Its variables with those they name written in.
    pub fn resolved_variables(&self) -> BTreeMap<String, String> {
        resolve_variables(&self.variables)
    }
}

/// A syntax file's name without its folders or extension (`Packages/C/C.sublime-syntax` is `C`).
fn file_stem(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map_or(file, |(n, _)| n).to_string()
}

/// A value's text: "" when it's missing or empty (`scope:` with nothing after it), not "null".
fn text(value: &Yaml) -> String {
    match value.value {
        Value::Null => String::new(),
        _ => value.to_text().unwrap_or_default(),
    }
}

/// Variables with the variables they name written in (`{{ident}}`), as deep as they go.
pub(crate) fn resolve_variables(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut done = raw.clone();
    for _ in 0..16 {
        let next: BTreeMap<String, String> = done.iter().map(|(k, v)| (k.clone(), substitute(v, &done))).collect();
        if next == done {
            break;
        }
        done = next;
    }
    done
}

/// `text` with each `{{name}}` of `variables` written in.
pub(crate) fn substitute(text: &str, variables: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        match after.find("}}") {
            Some(close) if variables.contains_key(&after[..close]) => {
                out.push_str(&variables[&after[..close]]);
                rest = &after[close + 2..];
            }
            // (Not a variable: the first brace is text, and a variable may begin at the next, as in `\{{{name}}`)
            _ => {
                out.push('{');
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

impl Reader<'_> {
    fn context(&mut self, value: &Yaml) -> Result<ContextDef, DefinitionError> {
        let mut context = ContextDef { meta_include_prototype: true, ..ContextDef::default() };
        let Some(items) = value.as_seq() else {
            return Err(DefinitionError(String::from("a context is a list of rules")));
        };
        for item in items {
            // (One item can set several of these: `- meta_scope: x` with `meta_include_prototype: false` under it)
            let mut setting = false;
            if let Some(scope) = item.get("meta_scope") {
                context.meta_scope = text(scope);
                setting = true;
            }
            if let Some(scope) = item.get("meta_content_scope") {
                context.meta_content_scope = text(scope);
                setting = true;
            }
            if let Some(include) = item.get("meta_include_prototype") {
                context.meta_include_prototype = include.as_bool().unwrap_or(true);
                setting = true;
            }
            if item.get("meta_prepend").and_then(Yaml::as_bool) == Some(true) {
                context.merge = Merge::Prepend;
                setting = true;
            }
            if item.get("meta_append").and_then(Yaml::as_bool) == Some(true) {
                context.merge = Merge::Append;
                setting = true;
            }
            if let Some(clear) = item.get("clear_scopes") {
                context.clear_scopes = match &clear.value {
                    Value::Bool(true) => Some(ClearAmount::All),
                    Value::Int(n) if *n > 0 => Some(ClearAmount::TopN(*n as usize)),
                    _ => None,
                };
                setting = true;
            }
            if setting {
                continue;
            }
            if let Some(target) = item.get("include") {
                let target = target.to_text().ok_or_else(|| DefinitionError(String::from("an include names a context")))?;
                context.items.push(Item::Include { target: ContextRef::parse(&target), apply_prototype: item["apply_prototype"].as_bool().unwrap_or(false) });
            } else if item.get("match").is_some() {
                context.items.push(Item::Rule(Box::new(self.rule(item)?)));
            } else {
                return Err(DefinitionError(format!("line {}: a context's item is a match, an include or a meta setting", item.line)));
            }
        }
        Ok(context)
    }

    fn captures(&self, value: &Yaml) -> Vec<(usize, String)> {
        let mut out: Vec<(usize, String)> = value
            .as_map()
            .unwrap_or_default()
            .iter()
            .filter_map(|(k, v)| Some((k.to_text()?.trim().parse().ok()?, v.to_text()?)))
            .collect();
        out.sort_by_key(|(n, _)| *n);
        out
    }

    fn rule(&mut self, item: &Yaml) -> Result<Rule, DefinitionError> {
        let regex = text(&item["match"]);
        let pops = match item.get("pop").map(|pop| &pop.value) {
            Some(Value::Bool(true)) => 1,
            Some(Value::Int(n)) if *n > 0 => *n as usize,
            _ => 0,
        };
        let op = if let Some(push) = item.get("push") {
            Op::Push(self.targets(push)?)
        } else if let Some(set) = item.get("set") {
            Op::Set(self.targets(set)?)
        } else if let Some(embed) = item.get("embed") {
            Op::Embed {
                target: ContextRef::parse(&text(embed)),
                escape: text(&item["escape"]),
                embed_scope: text(&item["embed_scope"]),
                escape_captures: self.captures(&item["escape_captures"]),
            }
        } else if let Some(branch) = item.get("branch") {
            Op::Branch { name: text(&item["branch_point"]), targets: self.targets(branch)? }
        } else if let Some(fail) = item.get("fail") {
            Op::Fail(text(fail))
        } else if pops > 0 {
            Op::Pop(pops)
        } else {
            Op::None
        };
        // (A pop with another action is done first)
        let pop_first = if matches!(op, Op::Push(_) | Op::Set(_) | Op::Embed { .. } | Op::Branch { .. }) { pops } else { 0 };
        let with_prototype = match item.get("with_prototype") {
            Some(value) => Some(self.anonymous_context(value)?),
            None => None,
        };
        Ok(Rule { regex, scope: text(&item["scope"]), captures: self.captures(&item["captures"]), op, pop_first, with_prototype })
    }

    /// The contexts a push or set goes to: a name, a list of names, a context written inline, or a list of those.
    fn targets(&mut self, value: &Yaml) -> Result<Vec<ContextRef>, DefinitionError> {
        if let Some(name) = value.as_str() {
            return Ok(vec![ContextRef::parse(name)]);
        }
        let Some(items) = value.as_seq() else {
            return Err(DefinitionError(format!("line {}: a push or set names contexts", value.line)));
        };
        // (A list of rules is one context written inline; otherwise each item is a context, by name or inline)
        if items.iter().any(|item| item.as_map().is_some()) {
            return Ok(vec![self.anonymous_context(value)?]);
        }
        items
            .iter()
            .map(|item| match item.as_str() {
                Some(name) => Ok(ContextRef::parse(name)),
                None => self.anonymous_context(item),
            })
            .collect()
    }

    fn anonymous_context(&mut self, value: &Yaml) -> Result<ContextRef, DefinitionError> {
        let context = self.context(value)?;
        self.anonymous += 1;
        // (Named for its file too, so one a syntax extending this one writes isn't taken for this one's)
        let name = format!("#anonymous {} {}", self.file_name, self.anonymous);
        self.contexts.insert(name.clone(), context);
        Ok(ContextRef::Named(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"%YAML 1.2
---
name: Sample
file_extensions: [smp, sample]
first_line_match: '^#!.*\b{{tool}}\b'
scope: source.sample
variables:
  tool: smp
  ident: '[a-z]+'
  call: '{{ident}}\('
contexts:
  prototype:
    - include: comments
  main:
    - match: '"'
      scope: punctuation.definition.string.begin.sample
      push:
        - meta_scope: string.quoted.double.sample
        - match: '"'
          pop: true
    - match: '{{call}}'
      scope: variable.function.sample
    - match: '<<(\w+)'
      push: [heredoc_end, heredoc_body]
    - match: '<script>'
      embed: scope:source.js
      embed_scope: source.js.embedded
      escape: '</script>'
      escape_captures:
        0: punctuation.tag
    - include: scope:source.other#values
  comments:
    - meta_include_prototype: false
    - match: '#.*$'
      scope: comment.line.sample
  heredoc_body:
    - clear_scopes: 1
    - meta_content_scope: string.unquoted
    - match: '^\1$'
      pop: 2
  heredoc_end:
    - match: ''
      pop: true
"#;

    #[test]
    fn a_syntax_file_is_read_with_its_variables_and_inline_contexts() {
        let def = SyntaxDefinition::from_yaml(SAMPLE, "Sample").unwrap();
        assert_eq!((def.name.as_str(), def.scope.as_str()), ("Sample", "source.sample"));
        assert_eq!(def.file_extensions, vec!["smp", "sample"]);
        let variables = def.resolved_variables();
        assert_eq!(def.first_line_match.as_deref().map(|m| substitute(m, &variables)).as_deref(), Some(r"^#!.*\bsmp\b"));
        let main = &def.contexts["main"];
        let Item::Rule(string) = &main.items[0] else { panic!("a rule") };
        let Op::Push(targets) = &string.op else { panic!("a push") };
        let ContextRef::Named(inline) = &targets[0] else { panic!("named") };
        assert_eq!(def.contexts[inline].meta_scope, "string.quoted.double.sample");
        let Item::Rule(call) = &main.items[1] else { panic!("a rule") };
        assert_eq!(call.regex, "{{call}}", "kept as written");
        assert_eq!(substitute(&call.regex, &variables), r"[a-z]+\(", "variables inside variables are written in");
        let Item::Rule(heredoc) = &main.items[2] else { panic!("a rule") };
        assert_eq!(heredoc.op, Op::Push(vec![ContextRef::Named(String::from("heredoc_end")), ContextRef::Named(String::from("heredoc_body"))]));
        let Item::Rule(script) = &main.items[3] else { panic!("a rule") };
        let Op::Embed { target, escape, embed_scope, escape_captures } = &script.op else { panic!("an embed") };
        assert_eq!(target, &ContextRef::ByScope { scope: String::from("source.js"), context: None });
        assert_eq!((escape.as_str(), embed_scope.as_str()), ("</script>", "source.js.embedded"));
        assert_eq!(escape_captures, &vec![(0, String::from("punctuation.tag"))]);
        assert_eq!(main.items[4], Item::Include { target: ContextRef::ByScope { scope: String::from("source.other"), context: Some(String::from("values")) }, apply_prototype: false });
        assert!(!def.contexts["comments"].meta_include_prototype);
        assert_eq!(def.contexts["heredoc_body"].clear_scopes, Some(ClearAmount::TopN(1)));
        let Item::Rule(end) = &def.contexts["heredoc_body"].items[0] else { panic!("a rule") };
        assert_eq!(end.op, Op::Pop(2));
    }

    /// One item setting several of a context's settings has each read (YAML's plain scalars, 2026-12-12: only the
    /// first was, so they matched the prototype).
    #[test]
    fn one_item_can_set_several_of_a_contexts_settings() {
        let def = SyntaxDefinition::from_yaml("scope: x\ncontexts:\n  main:\n    - meta_scope: a.x\n      meta_include_prototype: false\n      clear_scopes: 1\n", "x").unwrap();
        let main = &def.contexts["main"];
        assert_eq!(main.meta_scope, "a.x");
        assert!(!main.meta_include_prototype);
        assert_eq!(main.clear_scopes, Some(ClearAmount::TopN(1)));
    }

    /// A variable right after a brace is written in (TCL's `[\{{{inline_end_chars}}]`, 2026-12-12: left as written).
    #[test]
    fn a_variable_after_a_brace_is_written_in() {
        let vars: BTreeMap<String, String> = [(String::from("v"), String::from("x"))].into_iter().collect();
        assert_eq!(substitute(r"[\{{{v}}]", &vars), r"[\{x]");
        assert_eq!(substitute("{{{{v}}}}", &vars), "{{x}}");
        assert_eq!(substitute("{{nope}} {{v}}", &vars), "{{nope}} x");
    }

    /// A rule naming no scope (or an embed no embed scope) has none, not one named "null".
    #[test]
    fn a_rule_without_a_scope_has_none() {
        let def = SyntaxDefinition::from_yaml("scope: x\ncontexts:\n  main:\n    - match: a\n    - match: b\n      scope:\n      embed: other\n      escape: c\n", "x").unwrap();
        let Item::Rule(a) = &def.contexts["main"].items[0] else { panic!("a rule") };
        assert_eq!(a.scope, "");
        let Item::Rule(b) = &def.contexts["main"].items[1] else { panic!("a rule") };
        assert_eq!(b.scope, "");
        let Op::Embed { embed_scope, .. } = &b.op else { panic!("an embed") };
        assert_eq!(embed_scope, "");
    }

    #[test]
    fn references_are_read_as_written() {
        assert_eq!(ContextRef::parse("Packages/C++/C.sublime-syntax#preprocessor"), ContextRef::File { name: String::from("C"), context: Some(String::from("preprocessor")) });
        assert_eq!(ContextRef::parse("Packages/JavaScript/JavaScript.sublime-syntax"), ContextRef::File { name: String::from("JavaScript"), context: None });
        assert_eq!(ContextRef::parse("scope:text.html.basic"), ContextRef::ByScope { scope: String::from("text.html.basic"), context: None });
        assert_eq!(ContextRef::parse("expressions"), ContextRef::Named(String::from("expressions")));
    }

    #[test]
    fn a_file_without_a_scope_or_main_is_refused() {
        assert!(SyntaxDefinition::from_yaml("name: x\ncontexts:\n  main: []\n", "x").unwrap_err().0.contains("scope"));
        assert!(SyntaxDefinition::from_yaml("scope: x\ncontexts:\n  other: []\n", "x").unwrap_err().0.contains("main"));
    }
}
