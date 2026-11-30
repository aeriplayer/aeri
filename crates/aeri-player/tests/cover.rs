//! The cover of a track (ADR 0051), through the player.

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};

    use aeri_core::{Source, Track};
    use aeri_engine::FakeSink;
    use aeri_player::{CoverFormat, Player, PlayerError};
    use tempfile::TempDir;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../aeri-library/tests/fixtures")
            .join(name)
    }

    fn player(directory: &TempDir) -> Player {
        let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
        Player::with_fake_sink(sink, 7, &directory.path().join("library.db"))
            .expect("the player opens")
    }

    #[tokio::test]
    async fn the_embedded_cover_of_a_track_is_returned_undecoded() {
        let directory = tempfile::tempdir().expect("a directory");
        let track = Track::new(Source::File(fixture("cover-embedded.flac")));

        let cover = player(&directory)
            .cover(&track)
            .await
            .expect("it is read")
            .expect("a cover");

        assert_eq!(cover.format, CoverFormat::Png);
        assert!(cover.bytes.starts_with(b"\x89PNG"));
    }

    #[tokio::test]
    async fn a_track_without_a_cover_has_none() {
        let directory = tempfile::tempdir().expect("a directory");
        let track = Track::new(Source::File(fixture("no-tags.flac")));

        let cover = player(&directory).cover(&track).await.expect("it is read");

        assert_eq!(cover, None);
    }

    #[tokio::test]
    async fn a_track_whose_file_is_gone_is_an_error_naming_it() {
        let directory = tempfile::tempdir().expect("a directory");
        let track = Track::new(Source::File(directory.path().join("gone.flac")));

        let error = player(&directory)
            .cover(&track)
            .await
            .expect_err("the file is not there");

        assert!(matches!(error, PlayerError::Cover(_)), "{error:?}");
        let mut text = error.to_string();
        let mut cause: &dyn std::error::Error = &error;
        while let Some(next) = cause.source() {
            text.push_str(&next.to_string());
            cause = next;
        }
        assert!(text.contains("gone.flac"), "{text}");
    }
}
