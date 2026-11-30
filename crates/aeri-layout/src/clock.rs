//! A length of time as a player shows it.

/// `seconds` as `m:ss`, or `h:mm:ss` from an hour on, so `5:04` and `1:02:03`.
#[must_use]
pub fn clock(seconds: u64) -> String {
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        format!("{minutes}:{seconds:02}")
    } else {
        format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn under_an_hour_it_is_minutes_and_two_digit_seconds() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(36), "0:36");
        assert_eq!(clock(304), "5:04");
        assert_eq!(clock(3_599), "59:59");
    }

    #[test]
    fn from_an_hour_on_it_has_hours_and_two_digit_minutes() {
        assert_eq!(clock(3_600), "1:00:00");
        assert_eq!(clock(3_723), "1:02:03");
        assert_eq!(clock(36_000), "10:00:00");
    }
}
