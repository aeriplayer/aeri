use std::io;
use std::path::PathBuf;

use aeri_core::FieldName;

use crate::write::WriteError;

/// Every variant, and beside each the same with one thing changed at a time.
fn errors() -> Vec<WriteError> {
    let [a, b] = ["a", "b"].map(PathBuf::from);
    let [x, y] = ["X", "Y"].map(FieldName::from);
    let io = |path: &PathBuf, source: io::Error| WriteError::Io {
        path: path.clone(),
        source,
    };
    let mut errors = vec![
        io(&a, io::Error::from_raw_os_error(1)),
        io(&b, io::Error::from_raw_os_error(1)),
        io(&a, io::Error::from_raw_os_error(2)),
        io(&a, io::ErrorKind::NotFound.into()),
        io(&a, io::ErrorKind::TimedOut.into()),
    ];
    for path in [&a, &b] {
        errors.push(WriteError::Changed { path: path.clone() });
        errors.push(WriteError::Unsupported { path: path.clone() });
    }
    for (path, text) in [(&a, "one"), (&b, "one"), (&a, "two")] {
        let (path, text): (PathBuf, Box<str>) = (path.clone(), text.into());
        errors.push(WriteError::NotStrict {
            path: path.clone(),
            reason: text.clone(),
        });
        errors.push(WriteError::Encode {
            path: path.clone(),
            reason: text.clone(),
        });
        errors.push(WriteError::WouldLose { path, what: text });
    }
    for (path, field) in [(&a, &x), (&b, &x), (&a, &y)] {
        let (path, field) = (path.clone(), field.clone());
        errors.push(WriteError::ReadersDiffer {
            path: path.clone(),
            field: field.clone(),
        });
        errors.push(WriteError::ReadBack {
            path: path.clone(),
            field: field.clone(),
        });
        errors.push(WriteError::OneValueOnly {
            path,
            field,
            count: 2,
        });
    }
    errors.push(WriteError::OneValueOnly {
        path: a,
        field: x,
        count: 3,
    });
    errors
}

#[test]
fn an_error_equals_only_one_that_says_the_same_of_the_same_file() {
    let (errors, again) = (errors(), errors());

    for (at, error) in errors.iter().enumerate() {
        for (other_at, other) in again.iter().enumerate() {
            assert_eq!(error == other, at == other_at, "{error:?} and {other:?}");
        }
    }
}
