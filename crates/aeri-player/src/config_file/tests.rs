use super::*;

fn directory() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

fn read(path: &Path) -> String {
    fs_err::read_to_string(path).expect("the file reads")
}

#[test]
fn a_first_write_that_fails_leaves_nothing() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    let error = ConfigFile::open_with(&path, "default", |_| {
        Err(io::Error::other("the disk is full"))
    })
    .expect_err("the write fails");

    assert!(matches!(error, ConfigFileError::Create { .. }), "{error:?}");
    let left: Vec<_> = fs_err::read_dir(directory.path())
        .expect("the directory reads")
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_missing_file_is_created_whole_from_the_default_in_its_directory() {
    let directory = directory();
    let path = directory.path().join("nested/aeri/config.toml");

    let file = ConfigFile::open(&path, "default\n").expect("it is created");

    assert_eq!(file.text(), "default\n");
    assert_eq!(read(&path), "default\n");
}

#[test]
fn a_file_that_is_there_is_read_and_left_as_it_is() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    fs_err::write(&path, "mine").expect("the file is written");

    let file = ConfigFile::open(&path, "default").expect("it opens");

    assert_eq!(file.text(), "mine");
    assert_eq!(read(&path), "mine");
}

#[test]
fn a_file_created_between_the_check_and_the_write_is_left_as_it_is() {
    let directory = directory();
    let path = directory.path().join("config.toml");

    let file = ConfigFile::open_with(&path, "default", |path| fs_err::write(path, "theirs"))
        .expect("theirs is read");

    assert_eq!(file.text(), "theirs");
    assert_eq!(read(&path), "theirs");
    let entries = fs_err::read_dir(directory.path())
        .expect("the directory reads")
        .count();
    assert_eq!(entries, 1, "no temporary file stays");
}

#[test]
fn a_new_file_has_the_permissions_any_new_file_gets() {
    let directory = directory();
    let plain = directory.path().join("plain");
    fs_err::write(&plain, "").expect("the file is written");
    let path = directory.path().join("config.toml");

    ConfigFile::open(&path, "default").expect("it is created");

    let mode = |path: &Path| {
        fs_err::metadata(path)
            .expect("the file is there")
            .permissions()
            .mode()
    };
    assert_eq!(mode(&path), mode(&plain));
}

#[test]
fn a_file_that_cannot_be_read_names_its_path() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    fs_err::create_dir(&path).expect("a directory in its place");

    let error = ConfigFile::open(&path, "default").expect_err("a directory is no file");

    assert!(matches!(error, ConfigFileError::Read { .. }), "{error:?}");
    assert!(
        error.to_string().contains(&path.display().to_string()),
        "{error}"
    );
}

#[test]
fn a_file_that_cannot_be_created_names_its_path() {
    let directory = directory();
    let dangling = directory.path().join("dangling");
    std::os::unix::fs::symlink(directory.path().join("nowhere"), &dangling)
        .expect("a symbolic link");
    let path = dangling.join("config.toml");

    let error = ConfigFile::open(&path, "default").expect_err("the directory cannot be made");

    assert!(matches!(error, ConfigFileError::Create { .. }), "{error:?}");
    assert!(
        error.to_string().contains(&path.display().to_string()),
        "{error}"
    );
}

#[test]
fn a_path_that_names_no_file_is_refused() {
    let error = ConfigFile::open(Path::new(""), "default").expect_err("there is no name");

    assert!(matches!(error, ConfigFileError::Create { .. }), "{error:?}");
}

#[test]
fn a_file_that_cannot_take_its_name_is_an_error() {
    let directory = directory();
    let parent = directory.path().join("aeri");
    let path = parent.join("config.toml");

    let error = ConfigFile::open_with(&path, "default", |_| fs_err::remove_dir_all(&parent))
        .expect_err("the directory is gone");

    assert!(matches!(error, ConfigFileError::Create { .. }), "{error:?}");
}

/// A check that accepts any text.
macro_rules! anything {
    () => {
        |_| Ok::<(), io::Error>(())
    };
}

