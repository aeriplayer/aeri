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
