use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use aeri_core::{ChangeSet, FieldName, FileChange, Tags};

use super::*;
use crate::apply::ApplyReport;
use crate::testing::World;

/// A change that converts the file at `original` to `to` with the shell `script`, whose `$1`
/// and `$2` are `{in}` and `{out}`. The copy is to be `longer` than the original is.
fn converting(original: &Path, to: &Path, script: &str, longer: Duration) -> FileChange {
    let command = ["sh", "-c", script, "sh", "{in}", "{out}"].map(str::to_owned);
    let converter = Converter::new("mp3", &command).expect("a command");
    let properties = read::read_track(original).expect("read").track.properties;
    let conversion = Conversion {
        tags: std::iter::once((FieldName::from("TITLE"), Arc::<str>::from("New")))
            .collect::<Tags>(),
        length: properties.duration.expect("a length") + longer,
        sound: properties
            .sample_rate
            .zip(properties.channels)
            .map(|(sample_rate, channels)| StreamSpec {
                sample_rate,
                channels,
            }),
        converter: Arc::new(converter),
    };
    let stamp = FileStamp::of(&fs_err::metadata(original).expect("there")).expect("a time");
    FileChange::converted(original.to_owned(), stamp, to.to_owned(), conversion)
        .expect("another path")
}

/// A script that writes the fixture `name` to `{out}`.
fn makes(world: &World, name: &str) -> String {
    let fixture = world.put(name, &format!("stand-in-{name}"));
    format!("cp '{}' \"$2\"", fixture.display())
}

async fn apply<const N: usize>(world: &World, changes: [FileChange; N]) -> ApplyReport {
    let changes = ChangeSet::new(changes).expect("one change per file");
    world
        .library
        .apply(Arc::new(changes))
        .await
        .expect("applied")
}

/// Converts one file with `script`, and gives why it was not converted. No copy is left.
async fn refused(script: impl FnOnce(&World) -> String, longer: Duration) -> ApplyError {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = original.with_file_name("a.mp3");
    let script = script(&world);

    let mut report = apply(&world, [converting(&original, &to, &script, longer)]).await;

    assert!(report.applied.is_empty(), "{:?}", report.applied);
    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert!(!to.exists());
    std::mem::take(&mut report.unconverted)
        .into_iter()
        .next()
        .expect("one")
        .error
}

#[tokio::test]
async fn a_copy_gets_the_tags_asked_for_and_another_shape_is_named() {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = original.with_file_name("a.mp3");
    let mono = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../aeri-player/tests/convert_audio/mono-48k.mp3");
    let script = format!("cp '{}' \"$2\"", mono.display());

    let change = converting(&original, &to, &script, Duration::ZERO);
    let report = apply(&world, [change]).await;

    let [applied] = &*report.applied else {
        panic!("{report:?}");
    };
    let shape = applied.stream_change.expect("another shape");
    assert_eq!((shape.from.channels.get(), shape.to.channels.get()), (2, 1));
    let tags = read::read_track(&to).expect("read").track.tags;
    let titles: Vec<&str> = tags
        .iter()
        .filter(|(name, _)| name.as_str() == "TITLE")
        .flat_map(|(_, values)| values.iter().map(|value| &**value))
        .collect();
    assert_eq!(titles, ["New"]);
}

#[tokio::test]
async fn a_copy_may_differ_in_length_by_the_tolerance_and_no_more() {
    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = original.with_file_name("a.mp3");
    let script = makes(&world, "no-tags.mp3");
    let length = |path: &Path| {
        let properties = read::read_track(path).expect("read").track.properties;
        properties.duration.expect("a length")
    };
    let standing_in = original.with_file_name("stand-in-no-tags.mp3");
    // So that the copy is exactly the tolerance from what is asked for.
    let longer = (length(&standing_in) + LENGTH_TOLERANCE)
        .checked_sub(length(&original))
        .expect("not shorter");

    let more = longer + Duration::from_millis(1);
    let refused = apply(&world, [converting(&original, &to, &script, more)]).await;
    let change = converting(&original, &to, &script, longer);
    let made = apply(&world, [change]).await;

    assert!(
        matches!(
            refused.unconverted[0].error,
            ApplyError::Unusable {
                fault: CopyFault::Length { .. },
                ..
            }
        ),
        "{refused:?}"
    );
    assert_eq!(made.applied.len(), 1, "{made:?}");
    assert_eq!(made.applied[0].stream_change, None);
}

#[tokio::test]
async fn a_program_that_fails_or_makes_no_usable_copy_is_named() {
    let failed = refused(|_| "exit 3".into(), Duration::ZERO).await;
    let missing = refused(|_| "true".into(), Duration::ZERO).await;
    let link = refused(
        |world| {
            let other = world.put("no-tags.mp3", "other.mp3");
            format!("ln -s '{}' \"$2\"", other.display())
        },
        Duration::ZERO,
    )
    .await;
    let other_format = refused(|_| "cp \"$1\" \"$2\"".into(), Duration::ZERO).await;

    assert!(matches!(failed, ApplyError::Program { .. }), "{failed}");
    assert!(
        matches!(
            missing,
            ApplyError::Unusable {
                fault: CopyFault::Missing,
                ..
            }
        ),
        "{missing}"
    );
    assert!(link.to_string().contains("not a regular file"), "{link}");
    assert!(
        matches!(
            other_format,
            ApplyError::Unusable {
                fault: CopyFault::Format { .. },
                ..
            }
        ),
        "{other_format}"
    );
}

#[tokio::test]
async fn neither_a_changed_original_nor_a_file_at_the_destination_is_written_over() {
    let changed = refused(
        |world| {
            let script = makes(world, "no-tags.mp3");
            format!("{script} && touch -t 200001010000 \"$1\"")
        },
        Duration::ZERO,
    )
    .await;
    assert!(
        matches!(changed, ApplyError::Write(WriteError::Changed { .. })),
        "{changed}"
    );

    let world = World::new();
    let original = world.put("no-tags.flac", "a.flac");
    let to = original.with_file_name("a.mp3");
    let script = format!(
        "{} && printf mine > '{}'",
        makes(&world, "no-tags.mp3"),
        to.display()
    );

    let change = converting(&original, &to, &script, Duration::ZERO);
    let report = apply(&world, [change]).await;

    assert!(
        matches!(report.unconverted[0].error, ApplyError::Exists { .. }),
        "{report:?}"
    );
    assert_eq!(fs_err::read_to_string(&to).expect("read"), "mine");
}

#[tokio::test]
async fn a_conversion_that_fails_does_not_stop_the_next() {
    let world = World::new();
    let first = world.put("no-tags.flac", "a.flac");
    let second = world.put("no-tags.flac", "b.flac");
    let script = makes(&world, "no-tags.mp3");
    let changes = [
        converting(
            &first,
            &first.with_file_name("a.mp3"),
            "exit 1",
            Duration::ZERO,
        ),
        converting(
            &second,
            &second.with_file_name("b.mp3"),
            &script,
            Duration::ZERO,
        ),
    ];

    let report = apply(&world, changes).await;

    assert!(report.failed.is_none(), "{:?}", report.failed);
    assert_eq!(report.unconverted.len(), 1, "{report:?}");
    assert_eq!(report.applied.len(), 1, "{report:?}");
}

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