/// What a file holding `before` holds after `change`.
fn edited(before: &str, change: impl FnOnce(&mut toml::Table)) -> String {
    let directory = directory();
    let path = directory.path().join("config.toml");
    fs_err::write(&path, before).expect("the file is written");
    let mut file = ConfigFile::open(&path, "").expect("it opens");

    file.edit(change, anything!()).expect("the edit is saved");

    assert_eq!(file.text(), read(&path), "the kept text is the saved one");
    read(&path)
}

#[test]
fn a_changed_value_keeps_the_comments_and_spelling_around_it() {
    let after = edited(
        "# mine\n\n# about a\na   = 'x'  # why\nb = 0x1F\n",
        |table| {
            table.insert("a".to_owned(), "y".into());
        },
    );

    assert_eq!(after, "# mine\n\n# about a\na   = \"y\"  # why\nb = 0x1F\n");
}

fn remove(table: &mut toml::Table, name: &str) {
    assert!(table.remove(name).is_some(), "{name} is there to remove");
}

fn items<'t>(table: &'t mut toml::Table, name: &str) -> &'t mut Vec<toml::Value> {
    table
        .get_mut(name)
        .and_then(toml::Value::as_array_mut)
        .expect("an array")
}

fn section<'t>(table: &'t mut toml::Table, name: &str) -> &'t mut toml::Table {
    table
        .get_mut(name)
        .and_then(toml::Value::as_table_mut)
        .expect("a table")
}

#[test]
fn a_deleted_entry_takes_its_own_comments_and_no_others() {
    let before = "# about the file\n\n# about a\na = 1 # end of a\n# about b\nb = 2 # end of b\n# about c\nc = 3\n";

    let after = edited(before, |table| remove(table, "b"));
    let first = edited(before, |table| remove(table, "a"));

    assert_eq!(
        after,
        "# about the file\n\n# about a\na = 1 # end of a\n# about c\nc = 3\n"
    );
    assert_eq!(
        first,
        "# about the file\n\n# about b\nb = 2 # end of b\n# about c\nc = 3\n"
    );
}

#[test]
fn a_deleted_section_leaves_what_a_blank_line_sets_apart() {
    let before = "[a]\nx = 1\n# y = 2\n\n# about b\n[b] # end of b\nz = 3\n\n[c]\n";

    let after = edited(before, |table| remove(table, "b"));

    assert_eq!(after, "[a]\nx = 1\n# y = 2\n\n[c]\n");
}

#[test]
fn a_deleted_last_section_leaves_no_blank_lines_behind() {
    let after = edited("[a]\nx = 1\n\n[b]\ny = 2\n", |table| remove(table, "b"));

    assert_eq!(after, "[a]\nx = 1\n");
}

#[test]
fn a_deleted_list_item_leaves_its_neighbors_comments() {
    let before = "a = [\n  # one\n  1, # end of one\n  # two\n  2, # end of two\n  # three\n  3, # end of three\n]\n";

    let after = edited(before, |table| {
        items(table, "a").remove(1);
    });

    assert_eq!(
        after,
        "a = [\n  # one\n  1, # end of one\n  # three\n  3, # end of three\n]\n"
    );
}

#[test]
fn a_list_on_one_line_stays_on_one_line() {
    let cases = [
        (0, "a = [2, 3]\n"),
        (1, "a = [1, 3]\n"),
        (2, "a = [1, 2]\n"),
    ];
    for (index, expected) in cases {
        let after = edited("a = [1, 2, 3]\n", |table| {
            items(table, "a").remove(index);
        });
        assert_eq!(after, expected, "without item {index}");
    }

    let after = edited("a = [1, 2]\nb = []\nc = [ 1 ]\n", |table| {
        items(table, "a").push(3.into());
        items(table, "b").push(1.into());
        items(table, "c").clear();
    });
    assert_eq!(after, "a = [1, 2, 3]\nb = [1]\nc = []\n");
}

#[test]
fn an_item_added_to_a_list_of_lines_gets_a_line() {
    let after = edited("a = [\n    1, # one\n    2 # two\n]\n", |table| {
        items(table, "a").push(3.into());
    });

    assert_eq!(after, "a = [\n    1, # one\n    2, # two\n    3\n]\n");
}

