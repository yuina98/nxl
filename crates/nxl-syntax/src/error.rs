//! A diagnostic that a pass produced. Rendering lives in the driver, so the syntax crate
//! only carries the location and the message.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub start: u32,
    pub end: u32,
    pub message: String,
}

impl ParseError {
    pub fn new(start: u32, end: u32, message: impl Into<String>) -> ParseError {
        ParseError {
            start,
            end,
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.start, self.end, self.message)
    }
}
