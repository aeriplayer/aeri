//! A parsed format.

use std::fmt::{self, Write as _};

use crate::error::ParseError;
use crate::fallbacks::Fallbacks;
use crate::parser;
use crate::tree::{Expr, Field, Node};

/// A format such as `[{artist} — ]{title}`, parsed once.
///
/// Its [`Display`](fmt::Display) form is its canonical text: a tag is written `raw(NAME)`, so the
/// text parses back to an equal format whatever fallback table it is parsed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    pub(crate) nodes: Box<[Node]>,
}

impl Format {
    /// Parses `source`, a bare field name standing for its chain in `fallbacks`.
    ///
    /// # Errors
    ///
    /// [`ParseError`], with the bytes of `source` it is about.
    pub fn parse(source: &str, fallbacks: &Fallbacks) -> Result<Self, ParseError> {
        parser::parse(source, fallbacks).map(|nodes| Self { nodes })
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_nodes(f, &self.nodes)
    }
}

fn write_nodes(f: &mut fmt::Formatter<'_>, nodes: &[Node]) -> fmt::Result {
    for node in nodes {
        match node {
            Node::Text(text) => write_text(f, text)?,
            Node::Expr(expr) => {
                f.write_char('{')?;
                write_expr(f, expr)?;
                f.write_char('}')?;
            }
            Node::Section(inside) => {
                f.write_char('[')?;
                write_nodes(f, inside)?;
                f.write_char(']')?;
            }
        }
    }
    Ok(())
}

/// A delimiter or a backslash in text is written after a backslash.
fn write_text(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    for character in text.chars() {
        if matches!(character, '{' | '}' | '[' | ']' | '\\') {
            f.write_char('\\')?;
        }
        f.write_char(character)?;
    }
    Ok(())
}

pub(crate) fn write_expr(f: &mut fmt::Formatter<'_>, expr: &Expr) -> fmt::Result {
    match expr {
        Expr::Field(Field::Property(property)) => f.write_str(property.name()),
        Expr::Field(Field::Tag(name)) => {
            f.write_str("raw(")?;
            write_name(f, name.as_str())?;
            f.write_char(')')
        }
        Expr::Text(text) => {
            f.write_char('"')?;
            for character in text.chars() {
                if matches!(character, '"' | '\\') {
                    f.write_char('\\')?;
                }
                f.write_char(character)?;
            }
            f.write_char('"')
        }
        Expr::Number(number) => write!(f, "{number}"),
        Expr::Or(terms) => write_list(f, terms, " ?? "),
        Expr::Call(function, args) => {
            f.write_str(function.name())?;
            f.write_char('(')?;
            write_list(f, args, ", ")?;
            f.write_char(')')
        }
    }
}

fn write_list(f: &mut fmt::Formatter<'_>, exprs: &[Expr], separator: &str) -> fmt::Result {
    for (index, expr) in exprs.iter().enumerate() {
        if index > 0 {
            f.write_str(separator)?;
        }
        write_expr(f, expr)?;
    }
    Ok(())
}

/// A name as it was spelled, in backticks when it is not a plain identifier.
fn write_name(f: &mut fmt::Formatter<'_>, name: &str) -> fmt::Result {
    let mut characters = name.chars();
    let plain = characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|rest| rest.is_ascii_alphanumeric() || rest == '_');
    if plain {
        return f.write_str(name);
    }
    f.write_char('`')?;
    for character in name.chars() {
        f.write_char(character)?;
        if character == '`' {
            f.write_char('`')?;
        }
    }
    f.write_char('`')
}