#[test]
fn a_new_item_is_placed_as_the_last_one_is() {
    let cases = [
        // `]` on the last item's line.
        ("a = [\n  1, 2]\n", "a = [\n  1, 2, 9]\n"),
        ("a = [ # open\n1]\n", "a = [ # open\n1, 9]\n"),
        (
            "a = [\n  # one\n  1,\n]\n",
            "a = [\n  # one\n  1,\n  9,\n]\n",
        ),
        ("a = [ # open\n]\n", "a = [ # open\n  9\n]\n"),
    ];
    for (before, expected) in cases {
        let after = edited(before, |table| items(table, "a").push(9.into()));
        assert_eq!(after, expected, "{before:?}");
    }
}

#[test]
fn an_item_added_at_the_front_leaves_the_others_their_comments() {
    let after = edited("a = [\n  1, # one\n  2, # two\n]\n", |table| {
        items(table, "a").insert(0, 0.into());
    });

    assert_eq!(after, "a = [\n  0,\n  1, # one\n  2, # two\n]\n");
}

#[test]
fn a_comma_in_a_comment_does_not_separate_items() {
    let after = edited("a = [\n  1 # one, uno\n  , 2,\n]\n", |table| {
        items(table, "a")[0] = 3.into();
    });

    assert_eq!(after, "a = [\n  3 # one, uno\n  , 2,\n]\n");

    let after = edited("a = [\n  1 # one, uno\n  , 2,\n]\n", |table| {
        items(table, "a").remove(1);
    });

    // The comma that stays is the one outside the comment.
    assert_eq!(after, "a = [\n  1 # one, uno\n  ,]\n");
}

#[test]
fn a_table_added_to_an_inline_table_is_inline() {
    let after = edited("a = { x = 1 }\n", |table| {
        let mut new = toml::Table::new();
        new.insert("y".to_owned(), 2.into());
        section(table, "a").insert("t".to_owned(), new.into());
    });

    assert_eq!(after, "a = { x = 1, t = { y = 2 } }\n");
}

#[test]
fn a_change_of_a_floats_sign_or_from_or_to_not_a_number_is_saved() {
    let after = edited(
        "a = nan\nb = 1.5\nc = nan\nd = 0.0\ne = +nan\nf = 1.5\n",
        |table| {
            table.insert("a".to_owned(), (-f64::NAN).into());
            table.insert("b".to_owned(), f64::NAN.into());
            table.insert("c".to_owned(), 1.5.into());
            table.insert("d".to_owned(), (-0.0).into());
            table.insert("f".to_owned(), 2.5.into());
        },
    );

    assert_eq!(
        after,
        "a = -nan\nb = nan\nc = 1.5\nd = -0.0\ne = +nan\nf = 2.5\n"
    );
}

#[test]
fn the_first_elements_of_a_new_array_of_tables_get_headers() {
    let after = edited("# keys\n", |table| {
        let mut element = toml::Table::new();
        element.insert("v".to_owned(), 1.into());
        table.insert("k".to_owned(), vec![toml::Value::Table(element)].into());
    });

    assert_eq!(after, "# keys\n\n[[k]]\nv = 1\n");
}

#[test]
fn an_element_changes_and_another_is_added_after_it() {
    let after = edited("[[k]]\nv = 1\n\n[[k]]\nv = 2\n", |table| {
        let elements = items(table, "k");
        elements[1]
            .as_table_mut()
            .expect("a table")
            .insert("v".to_owned(), 9.into());
        elements.push(elements[0].clone());
    });

    assert_eq!(after, "[[k]]\nv = 1\n\n[[k]]\nv = 9\n\n[[k]]\nv = 1\n");
}

#[test]
fn a_nested_value_changes_alone() {
    let before =
        "a = [\n  { w = 1, deep = { list = [\n    'x', # ex\n    'y',\n  ] } }, # first\n]\n";

    let after = edited(before, |table| {
        let first = items(table, "a")[0].as_table_mut().expect("a table");
        items(section(first, "deep"), "list")[1] = "z".into();
    });

    assert_eq!(after, before.replace("'y'", "\"z\""));
}

