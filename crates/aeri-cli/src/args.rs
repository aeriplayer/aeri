//! The command line, as `clap` reads it.

use std::path::PathBuf;

use aeri_core::ReplayGainMode;
use aeri_player::PlaybackOrder;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// The library database. By default it is in the per-user data directory.
    #[arg(long, global = true, value_name = "PATH")]
    pub(crate) database: Option<PathBuf>,

    /// The settings file. By default it is `config.toml` in the per-user configuration directory,
    /// written with the defaults when it does not exist.
    #[arg(long, global = true, value_name = "PATH")]
    pub(crate) config: Option<PathBuf>,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Play FLAC and MP3 files through the default output device, or with no paths carry on
    /// where the last session left off.
    Play {
        /// Files to play, directories to search for them, and `.m3u` or `.m3u8` playlists.
        #[arg(value_name = "PATH")]
        paths: Vec<PathBuf>,

        /// How the files are played through. The last one used is kept.
        #[arg(long, value_enum)]
        order: Option<Order>,

        /// Output volume, in decibels below full volume, such as -6. Above 0 is full volume.
        #[arg(long, allow_negative_numbers = true, value_parser = decibels, value_name = "DB")]
        volume: Option<f32>,

        /// Which `ReplayGain` value to apply. Albums by default.
        #[arg(long, value_enum)]
        replaygain: Option<Gain>,

        /// How each track is named when it starts, as a format such as `{artist} - {title}`.
        #[arg(long, value_name = "FORMAT")]
        format: Option<String>,
    },

    /// Print the tracks of the library that a query matches, one to a line.
    Search {
        /// The query, quoted so the shell passes it as one argument: `"radiohead -live sort:date"`.
        #[arg(value_name = "QUERY")]
        query: String,

        /// How each track is printed, as a format. By default `[{artist} — ]{title}`.
        #[arg(long, value_name = "FORMAT")]
        format: Option<String>,
    },

    /// Make a playlist that a query fills and keeps current, and make it the one `play` plays.
    Autoplaylist {
        /// The playlist's name.
        #[arg(value_name = "NAME")]
        name: String,

        /// The query, quoted so the shell passes it as one argument.
        #[arg(value_name = "QUERY")]
        query: String,
    },

    /// Add a directory to the library, reading the tags of what is new or has changed.
    Scan {
        /// The directory to scan.
        #[arg(value_name = "DIR")]
        directory: PathBuf,
    },

    /// Make a playlist from an `.m3u` or `.m3u8` file, named after the file.
    Import {
        /// The playlist file.
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },

    /// Write a playlist to an `.m3u8` file.
    Export {
        /// The playlist's name.
        #[arg(value_name = "PLAYLIST")]
        playlist: String,

        /// The file to write.
        #[arg(value_name = "FILE")]
        file: PathBuf,

        /// Replace the file if it exists.
        #[arg(long)]
        force: bool,
    },
}

/// `--order`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Order {
    /// Each file once, in order.
    Default,
    /// The same file again and again.
    RepeatTrack,
    /// All the files, again and again.
    RepeatPlaylist,
    /// Every file once, in a random order, and again.
    Shuffle,
}

impl From<Order> for PlaybackOrder {
    fn from(order: Order) -> Self {
        match order {
            Order::Default => Self::Default,
            Order::RepeatTrack => Self::RepeatTrack,
            Order::RepeatPlaylist => Self::RepeatPlaylist,
            Order::Shuffle => Self::Shuffle,
        }
    }
}

/// `--replaygain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Gain {
    /// Apply none.
    Off,
    /// Level each file alone.
    Track,
    /// Keep an album's balance.
    Album,
}

impl From<Gain> for ReplayGainMode {
    fn from(gain: Gain) -> Self {
        match gain {
            Gain::Off => Self::Off,
            Gain::Track => Self::Track,
            Gain::Album => Self::Album,
        }
    }
}

