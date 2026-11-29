//! The functions a format can call, resolved by name when the format is parsed.

/// How many arguments a function takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Arity {
    pub(crate) min: usize,
    pub(crate) max: Option<usize>,
}

impl Arity {
    const fn exactly(count: usize) -> Self {
        Self {
            min: count,
            max: Some(count),
        }
    }

    const fn between(min: usize, max: usize) -> Self {
        Self {
            min,
            max: Some(max),
        }
    }

    const fn at_least(min: usize) -> Self {
        Self { min, max: None }
    }

    pub(crate) fn accepts(self, count: usize) -> bool {
        count >= self.min && self.max.is_none_or(|max| count <= max)
    }
}

/// A function of `docs/SCRIPTING.md`, except `raw`, which needs the fallback table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Function {
    If,
    And,
    Or,
    Not,
    Eq,
    Gt,
    Lt,
    Join,
    First,
    Nth,
    Count,
    Upper,
    Lower,
    Caps,
    Trim,
    Left,
    Right,
    Pad,
    PadLeft,
    Replace,
    Len,
    StripPrefix,
    SwapPrefix,
    Abbr,
    Num,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Min,
    Max,
    Year,
    Month,
    Day,
}

impl Function {
    pub(crate) const ALL: [Self; 35] = [
        Self::If,
        Self::And,
        Self::Or,
        Self::Not,
        Self::Eq,
        Self::Gt,
        Self::Lt,
        Self::Join,
        Self::First,
        Self::Nth,
        Self::Count,
        Self::Upper,
        Self::Lower,
        Self::Caps,
        Self::Trim,
        Self::Left,
        Self::Right,
        Self::Pad,
        Self::PadLeft,
        Self::Replace,
        Self::Len,
        Self::StripPrefix,
        Self::SwapPrefix,
        Self::Abbr,
        Self::Num,
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Mod,
        Self::Min,
        Self::Max,
        Self::Year,
        Self::Month,
        Self::Day,
    ];

    /// The name a script writes, in lower case.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::If => "if",
            Self::And => "and",
            Self::Or => "or",
            Self::Not => "not",
            Self::Eq => "eq",
            Self::Gt => "gt",
            Self::Lt => "lt",
            Self::Join => "join",
            Self::First => "first",
            Self::Nth => "nth",
            Self::Count => "count",
            Self::Upper => "upper",
            Self::Lower => "lower",
            Self::Caps => "caps",
            Self::Trim => "trim",
            Self::Left => "left",
            Self::Right => "right",
            Self::Pad => "pad",
            Self::PadLeft => "pad_left",
            Self::Replace => "replace",
            Self::Len => "len",
            Self::StripPrefix => "strip_prefix",
            Self::SwapPrefix => "swap_prefix",
            Self::Abbr => "abbr",
            Self::Num => "num",
            Self::Add => "add",
            Self::Sub => "sub",
            Self::Mul => "mul",
            Self::Div => "div",
            Self::Mod => "mod",
            Self::Min => "min",
            Self::Max => "max",
            Self::Year => "year",
            Self::Month => "month",
            Self::Day => "day",
        }
    }

    /// The function called `name`, ignoring case.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|function| function.name().eq_ignore_ascii_case(name))
    }

    pub(crate) const fn arity(self) -> Arity {
        match self {
            Self::Not
            | Self::First
            | Self::Count
            | Self::Upper
            | Self::Lower
            | Self::Caps
            | Self::Trim
            | Self::Len
            | Self::Abbr
            | Self::Year
            | Self::Month
            | Self::Day => Arity::exactly(1),
            Self::Eq
            | Self::Gt
            | Self::Lt
            | Self::Nth
            | Self::Left
            | Self::Right
            | Self::Num
            | Self::Add
            | Self::Sub
            | Self::Mul
            | Self::Div
            | Self::Mod
            | Self::Min
            | Self::Max => Arity::exactly(2),
            Self::Replace => Arity::exactly(3),
            Self::If | Self::Join | Self::Pad | Self::PadLeft => Arity::between(2, 3),
            Self::And | Self::Or | Self::StripPrefix | Self::SwapPrefix => Arity::at_least(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_unique_lower_case_and_found_again() {
        for function in Function::ALL {
            let name = function.name();
            assert_eq!(name, name.to_ascii_lowercase());
            assert_eq!(Function::from_name(name), Some(function));
            assert_eq!(
                Function::from_name(&name.to_ascii_uppercase()),
                Some(function)
            );
        }
        let mut names: Vec<_> = Function::ALL
            .iter()
            .map(|function| function.name())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Function::ALL.len());
    }

    #[test]
    fn a_name_that_is_no_function_is_not_found() {
        assert_eq!(Function::from_name("shout"), None);
        assert_eq!(Function::from_name("raw"), None);
        assert_eq!(Function::from_name(""), None);
    }

    #[test]
    fn arity_accepts_exactly_its_range() {
        let two = Arity::exactly(2);
        assert!(!two.accepts(1) && two.accepts(2) && !two.accepts(3));
        let range = Arity::between(2, 3);
        assert!(!range.accepts(1) && range.accepts(2) && range.accepts(3) && !range.accepts(4));
        let open = Arity::at_least(1);
        assert!(!open.accepts(0) && open.accepts(1) && open.accepts(500));
    }

    #[test]
    fn the_arities_follow_the_documented_signatures() {
        let a = |function: Function| function.arity();
        assert_eq!(a(Function::If), Arity::between(2, 3));
        assert_eq!(a(Function::Replace), Arity::exactly(3));
        assert_eq!(a(Function::Upper), Arity::exactly(1));
        assert_eq!(a(Function::Left), Arity::exactly(2));
        assert_eq!(a(Function::And), Arity::at_least(1));
        assert_eq!(a(Function::StripPrefix), Arity::at_least(1));
        assert_eq!(a(Function::Pad), Arity::between(2, 3));
        assert_eq!(a(Function::Join), Arity::between(2, 3));
    }
}