#[test]
fn an_inline_table_loses_and_gains_keys_in_place() {
    let after = edited(
        "a = { x = 1, y = 2 } # a\nb = {}\nd = { p.q = 1 }\n",
        |table| {
            let a = section(table, "a");
            remove(a, "x");
            a.insert("z".to_owned(), 3.into());
            section(table, "b").insert("x".to_owned(), 1.into());
            section(section(table, "d"), "p").insert("r".to_owned(), 2.into());
        },
    );

    assert_eq!(
        after,
        "a = { y = 2, z = 3 } # a\nb = { x = 1 }\nd = { p.q = 1, p.r = 2 }\n"
    );
}

#[test]
fn a_new_section_is_written_under_its_own_header_at_the_end() {
    let before = "[a]\nx = 1\n\n# the end\n";

    let after = edited(before, |table| {
        let mut new = toml::Table::new();
        new.insert("z".to_owned(), 1.into());
        new.insert("b b".to_owned(), "two".into());
        table.insert("new".to_owned(), new.into());
    });

    assert_eq!(
        after,
        "[a]\nx = 1\n\n# the end\n\n[new]\nz = 1\n\"b b\" = \"two\"\n"
    );
}

#[test]
fn a_new_key_in_an_empty_file_goes_above_a_new_section() {
    let after = edited("", |table| {
        table.insert("s".to_owned(), toml::Table::new().into());
        table.insert("a".to_owned(), 1.into());
    });

    assert_eq!(after, "a = 1\n\n[s]\n");
}

#[test]
fn a_new_key_goes_after_the_last_of_its_section() {
    let before = "# top\n[a]\n  x = 1 # x\n\n[b]\n";

    let after = edited(before, |table| {
        section(table, "a").insert("y".to_owned(), 2.into());
        section(table, "b").insert("y".to_owned(), 2.into());
        table.insert("top".to_owned(), true.into());
    });

    assert_eq!(
        after,
        "top = true\n\n# top\n[a]\n  x = 1 # x\n  y = 2\n\n[b]\ny = 2\n"
    );
}

#[test]
fn a_new_key_of_a_table_that_dotted_keys_make_is_written_dotted() {
    let after = edited("[a]\nb.c = 1\nd = 2\n", |table| {
        section(section(table, "a"), "b").insert("e".to_owned(), 3.into());
    });

    assert_eq!(after, "[a]\nb.c = 1\nb.e = 3\nd = 2\n");
}

#[test]
fn a_table_that_dotted_keys_make_stays_when_emptied() {
    let after = edited("[t]\nx.y = 1\nz = 2\n", |table| {
        remove(section(section(table, "t"), "x"), "y");
    });

    assert_eq!(after, "[t]\nz = 2\nx = {}\n");
}

#[test]
fn elements_of_an_array_of_tables_come_and_go_with_their_comments() {
    let before = "# keys\n\n# one\n[[k]]\nv = 1\n\n# two\n[[k]]\nv = 2\n\n# three\n[[k]]\nv = 3\n";
    let element = |v: i64| {
        let mut table = toml::Table::new();
        table.insert("v".to_owned(), v.into());
        toml::Value::Table(table)
    };

    let removed = edited(before, |table| {
        items(table, "k").remove(1);
    });
    let added = edited(before, |table| {
        items(table, "k").insert(1, element(9));
        items(table, "k").push(element(4));
    });

    assert_eq!(
        removed,
        "# keys\n\n# one\n[[k]]\nv = 1\n\n# three\n[[k]]\nv = 3\n"
    );
    assert_eq!(
        added,
        "# keys\n\n# one\n[[k]]\nv = 1\n\n[[k]]\nv = 9\n\n# two\n[[k]]\nv = 2\n\n# three\n[[k]]\nv = 3\n\n[[k]]\nv = 4\n"
    );
}

