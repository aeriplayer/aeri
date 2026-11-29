//! The query half of the parser (ADR 0042). A query is read by recursive descent, whose depth the
//! parentheses bound.

use std::num::NonZeroUsize;

use aeri_core::fold;

use super::Parser;
use crate::MAX_DEPTH;
use crate::error::{ParseError, ParseErrorKind};
use crate::query::{Comparison, Filter, Parsed, Sort};
use crate::tree::{Expr, Field};

const A_TERM: &str = "a word, a phrase, `key:value` or a group";
const A_VALUE: &str = "a value after the colon";
const A_FIELD: &str = "a field name or a `{…}` expression";
const A_WHOLE_NUMBER: &str = "a whole number";
const A_POSITIVE_NUMBER: &str = "a whole number above zero";
const SOMETHING_TO_MATCH: &str = "text with something in it once case and accents are ignored";

enum Directive {
    Sort,
    Limit,
}

impl<'a> Parser<'a> {
    pub(super) fn query(mut self) -> Result<Parsed, ParseError> {
        let mut clauses = Vec::new();
        let mut sorts = Vec::new();
        let mut limit = None;
        loop {
            self.skip_whitespace();
            match self.peek() {
                None => break,
                Some(')') => {
                    return Err(self.error_here(ParseErrorKind::UnmatchedCloseParenthesis));
                }
                Some(_) => {}
            }
            match self.directive_ahead() {
                Some((Directive::Sort, length)) => {
                    self.pos += length;
                    sorts.push(self.sort()?);
                }
                Some((Directive::Limit, length)) => {
                    let start = self.pos;
                    self.pos += length;
                    let number = self.limit()?;
                    if limit.replace(number).is_some() {
                        return Err(ParseError {
                            span: start..self.pos,
                            kind: ParseErrorKind::DuplicateLimit,
                        });
                    }
                }
                None => clauses.push(self.or(0)?),
            }
        }
        Ok(Parsed {
            filter: Filter::and(clauses),
            sorts: sorts.into_boxed_slice(),
            limit,
        })
    }

    /// A key and nothing else: a field name or a `{…}` expression.
    pub(super) fn whole_key(mut self) -> Result<Expr, ParseError> {
        self.skip_whitespace();
        let key = self.key()?;
        self.skip_whitespace();
        if self.peek().is_some() {
            return Err(self.error_here(ParseErrorKind::Expected("the end of the key")));
        }
        Ok(key)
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

    /// The length of the identifier at the cursor: letters, digits and underscores, starting with
    /// a letter or an underscore.
    fn identifier_length(&self) -> usize {
        let rest = self.rest();
        let mut characters = rest.chars();
        if !characters
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        {
            return 0;
        }
        rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len())
    }

    /// The directive whose `name:` is at the cursor, and the length of `name:`.
    fn directive_ahead(&self) -> Option<(Directive, usize)> {
        let length = self.identifier_length();
        let name = self.rest().get(..length)?;
        if self.rest().get(length..)?.starts_with(':') {
            if name.eq_ignore_ascii_case("sort") {
                return Some((Directive::Sort, length + 1));
            }
            if name.eq_ignore_ascii_case("limit") {
                return Some((Directive::Limit, length + 1));
            }
        }
        None
    }

    /// Whether `OR` is next, as a word of its own.
    fn or_ahead(&self) -> bool {
        self.rest().starts_with("OR")
            && self
                .rest()
                .get(2..)
                .and_then(|after| after.chars().next())
                .is_none_or(is_delimiter)
    }

    /// `unary { OR unary }`.
    fn or(&mut self, depth: usize) -> Result<Filter, ParseError> {
        let mut items = vec![self.unary(depth)?];
        loop {
            self.skip_whitespace();
            if !self.or_ahead() {
                break;
            }
            self.pos += 2;
            items.push(self.unary(depth)?);
        }
        Ok(Filter::or(items))
    }

    fn unary(&mut self, depth: usize) -> Result<Filter, ParseError> {
        self.skip_whitespace();
        if self.peek() == Some('-') {
            self.bump();
            if self
                .peek()
                .is_none_or(|c| is_delimiter(c) && c != '(' && c != '"')
            {
                return Err(self.error_here(ParseErrorKind::Expected(A_TERM)));
            }
            return Ok(Filter::Not(Box::new(self.atom(depth)?)));
        }
        self.atom(depth)
    }

    fn atom(&mut self, depth: usize) -> Result<Filter, ParseError> {
        let at = self.pos;
        match self.peek() {
            None | Some(')' | '-') => Err(self.error_here(ParseErrorKind::Expected(A_TERM))),
            Some('(') => self.group(depth),
            Some('"') => {
                let text = self.quoted()?;
                self.needle(&text, at).map(Filter::Words)
            }
            Some('{') => {
                self.bump();
                let key = self.expression(at)?;
                if self.peek() != Some(':') {
                    return Err(self.error_here(ParseErrorKind::Expected("`:` after a key")));
                }
                self.bump();
                self.matcher(key)
            }
            Some(_) => self.word_or_pair(),
        }
    }

    fn group(&mut self, depth: usize) -> Result<Filter, ParseError> {
        let open = self.pos;
        if depth >= MAX_DEPTH {
            return Err(self.error_at(open, ParseErrorKind::TooDeep));
        }
        self.bump();
        let mut items = Vec::new();
        loop {
            self.skip_whitespace();
            match self.peek() {
                None => return Err(self.error_at(open, ParseErrorKind::UnclosedParenthesis)),
                Some(')') => {
                    self.bump();
                    break;
                }
                Some(_) => items.push(self.or(depth + 1)?),
            }
        }
        if items.is_empty() {
            return Err(ParseError {
                span: open..self.pos,
                kind: ParseErrorKind::Expected(A_TERM),
            });
        }
        Ok(Filter::and(items))
    }

