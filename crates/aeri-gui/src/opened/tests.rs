use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use aeri_core::Codec;
use gpui_kit::{AppContext as _, TestAppContext};
use proptest::prelude::*;
use tokio::sync::mpsc::unbounded_channel;

use super::*;
use crate::testing::Library;

fn of(urls: &[&str]) -> Opened {
    let mut opened = Opened::default();
    opened.add_urls(urls.iter().map(|&url| url.to_owned()).collect());
    opened
}

#[test]
fn a_file_url_gives_its_path_whatever_the_name_holds() {
    let opened = of(&[
        "file:///music/a%20song.flac",
        "file:///music/%231.mp3",
        "file:///music/cafe%CC%81.flac",
        "file:///music/%FF.flac",
        "file://localhost/music/b.m3u8",
    ]);

    let expected: [&[u8]; 5] = [
        b"/music/a song.flac",
        b"/music/#1.mp3",
        "/music/cafe\u{301}.flac".as_bytes(),
        b"/music/\xff.flac",
        b"/music/b.m3u8",
    ];
    assert_eq!(
        opened.paths,
        expected.map(|bytes| PathBuf::from(OsStr::from_bytes(bytes)))
    );
    assert_eq!(opened.left_out, Vec::<String>::new());
}

#[test]
fn a_url_that_is_not_a_file_is_left_out_and_named() {
    let others = [
        "https://example.com/a.mp3",
        "file://elsewhere/music/a.flac",
        "not a url",
    ];
    let opened = of(&[others[0], "file:///a.flac", others[1], others[2]]);

    assert_eq!(opened.paths, [PathBuf::from("/a.flac")]);
    assert_eq!(opened.left_out.len(), others.len(), "{:?}", opened.left_out);
    for (line, url) in opened.left_out.iter().zip(others) {
        assert!(line.contains(url), "{url} in {line}");
    }
}

#[gpui_kit::test]
fn files_received_before_the_player_opens_are_played_once_it_has(app: &TestAppContext) {
    // The answers come from the player's threads, which the test scheduler does not run.
    app.executor().allow_parking();
    let (send, urls) = unbounded_channel();
    let library = Library::new(&[("an album/sine.flac", "cover-embedded.flac")]);
    let path = library.path("an album/sine.flac");
    let url = Url::from_file_path(&path).expect("an absolute path");
    send.send(vec![url.into()]).expect("there is a receiver");
    let state = library.player.subscribe();
    let error = app.update(|cx| cx.new(|_| None));
    let made = app.update(|cx| cx.new(|_| None));
    let commands = Commands::to(library.player, error, made);

    app.update(|cx| follow(urls, commands, |_| (), cx));

    let deadline = Instant::now() + Duration::from_secs(10);
    while state.borrow().current.is_none() {
        assert!(Instant::now() < deadline, "nothing was played");
        app.run_until_parked();
        std::thread::yield_now();
    }
    let playing = {
        let state = state.borrow();
        let id = state.current.as_ref().expect("current");
        state
            .track(id)
            .and_then(|track| track.source.file().map(PathBuf::from))
    };
    assert_eq!(playing, Some(path));
}

/// The type macOS gives the files of `codec`. `Codec` is `non_exhaustive`, so a new one is not a
/// compile error here: it fails the test until it is named.
fn content_type(codec: Codec) -> &'static str {
    match codec {
        Codec::Flac => "org.xiph.flac",
        Codec::Mp3 => "public.mp3",
        _ => panic!("{codec:?} has no document type in Info.plist"),
    }
}

#[test]
fn the_bundle_offers_aeri_for_every_codec_and_for_m3u_without_making_it_the_default() {
    let plist = include_str!("../../bundle/macos/Info.plist");
    let (_, documents) = plist
        .split_once("<key>CFBundleDocumentTypes</key>")
        .expect("aeri declares document types");

    for content_type in Codec::ALL
        .map(content_type)
        .into_iter()
        .chain(["public.m3u-playlist"])
    {
        let declared = format!("<string>{content_type}</string>");
        assert!(documents.contains(&declared), "{content_type}");
    }
    // Every entry has a rank, and no rank would make aeri the default.
    let entries = documents.matches("<key>LSItemContentTypes</key>").count();
    let alternate = documents
        .matches("<key>LSHandlerRank</key>\n\t\t\t<string>Alternate</string>")
        .count();
    assert_eq!(entries, alternate);
}

/// The type a Linux desktop gives the files of `codec`.
fn mime_type(codec: Codec) -> &'static str {
    match codec {
        Codec::Flac => "audio/flac",
        Codec::Mp3 => "audio/mpeg",
        _ => panic!("{codec:?} has no MIME type in the desktop entry"),
    }
}

/// The desktop entry's value for `key`.
fn entry_value<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
    entry
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
}

#[test]
fn the_desktop_entry_offers_aeri_for_every_codec_and_for_m3u_under_the_app_id() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("bundle/linux/{}.desktop", crate::APP_ID));
    let entry = fs_err::read_to_string(path).expect("a desktop entry named after the app id");

    let types: Vec<&str> = entry_value(&entry, "MimeType")
        .expect("aeri declares MIME types")
        .split_terminator(';')
        .collect();
    // A desktop knows an M3U playlist by either of the last two.
    for mime_type in Codec::ALL
        .map(mime_type)
        .into_iter()
        .chain(["audio/x-mpegurl", "application/vnd.apple.mpegurl"])
    {
        assert!(types.contains(&mime_type), "{mime_type}");
    }
    assert_eq!(entry_value(&entry, "Icon"), Some(crate::APP_ID));
    // The window class, by which X11 desktops match a window to its entry.
    assert_eq!(entry_value(&entry, "StartupWMClass"), Some(crate::APP_ID));
    // The chosen files, as paths, which is what `aeri-gui` takes.
    assert_eq!(entry_value(&entry, "Exec"), Some("aeri-gui %F"));
}

#[test]
fn the_bundle_identifier_is_the_app_id() {
    let plist = include_str!("../../bundle/macos/Info.plist");
    let identifier = format!(
        "<key>CFBundleIdentifier</key>\n\t<string>{}</string>",
        crate::APP_ID
    );
    assert!(plist.contains(&identifier));
}

#[test]
fn the_urls_that_already_wait_are_added_to_what_the_command_line_names() {
    let (send, mut urls) = unbounded_channel();
    send.send(vec!["file:///b.flac".to_owned()])
        .expect("received");
    send.send(vec!["file:///c.flac".to_owned()])
        .expect("received");
    let mut opened = Opened {
        paths: vec![PathBuf::from("a.flac")],
        ..Opened::default()
    };

    opened.add_waiting(&mut urls);

    assert_eq!(
        opened.paths,
        ["a.flac", "/b.flac", "/c.flac"].map(PathBuf::from)
    );
}

proptest! {
    #[test]
    fn the_url_of_a_path_gives_that_path_back(
        names in prop::collection::vec(
            prop::collection::vec(1_u8.., 1..12).prop_filter("a file name", |name| {
                !name.contains(&b'/') && name != b"." && name != b".."
            }),
            1..4,
        ),
    ) {
        let mut path = PathBuf::from("/");
        path.extend(names.iter().map(|name| OsStr::from_bytes(name)));
        let url = Url::from_file_path(&path).expect("an absolute path");

        let mut opened = Opened::default();
        opened.add_urls(vec![url.into()]);

        prop_assert_eq!(opened.paths, vec![path]);
    }
}