#[test]
fn a_file_without_a_last_newline_takes_a_new_key_on_its_own_line() {
    let after = edited("a = 'x'", |table| {
        table.insert("b".to_owned(), 1.into());
    });

    assert_eq!(after, "a = 'x'\nb = 1\n");
}

#[test]
fn the_first_save_drops_a_byte_order_mark_and_windows_line_endings() {
    let after = edited("\u{feff}# c\r\na = 1\r\nb = 2\r\n", |table| {
        table.insert("a".to_owned(), 3.into());
    });

    assert_eq!(after, "# c\na = 3\nb = 2\n");
}

#[test]
fn an_edit_that_changes_nothing_leaves_the_file_untouched() {
    let before = "\u{feff}a = nan\r\n[t]\r\nx = 1\r\ny = 2\r\n";

    let after = edited(before, |table| {
        let t = section(table, "t");
        let x = t.remove("x").expect("x");
        t.insert("x".to_owned(), x);
    });

    assert_eq!(after, before);
}

fn file_holding(path: &Path, text: &str) -> ConfigFile {
    fs_err::write(path, text).expect("the file is written");
    ConfigFile::open(path, "").expect("it opens")
}

fn set_a(table: &mut toml::Table) {
    table.insert("a".to_owned(), 2.into());
}

#[test]
fn a_file_changed_outside_aeri_is_refused_until_it_is_reloaded() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = 1\n");
    fs_err::write(&path, "a = 1\nb = 1\n").expect("the user saves");

    let error = file.edit(set_a, anything!()).expect_err("it changed");

    assert!(
        matches!(error, ConfigEditError::Changed { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("changed since"), "{error}");
    assert_eq!(read(&path), "a = 1\nb = 1\n");

    file.reload().expect("it reads");
    file.edit(set_a, anything!()).expect("it is saved");
    assert_eq!(read(&path), "a = 2\nb = 1\n");
}

#[test]
fn a_file_changed_while_aeri_writes_is_refused() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = 1\n");

    let error = file
        .edit_with(set_a, anything!(), |path| {
            fs_err::write(path, "theirs = 1\n")
        })
        .expect_err("it changed");

    assert!(
        matches!(error, ConfigEditError::Changed { .. }),
        "{error:?}"
    );
    assert_eq!(read(&path), "theirs = 1\n");
}

#[test]
fn text_the_check_refuses_is_not_saved_and_the_error_says_why() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = 1\n");

    let error = file
        .edit(set_a, |text| Err(io::Error::other(format!("no: {text}"))))
        .expect_err("refused");

    let ConfigEditError::Rejected { source, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(source.to_string(), "no: a = 2\n");
    assert!(error.to_string().contains("config.toml"), "{error}");
    assert_eq!(read(&path), "a = 1\n");
    assert_eq!(file.text(), "a = 1\n");
    file.edit(set_a, anything!()).expect("it is saved");
}

#[test]
fn a_file_that_is_not_toml_is_left_as_it_is() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = \n");

    let error = file.edit(set_a, anything!()).expect_err("no table");

    assert!(
        matches!(error, ConfigEditError::Invalid { .. }),
        "{error:?}"
    );
    assert_eq!(read(&path), "a = \n");
}

#[test]
fn a_value_that_toml_cannot_say_is_not_saved() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = 1\n");
    let nothing = toml::value::Datetime {
        date: None,
        time: None,
        offset: None,
    };

    let error = file
        .edit(
            |table| {
                table.insert("a".to_owned(), nothing.into());
            },
            anything!(),
        )
        .expect_err("no such value");

    assert!(
        matches!(error, ConfigEditError::Unwritable { .. }),
        "{error:?}"
    );
    assert_eq!(read(&path), "a = 1\n");
}

#[test]
fn a_file_that_is_gone_is_not_written_again() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = 1\n");
    fs_err::remove_file(&path).expect("the user deletes it");

    let error = file.edit(set_a, anything!()).expect_err("it is gone");
    let reload = file.reload().expect_err("it is gone");

    assert!(matches!(error, ConfigEditError::Read { .. }), "{error:?}");
    assert!(matches!(reload, ConfigFileError::Read { .. }), "{reload:?}");
    assert_eq!(file.text(), "a = 1\n");
    assert!(!path.exists());
}

