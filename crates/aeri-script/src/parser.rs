//! A hand-written parser for formats (ADR 0042).
//!
//! One pass over the text, with open sections on an explicit stack, so no input can overflow
//! the call stack. The parser never indexes the text: it moves by whole characters and reads
//! with `get`, so it cannot split a character or panic.

use std::mem;
use std::ops::Range;

use crate::MAX_DEPTH;
use crate::error::{ParseError, ParseErrorKind};
use crate::fallbacks::Fallbacks;
use crate::function::Function;
use aeri_core::FieldName;

use crate::tree::{Expr, Field, Node};

const A_TERM: &str = "a field, a string or a number";
const A_TAG_NAME: &str = "a field name";
const AFTER_TAG_NAME: &str = "`)` after the field name";
const AN_END: &str = "`}` or `??`";
const AN_ARGUMENT_END: &str = "`,`, `)` or `??`";

pub(crate) fn parse(source: &str, fallbacks: &Fallbacks) -> Result<Box<[Node]>, ParseError> {
    Parser {
        source,
        pos: 0,
        calls: 0,
        fallbacks,
    }
    .format()
}

pub(crate) fn parse_key(source: &str, fallbacks: &Fallbacks) -> Result<Expr, ParseError> {
    Parser {
        source,
        pos: 0,
        calls: 0,
        fallbacks,
    }
    .whole_key()
}

pub(crate) fn parse_query(
    source: &str,
    fallbacks: &Fallbacks,
) -> Result<crate::query::Parsed, ParseError> {
    Parser {
        source,
        pos: 0,
        calls: 0,
        fallbacks,
    }
    .query()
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
    /// How many calls enclose the position.
    calls: usize,
    fallbacks: &'a Fallbacks,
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

    /// An error at the character here, or an empty span at the end of the text.
    fn error_here(&self, kind: ParseErrorKind) -> ParseError {
        if self.peek().is_none() {
            return ParseError {
                span: self.pos..self.pos,
                kind,
            };
        }
        self.error_at(self.pos, kind)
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

        let expression = self.alternatives(open)?;
        self.skip_whitespace();
        match self.peek() {
            Some('}') => {
                self.bump();
                Ok(expression)
            }
            Some(_) => Err(self.error_at(self.pos, ParseErrorKind::Expected(AN_END))),
            None => Err(self.error_at(open, ParseErrorKind::UnclosedBrace)),
        }
    }

    /// `term ?? term ?? …`, up to but not including whatever follows it. `open` is where the
    /// enclosing `{` is, which an end of text is reported against.
    fn alternatives(&mut self, open: usize) -> Result<Expr, ParseError> {
        let mut terms = vec![self.term(open)?];
        loop {
            self.skip_whitespace();
            if !self.rest().starts_with("??") {
                break;
            }
            self.pos += 2;
            self.skip_whitespace();
            terms.push(self.term(open)?);
        }
        match <[Expr; 1]>::try_from(terms) {
            Ok([only]) => Ok(only),
            Err(terms) => Ok(Expr::Or(flatten(terms))),
        }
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
                self.name_or_call(open)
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
        self.string_text()
            .map(|text| Expr::Text(text.into_boxed_str()))
    }

    /// A string literal's text, with its escapes resolved.
    fn string_text(&mut self) -> Result<String, ParseError> {
        let open = self.pos;
        self.bump();
        let mut value = String::new();
        loop {
            match self.bump() {
                None => return Err(self.error_at(open, ParseErrorKind::UnclosedString)),
                Some('"') => return Ok(value),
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

    fn quoted_name_text(&mut self) -> Result<String, ParseError> {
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
        Ok(name)
    }

    fn quoted_name(&mut self) -> Result<Expr, ParseError> {
        let name = self.quoted_name_text()?;
        Ok(self.fallbacks.resolve(&name))
    }

    /// A bare name, or a call.
    fn name_or_call(&mut self, open: usize) -> Result<Expr, ParseError> {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.bump();
        }
        let name = self.source.get(start..self.pos).unwrap_or_default();
        if self.peek() != Some('(') {
            return Ok(self.fallbacks.resolve(name));
        }
        if name.eq_ignore_ascii_case("raw") {
            return self.raw();
        }
        let Some(function) = Function::from_name(name) else {
            return Err(ParseError {
                span: start..self.pos,
                kind: ParseErrorKind::UnknownFunction(name.into()),
            });
        };
        self.call(function, start, open)
    }

    /// `raw(name)`: exactly the tag called `name`, whatever chain or property the name has. The
    /// cursor is at the `(`.
    fn raw(&mut self) -> Result<Expr, ParseError> {
        self.bump();
        self.skip_whitespace();
        let name = match self.peek() {
            Some('`') => self.quoted_name_text()?,
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    self.bump();
                }
                self.source
                    .get(start..self.pos)
                    .unwrap_or_default()
                    .to_owned()
            }
            _ => return Err(self.error_here(ParseErrorKind::Expected(A_TAG_NAME))),
        };
        self.skip_whitespace();
        if self.peek() != Some(')') {
            return Err(self.error_here(ParseErrorKind::Expected(AFTER_TAG_NAME)));
        }
        self.bump();
        Ok(Expr::Field(Field::Tag(FieldName::from(name.as_str()))))
    }

    /// The arguments of a call to `function`, whose name begins at `start` and whose `(` is next.
    fn call(&mut self, function: Function, start: usize, open: usize) -> Result<Expr, ParseError> {
        if self.calls >= MAX_DEPTH {
            return Err(ParseError {
                span: start..self.pos,
                kind: ParseErrorKind::TooDeep,
            });
        }
        let paren = self.pos;
        self.bump();
        self.calls += 1;
        let mut args = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(')') {
            self.bump();
        } else {
            loop {
                if self.peek().is_none() {
                    return Err(self.error_at(paren, ParseErrorKind::UnclosedParenthesis));
                }
                args.push(self.alternatives(open)?);
                self.skip_whitespace();
                let at = self.pos;
                match self.bump() {
                    Some(',') => self.skip_whitespace(),
                    Some(')') => break,
                    Some(_) => {
                        return Err(self.error_at(at, ParseErrorKind::Expected(AN_ARGUMENT_END)));
                    }
                    None => return Err(self.error_at(paren, ParseErrorKind::UnclosedParenthesis)),
                }
            }
        }
        self.calls -= 1;
        let arity = function.arity();
        if !arity.accepts(args.len()) {
            return Err(ParseError {
                span: start..self.pos,
                kind: ParseErrorKind::Arity {
                    function: function.name(),
                    min: arity.min,
                    max: arity.max,
                    found: args.len(),
                },
            });
        }
        Ok(Expr::Call(function, args.into_boxed_slice()))
    }
}

/// `terms` with any alternative that is itself a chain of alternatives (a name with a fallback
/// chain) spliced in: `??` is associative, and printing the result must parse back to it.
fn flatten(terms: Vec<Expr>) -> Box<[Expr]> {
    let mut flat = Vec::with_capacity(terms.len());
    for term in terms {
        match term {
            Expr::Or(inner) => flat.extend(inner),
            other => flat.push(other),
        }
    }
    flat.into_boxed_slice()
}

/// Moves the literal text gathered so far into `nodes`.
fn flush(text: &mut String, nodes: &mut Vec<Node>) {
    if !text.is_empty() {
        nodes.push(Node::Text(mem::take(text).into_boxed_str()));
    }
}

mod query;

#[cfg(test)]
mod tests;
