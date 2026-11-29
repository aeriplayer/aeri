//! A hand-written parser for formats (ADR 0042).
//!
//! One pass over the text, with open sections on an explicit stack, so no input can overflow
//! the call stack. The parser never indexes the text: it moves by whole characters and reads
//! with `get`, so it cannot split a character or panic.

use std::mem;
use std::ops::Range;

use crate::MAX_DEPTH;
use crate::error::{ParseError, ParseErrorKind};
use crate::tree::{Expr, Field, Node};

const A_TERM: &str = "a field, a string or a number";
const AN_END: &str = "`}` or `??`";

pub(crate) fn parse(source: &str) -> Result<Box<[Node]>, ParseError> {
    Parser { source, pos: 0 }.format()
}

/// A section that has been opened and not yet closed.
struct Open {
    /// Where its `[` is.
    at: usize,
    /// What came before it at the level it was opened in.
    parent: Vec<Node>,
}

struct Parser<'a> {
    source: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        self.source.get(self.pos..).unwrap_or_default()
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.pos += character.len_utf8();
        Some(character)
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    /// The bytes of the character at `at`.
    fn character_at(&self, at: usize) -> Range<usize> {
        let width = self
            .source
            .get(at..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8);
        at..at + width
    }

    fn error_at(&self, at: usize, kind: ParseErrorKind) -> ParseError {
        ParseError {
            span: self.character_at(at),
            kind,
        }
    }

    fn format(mut self) -> Result<Box<[Node]>, ParseError> {
        let mut open: Vec<Open> = Vec::new();
        let mut nodes: Vec<Node> = Vec::new();
        let mut text = String::new();

        while let Some(character) = self.peek() {
            let at = self.pos;
            let rest = self.rest();
            match character {
                '{' if rest.starts_with("{{") => {
                    text.push('{');
                    self.pos += 2;
                }
                '}' if rest.starts_with("}}") => {
                    text.push('}');
                    self.pos += 2;
                }
                '[' | ']' if open.is_empty() && rest.chars().nth(1) == Some(character) => {
                    text.push(character);
                    self.pos += 2;
                }
                '{' => {
                    flush(&mut text, &mut nodes);
                    self.pos += 1;
                    nodes.push(Node::Expr(self.expression(at)?));
                }
                '}' => return Err(self.error_at(at, ParseErrorKind::UnmatchedCloseBrace)),
                '[' => {
                    if open.len() >= MAX_DEPTH {
                        return Err(self.error_at(at, ParseErrorKind::TooDeep));
                    }
                    flush(&mut text, &mut nodes);
                    self.pos += 1;
                    open.push(Open {
                        at,
                        parent: mem::take(&mut nodes),
                    });
                }
                ']' => {
                    let Some(Open { at: opened, parent }) = open.pop() else {
                        return Err(self.error_at(at, ParseErrorKind::UnmatchedCloseBracket));
                    };
                    flush(&mut text, &mut nodes);
                    self.pos += 1;
                    let inside = mem::replace(&mut nodes, parent);
                    if !inside.iter().any(|node| matches!(node, Node::Expr(_))) {
                        return Err(ParseError {
                            span: opened..self.pos,
                            kind: ParseErrorKind::SectionWithoutExpression,
                        });
                    }
                    nodes.push(Node::Section(inside.into_boxed_slice()));
                }
                _ => {
                    text.push(character);
                    self.pos += character.len_utf8();
                }
            }
        }

        if let Some(Open { at, .. }) = open.last() {
            return Err(self.error_at(*at, ParseErrorKind::UnclosedSection));
        }
        flush(&mut text, &mut nodes);
        Ok(nodes.into_boxed_slice())
    }

    /// What is between a pair of braces, with the opening `{` at `open` already consumed.
    fn expression(&mut self, open: usize) -> Result<Expr, ParseError> {
        self.skip_whitespace();
        if self.peek() == Some('}') {
            self.bump();
            return Err(ParseError {
                span: open..self.pos,
                kind: ParseErrorKind::EmptyExpression,
            });
        }

        let first = self.term(open)?;
        let mut alternatives = Vec::new();
        loop {
            self.skip_whitespace();
            match self.peek() {
                None => return Err(self.error_at(open, ParseErrorKind::UnclosedBrace)),
                Some('}') => {
                    self.bump();
                    break;
                }
                Some(_) if self.rest().starts_with("??") => {
                    self.pos += 2;
                    self.skip_whitespace();
                    alternatives.push(self.term(open)?);
                }
                Some(_) => {
                    return Err(self.error_at(self.pos, ParseErrorKind::Expected(AN_END)));
                }
            }
        }

        if alternatives.is_empty() {
            return Ok(first);
        }
        alternatives.insert(0, first);
        Ok(Expr::Or(alternatives.into_boxed_slice()))
    }

    fn term(&mut self, open: usize) -> Result<Expr, ParseError> {
        let start = self.pos;
        match self.peek() {
            None => Err(self.error_at(open, ParseErrorKind::UnclosedBrace)),
            Some('"') => self.string(),
            Some('`') => self.quoted_name(),
            Some(character)
                if character.is_ascii_digit()
                    || (character == '-'
                        && self
                            .rest()
                            .chars()
                            .nth(1)
                            .is_some_and(|c| c.is_ascii_digit())) =>
            {
                self.number()
            }
            Some(character) if character.is_ascii_alphabetic() || character == '_' => {
                self.name_or_call()
            }
            Some(_) => Err(self.error_at(start, ParseErrorKind::Expected(A_TERM))),
        }
    }

    fn number(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.bump();
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        let span = start..self.pos;
        self.source
            .get(span.clone())
            .and_then(|digits| digits.parse().ok())
            .map(Expr::Number)
            .ok_or(ParseError {
                span,
                kind: ParseErrorKind::NumberTooLarge,
            })
    }

    fn string(&mut self) -> Result<Expr, ParseError> {
        let open = self.pos;
        self.bump();
        let mut value = String::new();
        loop {
            match self.bump() {
                None => return Err(self.error_at(open, ParseErrorKind::UnclosedString)),
                Some('"') => return Ok(Expr::Text(value.into_boxed_str())),
                Some('\\') => {
                    let backslash = self.pos - 1;
                    match self.bump() {
                        Some(escaped @ ('"' | '\\')) => value.push(escaped),
                        Some(other) => {
                            return Err(ParseError {
                                span: backslash..self.pos,
                                kind: ParseErrorKind::InvalidEscape(other),
                            });
                        }
                        None => return Err(self.error_at(open, ParseErrorKind::UnclosedString)),
                    }
                }
                Some(character) => value.push(character),
            }
        }
    }

    fn quoted_name(&mut self) -> Result<Expr, ParseError> {
        let open = self.pos;
        self.bump();
        let mut name = String::new();
        loop {
            match self.bump() {
                None => return Err(self.error_at(open, ParseErrorKind::UnclosedBacktick)),
                Some('`') if self.peek() == Some('`') => {
                    self.bump();
                    name.push('`');
                }
                Some('`') => break,
                Some(character) => name.push(character),
            }
        }
        if name.is_empty() {
            return Err(ParseError {
                span: open..self.pos,
                kind: ParseErrorKind::EmptyFieldName,
            });
        }
        Ok(Expr::Field(Field::resolve(&name)))
    }

    /// A bare name, or a call, which no function exists for yet.
    fn name_or_call(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.bump();
        }
        let name = self.source.get(start..self.pos).unwrap_or_default();
        if self.peek() == Some('(') {
            return Err(ParseError {
                span: start..self.pos,
                kind: ParseErrorKind::UnknownFunction(name.into()),
            });
        }
        Ok(Expr::Field(Field::resolve(name)))
    }
}

/// Moves the literal text gathered so far into `nodes`.
fn flush(text: &mut String, nodes: &mut Vec<Node>) {
    if !text.is_empty() {
        nodes.push(Node::Text(mem::take(text).into_boxed_str()));
    }
}

#[cfg(test)]
mod tests;
