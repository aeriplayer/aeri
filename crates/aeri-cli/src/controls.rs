//! What the keys change, as plain arithmetic.

use std::time::Duration;

use aeri_player::{
    PlaybackOrder, Player, PlayerError, PlayerState, Seek, VOLUME_STEP_DB, step_volume,
};

use crate::keys::Action;

/// Does what `action` asks of the player. `state` is the player's state when the key was
/// pressed, which the relative actions (volume, order, stop-after-current) start from.
///
/// [`Action::Quit`] is for the caller: it asks the player for nothing.
pub(crate) async fn apply(
    action: Action,
    player: &Player,
    state: &PlayerState,
) -> Result<(), PlayerError> {
    match action {
        Action::TogglePause => player.toggle_pause().await,
        Action::Next => player.next().await,
        Action::Previous => player.previous().await,
        Action::SeekForward => player.seek(Seek::Forward(SEEK_STEP)).await,
        Action::SeekBack => player.seek(Seek::Back(SEEK_STEP)).await,
        Action::VolumeUp => {
            player
                .set_volume(step_volume(state.volume, VOLUME_STEP_DB))
                .await
        }
        Action::VolumeDown => {
            player
                .set_volume(step_volume(state.volume, -VOLUME_STEP_DB))
                .await
        }
        Action::CycleOrder => player.set_order(next_order(state.order)).await,
        Action::ToggleStopAfterCurrent => {
            player
                .set_stop_after_current(!state.stop_after_current)
                .await
        }
        Action::Quit => Ok(()),
    }
}

/// How far the left and right keys seek.
pub(crate) const SEEK_STEP: Duration = Duration::from_secs(5);

