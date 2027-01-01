use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;

use super::*;

fn program(folder: &Path, name: &str, mode: u32) -> PathBuf {
    let path = folder.join(name);
    fs_err::write(&path, "").expect("written");
    fs_err::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("set");
    path
}

#[test]
fn a_name_is_looked_for_on_the_path_and_then_where_homebrew_installs() {
    let directory = tempfile::tempdir().expect("a directory");
    let (first, second) = (directory.path().join("a"), directory.path().join("b"));
    fs_err::create_dir(&first).expect("made");
    fs_err::create_dir(&second).expect("made");
    let on_path = program(&first, "enc", 0o755);
    program(&second, "enc", 0o755);
    let elsewhere = program(&second, "other", 0o755);
    program(&first, "plain", 0o644);
    let path = OsString::from(format!("relative:{}", first.display()));
    let also = second.to_str().expect("UTF-8");
    let found = |named| find(named, Some(&path), &[also]);

    assert_eq!(found("enc"), Some(on_path.clone()));
    assert_eq!(found("other"), Some(elsewhere));
    assert_eq!(found("plain"), None);
    assert_eq!(found("absent"), None);
    assert_eq!(found(on_path.to_str().expect("UTF-8")), Some(on_path));
    assert_eq!(find("enc", None, &[]), None);
}

#[test]
fn the_last_of_what_a_program_printed_on_either_output_is_kept() {
    let mut command = Command::new("sh");
    command.args([
        "-c",
        "printf 'x%.0s' $(seq 5000); echo out; echo err >&2; exit 3",
    ]);

    let (status, said) = run(command).expect("sh runs");

    assert_eq!(status.code(), Some(3));
    assert!(said.len() <= KEPT_OUTPUT, "{}", said.len());
    assert!(said.ends_with("xout\nerr"), "{said:?}");
}
