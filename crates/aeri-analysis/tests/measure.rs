//! Measuring committed fixtures against ffmpeg's values for them.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;

    use aeri_analysis::{Analyzer, Group, Loudness, Measured, ScanError};
    use aeri_core::Stopper;

    /// How far from ffmpeg a gain, in dB, and a peak, in dB, may be.
    const TOLERANCE_DB: f64 = 0.1;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    fn group(names: &[&str], together: bool) -> Group {
        Group {
            files: names.iter().map(|name| fixture(name)).collect(),
            together,
        }
    }

    async fn measure_group(names: &[&str], together: bool) -> Measured {
        let mut results = Analyzer::new()
            .measure(vec![group(names, together)], Stopper::default(), || || {})
            .await
            .expect("the scan runs");
        results.remove(0)
    }

    async fn measure(name: &str) -> Loudness {
        let mut measured = measure_group(&[name], false).await;
        measured
            .tracks
            .remove(0)
            .expect("the scan was not stopped")
            .expect("the fixture is measured")
    }

    fn decibels(amplitude: f64) -> f64 {
        20.0 * amplitude.log10()
    }

    #[tokio::test]
    async fn fixtures_have_the_gain_and_peak_ffmpeg_gives_them() {
        for (name, lufs, peak_db) in [
            ("stereo.flac", -14.5, -12.040_935),
            ("stereo.mp3", -14.94, -12.426_239),
            ("mono.flac", -12.041, -12.040_935),
            ("surround.flac", -13.25, -6.020_335),
        ] {
            let measured = measure(name).await;

            let gain = -18.0 - lufs;
            assert!(
                (measured.gain_db - gain).abs() <= TOLERANCE_DB,
                "{name}: gain {} against {gain}",
                measured.gain_db
            );
            assert!(
                (decibels(measured.peak) - peak_db).abs() <= TOLERANCE_DB,
                "{name}: peak {} dB against {peak_db}",
                decibels(measured.peak)
            );
        }
    }

    #[tokio::test]
    async fn tracks_together_have_the_loudness_ffmpeg_gives_them_joined_whatever_their_rates() {
        let measured = measure_group(&["stereo.flac", "quiet96.flac"], true).await;

        let together = measured.together.expect("every track was measured");
        assert!(
            (together.gain_db - (-18.0 - -16.621)).abs() <= TOLERANCE_DB,
            "gain {}",
            together.gain_db
        );
        assert!(
            (decibels(together.peak) - -12.040_935).abs() <= TOLERANCE_DB,
            "peak {} dB",
            decibels(together.peak)
        );
        assert_eq!(measured.tracks.len(), 2);
    }

    #[tokio::test]
    async fn tracks_not_asked_together_or_not_all_measured_have_no_common_value() {
        let apart = measure_group(&["stereo.flac", "quiet96.flac"], false).await;
        let broken = measure_group(&["stereo.flac", "absent.flac"], true).await;

        assert_eq!(apart.together, None);
        assert_eq!(broken.together, None);
        assert!(matches!(
            broken.tracks.as_slice(),
            [Some(Ok(_)), Some(Err(_))]
        ));
    }

    #[tokio::test]
    async fn tracks_with_nothing_to_measure_together_get_no_gain() {
        let measured = measure_group(&["silence.flac", "short.flac"], true).await;

        let together = measured.together.expect("every track was measured");
        assert_eq!(together.gain_db.to_bits(), 0.0_f64.to_bits());
        assert!((together.peak - 0.25).abs() < 0.001, "{}", together.peak);
    }

    #[tokio::test]
    async fn a_track_too_short_to_measure_gets_no_gain_and_its_peak() {
        let measured = measure("short.flac").await;

        assert_eq!(measured.gain_db.to_bits(), 0.0_f64.to_bits());
        assert!((measured.peak - 0.25).abs() < 0.001, "{}", measured.peak);
    }

    #[tokio::test]
    async fn silence_gets_no_gain_and_a_peak_of_zero() {
        let measured = measure("silence.flac").await;

        assert_eq!(measured.gain_db.to_bits(), 0.0_f64.to_bits());
        assert_eq!(measured.peak.to_bits(), 0.0_f64.to_bits());
    }

    #[tokio::test]
    async fn each_file_is_counted_whether_or_not_it_could_be_measured() {
        let (count, counted) = mpsc::channel();

        Analyzer::new()
            .measure(
                vec![group(&["stereo.flac", "absent.flac"], false)],
                Stopper::default(),
                move || move || count.send(()).expect("the test listens"),
            )
            .await
            .expect("the scan runs");

        // Ends once the counter is dropped, which a scan does when it ends.
        assert_eq!(counted.iter().count(), 2);
    }

    #[tokio::test]
    async fn a_scan_asked_to_stop_answers_without_the_files_it_did_not_measure() {
        let stopper = Stopper::default();
        stopper.stop();

        let measured = Analyzer::new()
            .measure(vec![group(&["stereo.flac"], true)], stopper, || || {})
            .await
            .expect("the scan answers");

        assert!(matches!(measured[0].tracks.as_slice(), [None]));
        assert_eq!(measured[0].together, None);
    }

    #[tokio::test]
    async fn a_scan_that_panics_outside_a_file_ends_without_an_answer() {
        let (count, counted) = mpsc::channel::<()>();

        let ended = Analyzer::new()
            .measure(
                vec![group(&["stereo.flac"], false)],
                Stopper::default(),
                move || {
                    move || {
                        let _held = &count;
                        panic!("the listener failed");
                    }
                },
            )
            .await;

        assert!(matches!(ended, Err(ScanError::Lost)), "{ended:?}");
        // What `begin` gave is gone too.
        assert!(counted.recv().is_err());
    }
}