/// The order after `order` when cycling: default, repeat track, repeat playlist, shuffle.
pub(crate) fn next_order(order: PlaybackOrder) -> PlaybackOrder {
    match order {
        PlaybackOrder::Default => PlaybackOrder::RepeatTrack,
        PlaybackOrder::RepeatTrack => PlaybackOrder::RepeatPlaylist,
        PlaybackOrder::RepeatPlaylist => PlaybackOrder::Shuffle,
        PlaybackOrder::Shuffle | _ => PlaybackOrder::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_leads_to_the_next_and_the_cycle_closes() {
        let mut order = PlaybackOrder::Default;
        let mut seen = Vec::new();
        for _ in 0..4 {
            order = next_order(order);
            seen.push(order);
        }

        assert_eq!(
            seen,
            [
                PlaybackOrder::RepeatTrack,
                PlaybackOrder::RepeatPlaylist,
                PlaybackOrder::Shuffle,
                PlaybackOrder::Default,
            ]
        );
    }

    #[test]
    fn seek_steps_five_seconds_and_volume_two_decibels() {
        assert_eq!(SEEK_STEP, Duration::from_secs(5));
        assert!((VOLUME_STEP_DB - 2.0).abs() < f32::EPSILON);
    }

    // ---- apply, against a real player over the fake sink ----

    mod with_a_player {
        use std::num::NonZeroUsize;
        use std::path::PathBuf;
        use std::sync::Arc;

        use aeri_core::{PlaybackState, Source, Track, Transport};
        use aeri_player::{FakeSink, FakeSinkObserver, PlaylistId};
        use tokio::sync::watch;
        use tokio::time::timeout;

        use super::*;

        const PATIENCE: Duration = Duration::from_secs(10);

        struct Rig {
            _database: tempfile::TempDir,
            player: Player,
            observer: FakeSinkObserver,
            roster: watch::Receiver<PlayerState>,
            playback: watch::Receiver<PlaybackState>,
            list: PlaylistId,
        }

        impl Rig {
            fn state(&self) -> PlayerState {
                self.roster.borrow().clone()
            }

            async fn apply(&self, action: Action) -> Result<(), PlayerError> {
                apply(action, &self.player, &self.state()).await
            }

            async fn playing(&mut self) {
                timeout(
                    PATIENCE,
                    self.playback.wait_for(|state| {
                        matches!(
                            state,
                            PlaybackState::Active {
                                transport: Transport::Playing,
                                ..
                            }
                        )
                    }),
                )
                .await
                .expect("it started playing in time")
                .expect("the engine is running");
            }

            fn transport(&self) -> Option<Transport> {
                match &*self.playback.borrow() {
                    PlaybackState::Active { transport, .. } => Some(*transport),
                    _ => None,
                }
            }
        }

        fn song(name: &str) -> Arc<Track> {
            let path = PathBuf::from(name);
            Arc::new(Track::new(Source::File(path)))
        }

        async fn rig(count: usize) -> Rig {
            let sink = FakeSink::new(NonZeroUsize::new(4_096).expect("non-zero"));
            let observer = sink.observer();
            observer.hold();
            let database = tempfile::tempdir().expect("a temporary directory");
            let player = Player::with_fake_sink(sink, 1, &database.path().join("library.db"))
                .expect("the threads start");
            let roster = player.subscribe();
            let playback = player.playback();
            let list = player
                .create_playlist("list".to_owned())
                .await
                .expect("running");
            player
                .append_tracks(list, (0..count).map(|_| song("sine.flac")).collect())
                .await
                .expect("exists");
            Rig {
                _database: database,
                player,
                observer,
                roster,
                playback,
                list,
            }
        }

        #[tokio::test]
        async fn the_volume_keys_step_the_players_volume_down_and_up() {
            let rig = rig(1).await;

            rig.apply(Action::VolumeDown).await.expect("applied");
            rig.apply(Action::VolumeDown).await.expect("applied");
            assert!((rig.state().volume.db() + 4.0).abs() < 1e-3);
            rig.apply(Action::VolumeUp).await.expect("applied");
            assert!((rig.state().volume.db() + 2.0).abs() < 1e-3);
        }

        #[tokio::test]
        async fn the_order_key_cycles_the_players_order() {
            let rig = rig(1).await;

            rig.apply(Action::CycleOrder).await.expect("applied");
            assert_eq!(rig.state().order, PlaybackOrder::RepeatTrack);
            rig.apply(Action::CycleOrder).await.expect("applied");
            assert_eq!(rig.state().order, PlaybackOrder::RepeatPlaylist);
        }

        #[tokio::test]
        async fn the_stop_key_toggles_stop_after_current_on_and_off() {
            let rig = rig(1).await;

            rig.apply(Action::ToggleStopAfterCurrent)
                .await
                .expect("applied");
            assert!(rig.state().stop_after_current);
            rig.apply(Action::ToggleStopAfterCurrent)
                .await
                .expect("applied");
            assert!(!rig.state().stop_after_current);
        }

        #[tokio::test]
        async fn the_space_key_pauses_and_resumes() {
            let mut rig = rig(1).await;
            rig.player.play().await.expect("plays");
            rig.observer.allow(5_000);
            rig.playing().await;

            rig.apply(Action::TogglePause).await.expect("applied");
            assert_eq!(rig.transport(), Some(Transport::Paused));
            rig.apply(Action::TogglePause).await.expect("applied");
            rig.playing().await;
        }

        #[tokio::test]
        async fn the_skip_keys_move_through_the_playlist() {
            let rig = rig(3).await;
            rig.player.play().await.expect("plays");
            let at = |index: usize| rig.state().playlists[0].entries()[index].id;
            let current = |rig: &Rig| {
                let item = rig.state().current?;
                Some(item.entry()?.entry)
            };
            assert_eq!(current(&rig), Some(at(0)));

            rig.apply(Action::Next).await.expect("applied");
            rig.apply(Action::Next).await.expect("applied");
            assert_eq!(current(&rig), Some(at(2)));
            rig.apply(Action::Previous).await.expect("applied");
            assert_eq!(current(&rig), Some(at(1)));
            assert_eq!(rig.state().active, Some(rig.list));
        }

        #[tokio::test]
        async fn the_arrow_keys_seek_forward_and_back_by_five_seconds() {
            let rig = rig(1).await;
            rig.player.play().await.expect("plays");

            // The fixture is one second long: five seconds ahead is past its end, five back
            // clamps to its start.
            assert!(rig.apply(Action::SeekForward).await.is_err());
            assert!(rig.apply(Action::SeekBack).await.is_ok());
        }

        #[tokio::test]
        async fn quit_asks_nothing_of_the_player() {
            let rig = rig(1).await;

            rig.apply(Action::Quit).await.expect("applied");

            assert_eq!(rig.state().current, None);
        }
    }
}