#[test]
fn a_failure_before_the_swap_leaves_the_old_file_whole_and_nothing_else() {
    let directory = directory();
    let path = directory.path().join("config.toml");
    let mut file = file_holding(&path, "a = 1\n");

    let error = file
        .edit_with(set_a, anything!(), |_| {
            Err(io::Error::other("the disk is full"))
        })
        .expect_err("the write fails");

    assert!(matches!(error, ConfigEditError::Write { .. }), "{error:?}");
    assert_eq!(read(&path), "a = 1\n");
    let entries = fs_err::read_dir(directory.path())
        .expect("the directory reads")
        .count();
    assert_eq!(entries, 1, "no temporary file stays");
}

#[test]
fn a_symbolic_link_stays_and_its_target_keeps_its_permissions() {
    let directory = directory();
    let elsewhere = directory.path().join("dotfiles");
    fs_err::create_dir(&elsewhere).expect("a directory");
    let target = elsewhere.join("config.toml");
    fs_err::write(&target, "a = 1\n").expect("the file is written");
    fs_err::set_permissions(&target, Permissions::from_mode(0o604)).expect("permissions");
    let path = directory.path().join("config.toml");
    std::os::unix::fs::symlink(&target, &path).expect("a symbolic link");
    let mut file = ConfigFile::open(&path, "").expect("it opens");

    file.edit(set_a, anything!()).expect("it is saved");

    let link = fs_err::symlink_metadata(&path).expect("it is there");
    assert!(link.file_type().is_symlink());
    assert_eq!(read(&target), "a = 2\n");
    let mode = fs_err::metadata(&target)
        .expect("it is there")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o604);
}

mod generated {
    use proptest::prelude::*;
    use std::fmt::Write as _;

    use toml::{Table, Value};

    use super::super::rewrite::{render, rewrite, same_table};

    /// Few names, so that the file and the table asked for share many of them.
    fn name() -> impl Strategy<Value = String> {
        prop::sample::select(vec!["a", "b", "c", "d e", "x.y", "é"]).prop_map(str::to_owned)
    }

