use std::num::NonZeroU32;

use aeri_layout::Axis;

use super::{Extent, shown_page};

fn weights(values: &[u32]) -> Vec<NonZeroU32> {
    values
        .iter()
        .map(|value| NonZeroU32::new(*value).expect("non-zero"))
        .collect()
}

const WINDOW: Extent = Extent {
    width: 900,
    height: 600,
};

#[test]
fn a_row_is_measured_by_its_width_and_a_column_by_its_height() {
    assert_eq!(WINDOW.along(Axis::Row), 900);
    assert_eq!(WINDOW.along(Axis::Column), 600);
}

#[test]
fn a_row_divides_the_width_and_keeps_the_height() {
    assert_eq!(
        WINDOW.divided(Axis::Row, &weights(&[1, 2])),
        [
            Extent {
                width: 300,
                height: 600
            },
            Extent {
                width: 600,
                height: 600
            },
        ]
    );
}

#[test]
fn a_column_divides_the_height_and_keeps_the_width() {
    assert_eq!(
        WINDOW.divided(Axis::Column, &weights(&[1, 1])),
        [
            Extent {
                width: 900,
                height: 300
            },
            Extent {
                width: 900,
                height: 300
            },
        ]
    );
}

#[test]
fn a_stack_shows_the_page_chosen_while_it_is_there_and_the_first_otherwise() {
    assert_eq!(shown_page(None, 3), 0);
    assert_eq!(shown_page(Some(2), 3), 2);
    assert_eq!(shown_page(Some(3), 3), 0);
    assert_eq!(shown_page(Some(7), 3), 0);
    assert_eq!(shown_page(Some(0), 0), 0);
}
