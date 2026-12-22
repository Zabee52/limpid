use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Syntax,
    Render,
    /// The render used up its budget. Whoever isolates failures must not retry on the same budget.
    Limit,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: Kind,
    pub message: String,
    pub template: Arc<str>,
    /// 1-based; 0 until the node that failed fills it in.
    pub line: u32,
}

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Error { kind, message: message.into(), template: "".into(), line: 0 }
    }
    pub fn render(message: impl Into<String>) -> Self {
        Self::new(Kind::Render, message)
    }
    pub(crate) fn limit(what: &str) -> Self {
        Self::new(Kind::Limit, format!("{what} limit reached"))
    }
    pub(crate) fn at(mut self, template: &Arc<str>, line: u32) -> Self {
        if self.line == 0 {
            self.line = line;
            self.template = template.clone();
        }
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.template, self.line, self.message)
    }
}

impl std::error::Error for Error {}
