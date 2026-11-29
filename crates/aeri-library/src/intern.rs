//! Sharing equal strings (ADR 0008).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aeri_core::Keyed;

/// Hands out one allocation per distinct string, and one folded key per distinct value.
#[derive(Debug, Default)]
pub(crate) struct Interner {
    strings: HashSet<Arc<str>>,
    keyed: HashMap<Arc<str>, Keyed>,
}

impl Interner {
    pub(crate) fn intern(&mut self, text: &str) -> Arc<str> {
        if let Some(shared) = self.strings.get(text) {
            return Arc::clone(shared);
        }
        let shared: Arc<str> = Arc::from(text);
        self.strings.insert(Arc::clone(&shared));
        shared
    }

    /// A tag value with its key (ADR 0043): each distinct value is folded once, however many
    /// tracks hold it.
    pub(crate) fn keyed(&mut self, text: &str) -> Keyed {
        if let Some(keyed) = self.keyed.get(text) {
            return keyed.clone();
        }
        let value = self.intern(text);
        let keyed = Keyed::new(Arc::clone(&value));
        self.keyed.insert(value, keyed.clone());
        keyed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_strings_share_one_allocation() {
        let mut interner = Interner::default();

        let first = interner.intern("Radiohead");
        let second = interner.intern("Radiohead");
        let other = interner.intern("Portishead");

        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&first, &other));
        assert_eq!(&*other, "Portishead");
    }

    #[test]
    fn a_value_is_folded_once_and_its_key_is_shared() {
        let mut interner = Interner::default();

        let first = interner.keyed("Mgła");
        let second = interner.keyed("Mgła");

        assert!(Arc::ptr_eq(first.key(), second.key()));
        assert!(Arc::ptr_eq(first.value(), second.value()));
        assert_eq!(&**first.key(), "mgla");
        assert!(Arc::ptr_eq(first.value(), &interner.intern("Mgła")));
    }
}
