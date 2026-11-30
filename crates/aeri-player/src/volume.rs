//! How far the volume keys move it, in decibels, the same in every frontend.

use aeri_core::Volume;

/// How much the up and down keys change the volume, in decibels.
pub const VOLUME_STEP_DB: f32 = 2.0;

/// Below this the next step down is silence, and the first step up from silence lands here.
const FLOOR_DB: f32 = -60.0;

/// The volume `delta_db` decibels above `current`, clamped to full volume at the top, and to
/// silence below `FLOOR_DB`, from which it can still climb.
#[must_use]
pub fn step_volume(current: Volume, delta_db: f32) -> Volume {
    let db = current.db().max(FLOOR_DB) + delta_db;
    if db < FLOOR_DB {
        Volume::SILENT
    } else {
        Volume::from_db(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(volume: Volume) -> f32 {
        volume.db()
    }

    #[test]
    fn stepping_down_lowers_the_volume_by_the_step() {
        let lowered = step_volume(Volume::UNITY, -VOLUME_STEP_DB);

        assert!((db(lowered) + 2.0).abs() < 1e-4, "{}", db(lowered));
        assert!((db(step_volume(lowered, -VOLUME_STEP_DB)) + 4.0).abs() < 1e-4);
    }

    #[test]
    fn stepping_up_from_below_full_raises_it_and_stops_at_full() {
        let quiet = Volume::from_db(-10.0);

        assert!((db(step_volume(quiet, VOLUME_STEP_DB)) + 8.0).abs() < 1e-4);
        assert_eq!(step_volume(Volume::UNITY, VOLUME_STEP_DB), Volume::UNITY);
        assert_eq!(
            step_volume(Volume::from_db(-1.0), VOLUME_STEP_DB),
            Volume::UNITY
        );
    }

    #[test]
    fn below_the_floor_the_next_step_down_is_silence() {
        assert_eq!(
            step_volume(Volume::from_db(-59.0), -VOLUME_STEP_DB),
            Volume::SILENT
        );
        assert_eq!(
            step_volume(Volume::from_db(-60.0), -VOLUME_STEP_DB),
            Volume::SILENT
        );
        assert!((db(step_volume(Volume::from_db(-57.0), -VOLUME_STEP_DB)) + 59.0).abs() < 1e-3);
    }

    #[test]
    fn a_step_that_lands_exactly_on_the_floor_is_still_a_sound() {
        assert!(
            db(Volume::from_db(-60.0)).to_bits() == (-60.0_f32).to_bits(),
            "{}",
            db(Volume::from_db(-60.0))
        );
        assert_ne!(step_volume(Volume::from_db(-60.0), 0.0), Volume::SILENT);
    }

    #[test]
    fn silence_can_be_climbed_out_of_and_stays_silent_going_down() {
        let first = step_volume(Volume::SILENT, VOLUME_STEP_DB);

        assert!((db(first) + 58.0).abs() < 1e-3, "{}", db(first));
        assert_eq!(step_volume(Volume::SILENT, -VOLUME_STEP_DB), Volume::SILENT);
    }
}
