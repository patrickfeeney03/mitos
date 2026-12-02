use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .try_into()
        .unwrap_or(i64::MAX)
}

/// Format elapsed UTC seconds; offsets do not affect relative time.
pub(super) fn format_relative_time(timestamp: i64, now: i64) -> String {
    let elapsed = i128::from(now) - i128::from(timestamp);
    let seconds = elapsed.unsigned_abs();
    let (duration, unit) = [
        (365 * 24 * 60 * 60, "year"),
        (30 * 24 * 60 * 60, "month"),
        (24 * 60 * 60, "day"),
        (60 * 60, "hour"),
        (60, "minute"),
        (1, "second"),
    ]
    .into_iter()
    .find(|(duration, _)| seconds >= *duration)
    .unwrap_or((1, "second"));
    let value = seconds / duration;
    let plural = if value == 1 { "" } else { "s" };
    let direction = if elapsed >= 0 { "ago" } else { "from now" };
    format!("{value} {unit}{plural} {direction}")
}

/// Format elapsed time in a few columns, such as `5m`, `3d` or `2mo`.
/// Future timestamps from clock skew show their distance the same way.
pub(super) fn format_compact_age(timestamp: i64, now: i64) -> String {
    let seconds = (i128::from(now) - i128::from(timestamp)).unsigned_abs();
    let (duration, unit) = [
        (365 * 24 * 60 * 60, "y"),
        (30 * 24 * 60 * 60, "mo"),
        (7 * 24 * 60 * 60, "w"),
        (24 * 60 * 60, "d"),
        (60 * 60, "h"),
        (60, "m"),
    ]
    .into_iter()
    .find(|(duration, _)| seconds >= *duration)
    .unwrap_or((1, "s"));
    format!("{}{unit}", seconds / duration)
}

/// Days after which a commit is fully faded in recency coloring.
const FADED_DAYS: f64 = 2.0 * 365.0;

/// How recent a commit is, from 1.0 now to 0.0 after two years. A log scale
/// keeps days, weeks and months distinct instead of crowding them near 1.0.
pub(super) fn recency(timestamp: i64, now: i64) -> f32 {
    let days = ((i128::from(now) - i128::from(timestamp)).max(0) as f64) / 86_400.0;
    (1.0 - (1.0 + days).ln() / (1.0 + FADED_DAYS).ln()).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::{format_compact_age, format_relative_time, recency};

    #[test]
    fn compact_ages_use_the_largest_whole_unit() {
        const DAY: i64 = 86_400;
        for (seconds, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h"),
            (DAY, "1d"),
            (6 * DAY, "6d"),
            (7 * DAY, "1w"),
            (29 * DAY, "4w"),
            (30 * DAY, "1mo"),
            (364 * DAY, "12mo"),
            (365 * DAY, "1y"),
            (-2 * DAY, "2d"),
        ] {
            assert_eq!(format_compact_age(1_000_000, 1_000_000 + seconds), expected);
        }
        assert!(format_compact_age(i64::MIN, i64::MAX).ends_with('y'));
    }

    #[test]
    fn recency_fades_on_a_log_scale_over_two_years() {
        const DAY: i64 = 86_400;
        let at = |days: i64| recency(0, days * DAY);
        assert_eq!(at(0), 1.0);
        assert_eq!(recency(DAY, 0), 1.0, "future commits are as recent as now");
        let samples = [at(1), at(7), at(30), at(365)];
        assert!(
            samples.windows(2).all(|pair| pair[0] > pair[1]),
            "{samples:?}"
        );
        assert!(at(7) > 0.5 && at(30) > 0.4 && at(365) < 0.2, "{samples:?}");
        assert_eq!(at(730), 0.0);
        assert_eq!(at(10_000), 0.0);
        assert_eq!(recency(i64::MIN, i64::MAX), 0.0);
    }

    #[test]
    fn relative_time_handles_unit_boundaries_and_future_dates() {
        for (seconds, expected) in [
            (0, "0 seconds ago"),
            (1, "1 second ago"),
            (59, "59 seconds ago"),
            (60, "1 minute ago"),
            (120, "2 minutes ago"),
            (3599, "59 minutes ago"),
            (3600, "1 hour ago"),
            (86399, "23 hours ago"),
            (86400, "1 day ago"),
            (30 * 86400, "1 month ago"),
            (365 * 86400, "1 year ago"),
            (-1, "1 second from now"),
            (-120, "2 minutes from now"),
        ] {
            assert_eq!(
                format_relative_time(1_000_000, 1_000_000 + seconds),
                expected
            );
        }
    }

    #[test]
    fn extreme_timestamps_do_not_overflow() {
        assert!(format_relative_time(i64::MIN, i64::MAX).ends_with("years ago"));
        assert!(format_relative_time(i64::MAX, i64::MIN).ends_with("years from now"));
    }
}