    fn value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            any::<bool>().prop_map(Value::Boolean),
            (0_i64..4).prop_map(Value::Integer),
            prop::sample::select(vec![0.5, -0.0, f64::NAN, f64::INFINITY]).prop_map(Value::Float),
            "[a'\"\\\\\n\r#,\\]}= é]{0,5}".prop_map(Value::String),
            Just(Value::Datetime(
                "1979-05-27T07:32:00Z".parse().expect("a date and time")
            )),
        ];
        leaf.prop_recursive(4, 24, 4, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                table_of(inner.clone()).prop_map(Value::Table),
                prop::collection::vec(table_of(inner).prop_map(Value::Table), 1..4)
                    .prop_map(Value::Array),
            ]
        })
    }

    fn table_of(value: impl Strategy<Value = Value>) -> impl Strategy<Value = Table> {
        prop::collection::vec((name(), value), 0..4)
            .prop_map(|entries| entries.into_iter().collect())
    }

    fn table() -> impl Strategy<Value = Table> {
        table_of(value())
    }

    /// Writes a table in the ways a person might, choosing by `choices` in turn.
    struct Writer {
        choices: Vec<u8>,
        next: usize,
        out: String,
        /// The comment on each entry's line, by the keys that lead to it.
        comments: Vec<(Vec<String>, String)>,
    }

    impl Writer {
        fn choose(&mut self, of: u8) -> u8 {
            self.next += 1;
            self.choices[self.next % self.choices.len()] % of
        }

        fn note(&mut self) {
            match self.choose(4) {
                0 => self.out.push('\n'),
                1 => self.out.push_str("# note\n"),
                2 => self.out.push_str("\n# apart\n\n"),
                _ => {}
            }
        }

        fn key(name: &str) -> String {
            toml_edit::Key::new(name).to_string()
        }

        fn value(&mut self, value: &Value) -> String {
            match value {
                Value::Array(items) if self.choose(2) == 0 => {
                    let mut out = "[ # open\n".to_owned();
                    for (index, item) in items.iter().enumerate() {
                        let comma = if index + 1 < items.len() || self.choose(2) == 0 {
                            ","
                        } else {
                            ""
                        };
                        let above = ["", "  # above\n", "\n  # apart\n\n"];
                        out.push_str(above[usize::from(self.choose(3))]);
                        let _ = writeln!(out, "  {}{comma} # item", self.value(item));
                    }
                    out + "]"
                }
                Value::Array(items) => {
                    let items: Vec<String> = items.iter().map(|item| self.value(item)).collect();
                    format!("[{}]", items.join(", "))
                }
                Value::Table(table) if !table.is_empty() && self.choose(2) == 0 => {
                    let mut out = "{ # open\n".to_owned();
                    for (index, (name, value)) in table.iter().enumerate() {
                        let comma = if index + 1 < table.len() || self.choose(2) == 0 {
                            ","
                        } else {
                            ""
                        };
                        let value = self.value(value);
                        let key = Self::key(name);
                        let _ = writeln!(out, "  # above\n  {key} = {value}{comma} # pair");
                    }
                    out + "}"
                }
                Value::Table(table) => {
                    let mut entries = Vec::new();
                    for (name, value) in table {
                        entries.push(format!("{} = {}", Self::key(name), self.value(value)));
                    }
                    format!("{{ {} }}", entries.join(", "))
                }
                other => render(other),
            }
        }

        /// The lines of the table at `path`, then the sections under it.
        fn table(&mut self, path: &[String], table: &Table) {
            let mut sections = Vec::new();
            for (name, value) in table {
                let mut path = path.to_vec();
                path.push(name.clone());
                let in_sections = match value {
                    Value::Table(_) => self.choose(3) > 0,
                    Value::Array(items) => {
                        !items.is_empty() && items.iter().all(Value::is_table) && self.choose(3) > 0
                    }
                    _ => false,
                };
                match value {
                    _ if in_sections => sections.push((path, value)),
                    Value::Table(inner) if !inner.is_empty() && self.choose(3) == 0 => {
                        for (child, value) in inner {
                            let mut path = path.clone();
                            path.push(child.clone());
                            let key = format!("{}.{}", Self::key(name), Self::key(child));
                            self.entry(path, &key, value);
                        }
                    }
                    _ => self.entry(path, &Self::key(name), value),
                }
            }
            for (path, value) in sections {
                let header: Vec<String> = path.iter().map(|name| Self::key(name)).collect();
                let header = header.join(".");
                match value {
                    Value::Table(inner) => {
                        // A table that only holds tables needs no header of its own.
                        let implicit = !inner.is_empty()
                            && inner.values().all(Value::is_table)
                            && self.choose(2) == 0;
                        self.note();
                        if implicit {
                            for (child, value) in inner {
                                let mut path = path.clone();
                                path.push(child.clone());
                                let header = format!("{header}.{}", Self::key(child));
                                let _ = writeln!(self.out, "[{header}]");
                                if let Value::Table(table) = value {
                                    self.table(&path, table);
                                }
                            }
                        } else {
                            let _ = writeln!(self.out, "[{header}]");
                            self.table(&path, inner);
                        }
                    }
                    Value::Array(items) => {
                        for item in items.iter().filter_map(Value::as_table) {
                            self.note();
                            let _ = writeln!(self.out, "[[{header}]]");
                            // An element has no keys to it, so its comments are not followed.
                            let followed = self.comments.len();
                            self.table(&path, item);
                            self.comments.truncate(followed);
                        }
                    }
                    _ => {}
                }
            }
        }

        fn entry(&mut self, path: Vec<String>, key: &str, value: &Value) {
            self.note();
            let comment = format!("# entry {}.", self.next);
            let value = self.value(value);
            let _ = writeln!(self.out, "{key} = {value} {comment}");
            self.comments.push((path, comment));
        }
    }

    fn get<'t>(table: &'t Table, path: &[String]) -> Option<&'t Value> {
        let (first, rest) = path.split_first()?;
        let value = table.get(first)?;
        if rest.is_empty() {
            Some(value)
        } else {
            get(value.as_table()?, rest)
        }
    }

    /// Takes `from`'s value for some keys of `into`, at any depth, to make a small change.
    fn mix(into: &mut Table, from: &Table, choices: &mut impl Iterator<Item = u8>) {
        for (name, other) in from {
            let choice = choices.next().unwrap_or(0) % 5;
            match (into.get_mut(name), other) {
                (Some(Value::Table(inner)), Value::Table(other)) if choice < 3 => {
                    mix(inner, other, choices);
                }
                (Some(Value::Array(items)), Value::Array(others)) if choice < 3 => {
                    for other in others {
                        let at = usize::from(choices.next().unwrap_or(0)) % (items.len() + 1);
                        match choices.next().unwrap_or(0) % 3 {
                            0 if at < items.len() => drop(items.remove(at)),
                            1 if at < items.len() => items[at] = other.clone(),
                            _ => items.insert(at, other.clone()),
                        }
                    }
                }
                _ if choice == 3 => drop(into.remove(name)),
                _ if choice == 4 => drop(into.insert(name.clone(), other.clone())),
                _ => {}
            }
        }
    }

    /// A short list of few values, so that they repeat.
    fn items() -> impl Strategy<Value = Vec<i64>> {
        prop::collection::vec(0_i64..3, 0..8)
    }

    /// How many items the two have in common, in order: the slow way, trying every choice of `old`.
    fn common(old: &[i64], new: &[i64]) -> usize {
        (0_u32..1 << old.len())
            .filter(|chosen| {
                let mut new = new.iter();
                old.iter()
                    .enumerate()
                    .filter(|(at, _)| chosen & (1 << at) != 0)
                    .all(|(_, item)| new.any(|other| other == item))
            })
            .map(|chosen| chosen.count_ones() as usize)
            .max()
            .unwrap_or(0)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2048))]

        #[test]
        fn as_many_items_of_a_list_as_can_stay_keep_their_comments(old in items(), new in items()) {
            let line = |(at, item): (usize, &i64)| format!("  {item}, # about {at}.\n");
            let mut text = "a = [\n".to_owned();
            text.extend(old.iter().enumerate().map(line));
            text.push_str("]\n");
            let values: Vec<Value> = new.iter().copied().map(Value::from).collect();
            let mut table = Table::new();
            table.insert("a".to_owned(), values.into());

            let after = rewrite(&text, &table).unwrap_or_default();

            let stayed = old.iter().enumerate().filter(|item| after.contains(&line(*item))).count();
            prop_assert!(stayed >= common(&old, &new), "{text}---\n{after}");
        }

        #[test]
        fn what_is_read_back_is_exactly_what_was_asked_for(
            before in table(),
            other in table(),
            choices in prop::collection::vec(any::<u8>(), 1..48),
        ) {
            let mut writer = Writer {
                choices: choices.clone(),
                next: 0,
                out: String::new(),
                comments: Vec::new(),
            };
            writer.table(&[], &before);
            let text = writer.out;
            let read: Table = toml::from_str(&text).expect("the file is TOML");
            prop_assert!(same_table(&read, &before), "{text}");

            let mut mixed = before.clone();
            mix(&mut mixed, &other, &mut choices.into_iter().cycle());
            for wanted in [mixed, other] {
                let after = rewrite(&text, &wanted);

                prop_assert!(after.is_some(), "no text for {wanted:?} from:\n{text}");
                let after = after.unwrap_or_default();
                let read: Table = toml::from_str(&after).expect("the result is TOML");
                prop_assert!(same_table(&read, &wanted), "{text}\n---\n{after}");
                for (path, comment) in &writer.comments {
                    let unchanged = get(&before, path)
                        .zip(get(&wanted, path))
                        .is_some_and(|(a, b)| render(a) == render(b));
                    prop_assert!(
                        !unchanged || after.contains(comment.as_str()),
                        "lost {comment}:\n{text}\n---\n{after}"
                    );
                }
            }
        }
    }
}
