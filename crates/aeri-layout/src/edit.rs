//! Changes to a layout, made to the table of its file.

use std::num::NonZeroU32;

use toml::{Table, Value};

/// Makes `sizes` the sizes of the split at `place`, the positions in `children` to take from the
/// root, of the layout in `file`. Nothing changes when no split with that many panes is there.
pub fn resize(file: &mut Table, place: &[usize], sizes: &[NonZeroU32]) {
    let mut node = file.get_mut("root");
    for &child in place {
        node = node
            .and_then(|node| node.get_mut("children"))
            .and_then(|children| children.get_mut(child));
    }
    let held = node.and_then(|node| node.get_mut("sizes"));
    if let Some(Value::Array(held)) = held
        && held.len() == sizes.len()
    {
        *held = sizes
            .iter()
            .map(|size| Value::Integer(size.get().into()))
            .collect();
    }
}

#[cfg(test)]
mod tests;
