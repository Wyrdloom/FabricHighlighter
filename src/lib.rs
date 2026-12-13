//! Fabric Highlighter: syntax highlighting made in-house. Sublime Text syntax definitions (`.sublime-syntax`) are read
//! and run by its own engine, over its own regular expressions ([`fabric_regex`]), with no other crates.

pub use fabric_regex;
pub use fabric_yaml;

mod binary;
#[cfg(feature = "classes")]
pub mod classes;
pub mod definition;
pub mod highlighter;
pub mod parse;
pub mod set;
pub mod syntax_test;
pub mod scope;

pub use definition::SyntaxDefinition;
pub use highlighter::{HighlightedLine, Highlighter};
pub use parse::{ParseState, ParsedLine};
pub use set::{SyntaxInfo, SyntaxSet, PLAIN_TEXT};
pub use scope::{ClearAmount, Scope, ScopeStack, ScopeStackOp, Scopes};