    /// A bare word, or `key:value`.
    fn word_or_pair(&mut self) -> Result<Filter, ParseError> {
        let start = self.pos;
        let length = self.identifier_length();
        let after = self.rest().get(length..).unwrap_or_default();
        if length > 0 && after.starts_with(':') {
            if self.directive_ahead().is_some() {
                return Err(ParseError {
                    span: start..start + length + 1,
                    kind: ParseErrorKind::DirectiveNotAllowed,
                });
            }
            let name = self.rest().get(..length).unwrap_or_default().to_owned();
            self.pos += length + 1;
            if name.eq_ignore_ascii_case("has") {
                return self.key().map(Filter::Has);
            }
            return self.matcher(Expr::Field(Field::resolve(&name)));
        }

        let word = self.word();
        if word == "OR" {
            return Err(ParseError {
                span: start..self.pos,
                kind: ParseErrorKind::Expected(A_TERM),
            });
        }
        self.needle(word, start).map(Filter::Words)
    }

    /// What follows `key:`.
    fn matcher(&mut self, key: Expr) -> Result<Filter, ParseError> {
        let rest = self.rest();
        let operator = [
            (">=", Some(Comparison::GreaterOrEqual)),
            ("<=", Some(Comparison::LessOrEqual)),
            (">", Some(Comparison::Greater)),
            ("<", Some(Comparison::Less)),
            ("=", None),
        ]
        .into_iter()
        .find(|(symbol, _)| rest.starts_with(symbol));

        let Some((symbol, comparison)) = operator else {
            return self.plain_value(key);
        };
        self.pos += symbol.len();
        let start = self.pos;
        let text = self.value()?;
        match comparison {
            Some(comparison) => Ok(Filter::Compare(
                key,
                comparison,
                self.integer(&text, start)?,
            )),
            None => Ok(Filter::Equals(key, self.needle(&text, start)?)),
        }
    }

    /// A value with no operator: a range of whole numbers, or text to find.
    fn plain_value(&mut self, key: Expr) -> Result<Filter, ParseError> {
        let start = self.pos;
        let quoted = self.peek() == Some('"');
        let text = self.value()?;
        if !quoted
            && let Some((low, high)) = text.split_once("..")
            && let (Ok(low), Ok(high)) = (low.parse(), high.parse())
        {
            return Ok(Filter::Between(key, low, high));
        }
        Ok(Filter::Contains(key, self.needle(&text, start)?))
    }

    /// A quoted string or a word, which must not be empty.
    fn value(&mut self) -> Result<String, ParseError> {
        if self.peek() == Some('"') {
            return self.quoted();
        }
        let word = self.word();
        if word.is_empty() {
            return Err(self.error_here(ParseErrorKind::Expected(A_VALUE)));
        }
        Ok(word.to_owned())
    }

    /// The run of characters up to the next delimiter.
    fn word(&mut self) -> &'a str {
        let rest = self.rest();
        let length = rest.find(is_delimiter).unwrap_or(rest.len());
        let start = self.pos;
        self.pos += length;
        self.source.get(start..self.pos).unwrap_or_default()
    }

    /// A string in quotes, as in a format.
    fn quoted(&mut self) -> Result<String, ParseError> {
        self.string_text()
    }

    /// `text` as a folded needle, which must have something in it.
    fn needle(&self, text: &str, at: usize) -> Result<Box<str>, ParseError> {
        let folded = fold(text);
        if folded.is_empty() {
            return Err(ParseError {
                span: at..self.pos,
                kind: ParseErrorKind::Expected(SOMETHING_TO_MATCH),
            });
        }
        Ok(folded.into())
    }

    fn integer(&self, text: &str, at: usize) -> Result<i64, ParseError> {
        text.parse().map_err(|_| ParseError {
            span: at..self.pos,
            kind: ParseErrorKind::Expected(A_WHOLE_NUMBER),
        })
    }

    /// A field name or a `{…}` expression: what `has:` and `sort:` take.
    fn key(&mut self) -> Result<Expr, ParseError> {
        if self.peek() == Some('{') {
            let open = self.pos;
            self.bump();
            return self.expression(open);
        }
        let length = self.identifier_length();
        let Some(name) = self.rest().get(..length).filter(|name| !name.is_empty()) else {
            return Err(self.error_here(ParseErrorKind::Expected(A_FIELD)));
        };
        let field = Field::resolve(name);
        self.pos += length;
        Ok(Expr::Field(field))
    }

    /// What follows `sort:`.
    fn sort(&mut self) -> Result<Sort, ParseError> {
        let descending = self.peek() == Some('-');
        if descending {
            self.bump();
        }
        Ok(Sort {
            key: self.key()?,
            descending,
        })
    }

    /// What follows `limit:`.
    fn limit(&mut self) -> Result<NonZeroUsize, ParseError> {
        let start = self.pos;
        let word = self.word();
        word.parse::<NonZeroUsize>().map_err(|_| ParseError {
            span: start..self.pos,
            kind: ParseErrorKind::Expected(A_POSITIVE_NUMBER),
        })
    }
}

/// A character that ends a word.
fn is_delimiter(character: char) -> bool {
    character.is_whitespace() || matches!(character, '(' | ')' | '"')
}
