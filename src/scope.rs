//! Scopes (`keyword.control.rust`), each kept once as a number, and the stack of them a highlighted line runs through.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// A scope's name, kept once as a number by the [`Scopes`] it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Scope(pub u32);

/// Every scope name, each kept once. Clones share one table.
#[derive(Debug, Clone, Default)]
pub struct Scopes {
    table: Arc<RwLock<Table>>,
}

#[derive(Debug, Default)]
struct Table {
    names: Vec<String>,
    numbers: HashMap<String, u32>,
}

impl Scopes {
    /// The scope named `name`, kept for good the first time it's asked for.
    pub fn intern(&self, name: &str) -> Scope {
        if let Some(n) = self.table.read().ok().and_then(|t| t.numbers.get(name).copied()) {
            return Scope(n);
        }
        let mut table = self.table.write().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = table.numbers.get(name) {
            return Scope(*n);
        }
        let n = table.names.len() as u32;
        table.names.push(name.to_string());
        table.numbers.insert(name.to_string(), n);
        Scope(n)
    }

    /// A scope's name ("" for one this table didn't make).
    pub fn name(&self, scope: Scope) -> String {
        self.table.read().ok().and_then(|t| t.names.get(scope.0 as usize).cloned()).unwrap_or_default()
    }

    /// Every name, by number.
    pub fn names(&self) -> Vec<String> {
        self.table.read().map(|t| t.names.clone()).unwrap_or_default()
    }

    /// A table holding `names`, numbered in order.
    pub fn from_names(names: Vec<String>) -> Scopes {
        let numbers = names.iter().enumerate().map(|(i, n)| (n.clone(), i as u32)).collect();
        Scopes { table: Arc::new(RwLock::new(Table { names, numbers })) }
    }

    /// Each of the space-separated scopes in `text` (`string.quoted.double punctuation.definition`).
    pub fn intern_all(&self, text: &str) -> Vec<Scope> {
        text.split_whitespace().map(|name| self.intern(name)).collect()
    }
}

/// How many scopes a context's `clear_scopes` takes off the stack while it's on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearAmount {
    TopN(usize),
    All,
}

/// A change to a [`ScopeStack`], at a place in a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeStackOp {
    Push(Scope),
    Pop(usize),
    /// Takes scopes off until the [`ScopeStackOp::Restore`] that ends it.
    Clear(ClearAmount),
    Restore,
    Noop,
}

/// The scopes in force at a place in a text, innermost last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeStack {
    scopes: Vec<Scope>,
    cleared: Vec<Vec<Scope>>,
}

impl ScopeStack {
    pub fn new() -> ScopeStack {
        ScopeStack::default()
    }

    pub fn as_slice(&self) -> &[Scope] {
        &self.scopes
    }

    pub fn push(&mut self, scope: Scope) {
        self.scopes.push(scope);
    }

    pub fn pop(&mut self) {
        self.scopes.pop();
    }

    pub fn apply(&mut self, op: &ScopeStackOp) {
        match op {
            ScopeStackOp::Push(scope) => self.scopes.push(*scope),
            ScopeStackOp::Pop(n) => {
                let keep = self.scopes.len().saturating_sub(*n);
                self.scopes.truncate(keep);
            }
            ScopeStackOp::Clear(amount) => {
                let keep = match amount {
                    ClearAmount::All => 0,
                    ClearAmount::TopN(n) => self.scopes.len().saturating_sub(*n),
                };
                self.cleared.push(self.scopes.split_off(keep));
            }
            ScopeStackOp::Restore => {
                // (Back on top: what was pushed since it was cleared has been popped by then)
                if let Some(cleared) = self.cleared.pop() {
                    self.scopes.extend(cleared);
                }
            }
            ScopeStackOp::Noop => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_kept_once_and_read_back() {
        let scopes = Scopes::default();
        let a = scopes.intern("source.rust");
        assert_eq!(scopes.intern("source.rust"), a);
        let all = scopes.intern_all("string.quoted  punctuation.definition");
        assert_eq!(all.len(), 2);
        assert_eq!(scopes.name(all[1]), "punctuation.definition");
        let copy = Scopes::from_names(scopes.names());
        assert_eq!(copy.intern("source.rust"), a);
    }

    #[test]
    fn a_stack_pushes_pops_clears_and_restores() {
        let (a, b, c) = (Scope(1), Scope(2), Scope(3));
        let mut stack = ScopeStack::new();
        for op in [ScopeStackOp::Push(a), ScopeStackOp::Push(b), ScopeStackOp::Clear(ClearAmount::TopN(1)), ScopeStackOp::Push(c)] {
            stack.apply(&op);
        }
        assert_eq!(stack.as_slice(), &[a, c]);
        stack.apply(&ScopeStackOp::Pop(1));
        stack.apply(&ScopeStackOp::Restore);
        assert_eq!(stack.as_slice(), &[a, b]);
        stack.apply(&ScopeStackOp::Clear(ClearAmount::All));
        assert!(stack.as_slice().is_empty());
        stack.apply(&ScopeStackOp::Restore);
        stack.apply(&ScopeStackOp::Pop(5));
        assert!(stack.as_slice().is_empty());
    }
}