fn decibels(text: &str) -> Result<f32, String> {
    text.parse::<f32>()
        .ok()
        .filter(|db| db.is_finite())
        .ok_or_else(|| format!("`{text}` is not a number of decibels"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    type Parsed = (Vec<PathBuf>, Option<Order>, Option<f32>, Option<Gain>);

    fn play(arguments: &[&str]) -> Result<Parsed, clap::Error> {
        let mut line = vec!["aeri", "play"];
        line.extend(arguments);
        Cli::try_parse_from(line).map(|cli| match cli.command {
            Command::Play {
                paths,
                order,
                volume,
                replaygain,
                ..
            } => (paths, order, volume, replaygain),
            other => panic!("not play: {other:?}"),
        })
    }

    #[test]
    fn several_paths_and_no_flags_use_the_defaults() {
        let (paths, order, volume, gain) = play(&["a.flac", "dir", "list.m3u"]).expect("parses");

        assert_eq!(
            paths,
            [
                PathBuf::from("a.flac"),
                PathBuf::from("dir"),
                PathBuf::from("list.m3u")
            ]
        );
        assert_eq!(order, None);
        assert_eq!(volume, None);
        assert_eq!(gain, None);
    }

    #[test]
    fn every_order_is_spelled_as_its_variant() {
        for (name, expected) in [
            ("default", Order::Default),
            ("repeat-track", Order::RepeatTrack),
            ("repeat-playlist", Order::RepeatPlaylist),
            ("shuffle", Order::Shuffle),
        ] {
            let (_, order, _, _) = play(&["--order", name, "a.flac"]).expect("parses");
            assert_eq!(order, Some(expected), "{name}");
        }
    }

    #[test]
    fn every_replaygain_mode_is_spelled_as_its_variant() {
        for (name, expected) in [
            ("off", Gain::Off),
            ("track", Gain::Track),
            ("album", Gain::Album),
        ] {
            let (_, _, _, gain) = play(&["--replaygain", name, "a.flac"]).expect("parses");
            assert_eq!(gain, Some(expected), "{name}");
        }
    }

    #[test]
    fn the_flags_map_onto_the_players_types() {
        assert_eq!(PlaybackOrder::from(Order::Default), PlaybackOrder::Default);
        assert_eq!(
            PlaybackOrder::from(Order::RepeatTrack),
            PlaybackOrder::RepeatTrack
        );
        assert_eq!(
            PlaybackOrder::from(Order::RepeatPlaylist),
            PlaybackOrder::RepeatPlaylist
        );
        assert_eq!(PlaybackOrder::from(Order::Shuffle), PlaybackOrder::Shuffle);
        assert_eq!(ReplayGainMode::from(Gain::Off), ReplayGainMode::Off);
        assert_eq!(ReplayGainMode::from(Gain::Track), ReplayGainMode::Track);
        assert_eq!(ReplayGainMode::from(Gain::Album), ReplayGainMode::Album);
    }

    #[test]
    fn a_negative_volume_is_a_value_not_a_flag() {
        let (paths, _, volume, _) = play(&["--volume", "-6.5", "a.flac"]).expect("parses");

        assert_eq!(volume, Some(-6.5));
        assert_eq!(paths, [PathBuf::from("a.flac")]);
        assert_eq!(
            play(&["--volume=-3", "a.flac"]).expect("parses").2,
            Some(-3.0)
        );
    }

    #[test]
    fn a_volume_that_is_not_a_finite_number_is_refused() {
        for bad in ["loud", "nan", "inf", ""] {
            let error = play(&["--volume", bad, "a.flac"]).expect_err(bad);
            assert!(error.to_string().contains("decibels"), "{bad}: {error}");
        }
        assert!(play(&["--volume=-inf", "a.flac"]).is_err());
    }

    #[test]
    fn playing_with_no_paths_carries_on_the_last_session() {
        let (paths, ..) = play(&[]).expect("no path is needed");

        assert_eq!(paths, Vec::<PathBuf>::new());
    }

    fn parsed(arguments: &[&str]) -> Result<Cli, clap::Error> {
        let mut line = vec!["aeri"];
        line.extend(arguments);
        Cli::try_parse_from(line)
    }

    #[test]
    fn the_config_flag_comes_before_or_after_the_command() {
        for line in [
            ["--config", "/x/config.toml", "scan", "/music"],
            ["scan", "/music", "--config", "/x/config.toml"],
        ] {
            let cli = parsed(&line).expect("parses");

            assert_eq!(
                cli.config,
                Some(PathBuf::from("/x/config.toml")),
                "{line:?}"
            );
        }
        assert_eq!(parsed(&["scan", "/music"]).expect("parses").config, None);
    }

    #[test]
    fn the_database_flag_comes_before_or_after_the_command() {
        for line in [
            ["--database", "/x/lib.db", "scan", "/music"],
            ["scan", "/music", "--database", "/x/lib.db"],
        ] {
            let cli = parsed(&line).expect("parses");

            assert_eq!(cli.database, Some(PathBuf::from("/x/lib.db")), "{line:?}");
        }
        assert_eq!(parsed(&["scan", "/music"]).expect("parses").database, None);
    }

    #[test]
    fn scan_import_and_export_take_their_arguments() {
        let scan = parsed(&["scan", "/music"]).expect("parses");
        assert!(
            matches!(scan.command, Command::Scan { directory } if directory == Path::new("/music"))
        );

        let import = parsed(&["import", "a.m3u8"]).expect("parses");
        assert!(matches!(import.command, Command::Import { file } if file == Path::new("a.m3u8")));

        let export = parsed(&["export", "My List", "out.m3u8", "--force"]).expect("parses");
        assert!(matches!(
            export.command,
            Command::Export { playlist, file, force: true }
                if playlist == "My List" && file == Path::new("out.m3u8")
        ));
        let plain = parsed(&["export", "x", "y.m3u8"]).expect("parses");
        assert!(matches!(
            plain.command,
            Command::Export { force: false, .. }
        ));
    }

    #[test]
    fn a_command_missing_its_arguments_is_a_usage_error() {
        for line in [&["scan"][..], &["import"], &["export", "x"], &[]] {
            assert!(parsed(line).is_err(), "{line:?}");
        }
    }

    #[test]
    fn search_and_autoplaylist_take_a_query_and_search_and_play_a_format() {
        let search = parsed(&["search", "a b", "--format", "{title}"]).expect("parses");
        assert!(matches!(
            search.command,
            Command::Search { query, format: Some(format) } if query == "a b" && format == "{title}"
        ));
        let auto = parsed(&["autoplaylist", "Mine", "artist:x"]).expect("parses");
        assert!(matches!(
            auto.command,
            Command::Autoplaylist { name, query } if name == "Mine" && query == "artist:x"
        ));
        let play = parsed(&["play", "--format", "{title}", "a.flac"]).expect("parses");
        assert!(matches!(
            play.command,
            Command::Play { format: Some(format), .. } if format == "{title}"
        ));
        assert!(parsed(&["search"]).is_err());
        assert!(parsed(&["autoplaylist", "only-a-name"]).is_err());
    }

    #[test]
    fn an_unknown_order_is_refused() {
        assert!(play(&["--order", "sideways", "a.flac"]).is_err());
    }
}
