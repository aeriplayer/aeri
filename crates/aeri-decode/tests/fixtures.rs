//! Decodes the committed fixtures through the public API.

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fmt::Debug;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use aeri_core::{Channels, Codec, ReplayGain, SampleRate, Source, StreamSpec};
    use aeri_decode::{DecodeError, Decoder};
    use tracing::field::{Field, Visit};
    use tracing::span;

    const FRAMES: u64 = 44_100;
    /// One MPEG-1 Layer III frame: how far a seek may land from its target.
    const MP3_FRAME: u64 = 1_152;
    /// The fixtures peak near 0.088 (see their README); silence and denormals sit far below.
    const AUDIBLE: f32 = 0.05;

    fn fixture(name: &str) -> Source {
        Source::File(
            [env!("CARGO_MANIFEST_DIR"), "tests", "fixtures", name]
                .iter()
                .collect::<PathBuf>(),
        )
    }

    fn open(name: &str) -> Box<dyn Decoder> {
        aeri_decode::open(&fixture(name)).expect("fixtures decode")
    }

    /// Decodes to the end; returns the frame count and the largest absolute sample.
    fn drain(decoder: &mut dyn Decoder) -> (u64, f32) {
        let channels = usize::from(decoder.spec().channels.get());
        let mut frames = 0;
        let mut peak = 0.0_f32;
        while let Some(block) = decoder.next_block().expect("fixtures decode cleanly") {
            assert!(!block.is_empty(), "blocks are never empty");
            assert_eq!(block.len() % channels, 0, "blocks hold whole frames");
            frames += (block.len() / channels) as u64;
            peak = block
                .iter()
                .fold(peak, |peak, sample| peak.max(sample.abs()));
        }
        (frames, peak)
    }

    fn stereo_44k() -> StreamSpec {
        StreamSpec {
            sample_rate: SampleRate::new(44_100).expect("non-zero"),
            channels: Channels::new(2).expect("non-zero"),
        }
    }

    #[test]
    fn flac_decodes_every_frame_of_a_loud_sine() {
        let mut decoder = open("sine.flac");

        assert_eq!(decoder.spec(), stereo_44k());
        assert_eq!(decoder.duration(), Some(Duration::from_secs(1)));
        let (frames, peak) = drain(decoder.as_mut());
        assert_eq!(frames, FRAMES);
        assert!(peak > AUDIBLE, "peak {peak} is near silence");
    }

    #[test]
    fn mp3_decodes_exactly_the_source_length_because_encoder_delay_is_trimmed() {
        let mut decoder = open("sine.mp3");

        assert_eq!(decoder.spec(), stereo_44k());
        assert_eq!(decoder.duration(), Some(Duration::from_secs(1)));
        let (frames, peak) = drain(decoder.as_mut());
        assert_eq!(frames, FRAMES);
        assert!(peak > AUDIBLE, "peak {peak} is near silence");
    }

    #[test]
    fn seeking_lands_at_or_before_the_target_and_decodes_the_rest() {
        let target = Duration::from_millis(500);
        for name in ["sine.flac", "sine.mp3"] {
            let mut decoder = open(name);

            let landed = decoder.seek(target).expect("fixtures are seekable");
            assert!(landed <= target, "{name}: landed at {landed:?}");
            assert!(
                landed >= target.saturating_sub(Duration::from_millis(100)),
                "{name}: landed at {landed:?}, far before the target"
            );

            let (frames, _) = drain(decoder.as_mut());
            let skipped = u64::try_from(landed.as_nanos() * u128::from(FRAMES) / 1_000_000_000)
                .expect("landed within the one-second fixture");
            assert!(
                frames.abs_diff(FRAMES - skipped) <= MP3_FRAME,
                "{name}: decoded {frames} frames after landing at {landed:?}"
            );
        }
    }

    #[test]
    fn a_missing_file_is_an_io_error() {
        let error = aeri_decode::open(&fixture("missing.flac")).err();

        assert!(matches!(error, Some(DecodeError::Io(_))), "{error:?}");
    }

    #[test]
    fn a_text_file_named_flac_is_unsupported() {
        let error = aeri_decode::open(&fixture("not-audio.flac")).err();

        assert!(
            matches!(error, Some(DecodeError::Unsupported(_))),
            "{error:?}"
        );
    }

    fn tagged() -> ReplayGain {
        ReplayGain {
            track_gain_db: Some(-6.54),
            track_peak: Some(0.088),
            album_gain_db: Some(-3.21),
            album_peak: Some(0.5),
        }
    }

    #[test]
    fn flac_reports_the_replaygain_in_its_vorbis_comments() {
        assert_eq!(open("sine-rg.flac").replay_gain(), tagged());
    }

    #[test]
    fn mp3_reports_the_replaygain_in_its_id3v2_tag() {
        assert_eq!(open("sine-rg.mp3").replay_gain(), tagged());
    }

    #[test]
    fn files_without_the_tags_report_none() {
        for name in ["sine.flac", "sine.mp3", "sine-48k.flac"] {
            assert_eq!(open(name).replay_gain(), ReplayGain::default(), "{name}");
        }
    }

    #[test]
    fn a_file_with_malformed_values_still_plays_and_keeps_the_good_one() {
        let mut decoder = open("sine-rg-bad.flac");

        assert_eq!(
            decoder.replay_gain(),
            ReplayGain {
                track_gain_db: Some(-6.54),
                ..ReplayGain::default()
            }
        );
        let (frames, _) = drain(decoder.as_mut());
        assert_eq!(frames, FRAMES);
    }

    #[test]
    fn tags_do_not_change_what_decodes() {
        for (plain, tagged) in [("sine.flac", "sine-rg.flac"), ("sine.mp3", "sine-rg.mp3")] {
            let (plain_frames, plain_peak) = drain(open(plain).as_mut());
            let (tagged_frames, tagged_peak) = drain(open(tagged).as_mut());
            assert_eq!(plain_frames, tagged_frames, "{tagged}");
            assert_eq!(plain_peak.to_bits(), tagged_peak.to_bits(), "{tagged}");
        }
    }

    #[test]
    fn every_extension_aeri_core_lists_has_a_fixture() {
        for extension in Codec::ALL.into_iter().flat_map(Codec::extensions) {
            let name = format!("sine.{extension}");
            assert!(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(name)
                    .exists(),
                "no fixture for {extension}"
            );
        }
    }

    #[test]
    fn a_png_cover_with_an_overflowing_chunk_length_is_refused() {
        // The tag readers' fixture: symphonia reads a file's tags to open it for decoding too.
        let source = Source::File(
            [
                env!("CARGO_MANIFEST_DIR"),
                "..",
                "aeri-library",
                "tests",
                "fixtures",
                "png-cover-overflow.mp3",
            ]
            .iter()
            .collect::<PathBuf>(),
        );

        let result = aeri_decode::open(&source);

        assert!(result.is_err(), "the tag is damaged");
    }

    /// A warning's message and the file it names.
    #[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
    struct Warning {
        message: String,
        path: Option<String>,
    }

    impl Visit for Warning {
        fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
            match field.name() {
                "message" => self.message = format!("{value:?}"),
                "path" => self.path = Some(format!("{value:?}")),
                _ => {}
            }
        }
    }

    /// Keeps the distinct warnings logged while it is the thread's subscriber.
    struct Warnings(Arc<Mutex<BTreeSet<Warning>>>);

    impl tracing::Subscriber for Warnings {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() == tracing::Level::WARN
        }

        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }

        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut warning = Warning::default();
            event.record(&mut warning);
            self.0.lock().expect("no test panics here").insert(warning);
        }

        fn enter(&self, _: &span::Id) {}

        fn exit(&self, _: &span::Id) {}
    }

    fn warnings_while(work: impl FnOnce()) -> BTreeSet<Warning> {
        let warnings = Arc::default();
        tracing::subscriber::with_default(Warnings(Arc::clone(&warnings)), work);
        let mut warnings = warnings.lock().expect("no test panics here");
        std::mem::take(&mut *warnings)
    }

    /// The one warning that decoding the fixture `name` from `start` should give.
    #[track_caller]
    fn assert_warns_of(name: &str, start: Duration, message: &str) {
        let source = fixture(name);
        let Source::File(path) = &source else {
            panic!("fixtures are files");
        };
        let expected = Warning {
            message: message.to_owned(),
            path: Some(path.display().to_string()),
        };

        let warnings = warnings_while(|| {
            let mut decoder = aeri_decode::open(&source).expect("the header is intact");
            if !start.is_zero() {
                decoder.seek(start).expect("fixtures are seekable");
            }
            drain(decoder.as_mut());
        });

        assert_eq!(warnings, BTreeSet::from([expected]));
    }

    #[test]
    fn the_warning_of_a_corrupt_packet_names_its_file() {
        assert_warns_of(
            "damaged/changes-rate.mp3",
            Duration::ZERO,
            "skipping a corrupt packet",
        );
    }

    #[test]
    fn the_warning_of_an_unreadable_packet_names_its_file() {
        assert_warns_of(
            "damaged/overrun.flac",
            Duration::ZERO,
            "skipping an unreadable packet",
        );
    }

    #[test]
    fn the_warning_of_a_packet_of_another_format_names_its_file() {
        assert_warns_of(
            "damaged/changes-rate.mp3",
            Duration::from_millis(500),
            "skipping a packet whose format differs from the track's",
        );
    }
}
