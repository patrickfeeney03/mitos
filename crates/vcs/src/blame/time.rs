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

/// Place each commit on its file's own age scale: 1.0 for the file's newest
/// commit and 0.0 for its oldest. A log scale over days keeps commits from the
/// same day close together while days, weeks and months stay apart, even when
/// one ancient commit stretches the range. Undated commits count as oldest.
pub(super) fn file_heat(timestamps: &[Option<i64>]) -> Vec<f32> {
    let dated = || timestamps.iter().flatten().copied();
    let (Some(newest), Some(oldest)) = (dated().max(), dated().min()) else {
        return vec![0.0; timestamps.len()];
    };
    let distance = |seconds: i64| {
        let days = (i128::from(newest) - i128::from(seconds)) as f64 / 86_400.0;
        (1.0 + days).ln()
    };
    let span = distance(oldest);
    timestamps
        .iter()
        .map(|timestamp| match *timestamp {
            None => 0.0,
            Some(_) if span == 0.0 => 1.0,
            Some(seconds) => (1.0 - distance(seconds) / span).clamp(0.0, 1.0) as f32,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{file_heat, format_compact_age, format_relative_time};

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
    fn heat_spans_each_file_from_its_oldest_to_its_newest_commit() {
        const DAY: i64 = 86_400;
        // Commits from 3 days to 8 weeks old, as in a young project.
        let now = 100 * DAY;
        let heat = file_heat(&[3, 4, 10, 21, 56].map(|days| Some(now - days * DAY)));
        assert_eq!(heat[0], 1.0);
        assert_eq!(heat[4], 0.0);
        assert!(heat.windows(2).all(|pair| pair[0] > pair[1]), "{heat:?}");
        assert!(
            heat[1] > 0.75 && heat[2] < 0.6 && heat[3] < 0.35,
            "{heat:?}"
        );

        // Shifting every commit by the same amount keeps the colors.
        let older = file_heat(&[3, 4, 10, 21, 56].map(|days| Some(now - (days + 900) * DAY)));
        assert_eq!(heat, older);

        // Same-day commits stay close even beside a much older commit.
        let burst = file_heat(&[Some(now), Some(now - 3600), Some(now - 2000 * DAY)]);
        assert!(burst[0] - burst[1] < 0.01, "{burst:?}");
    }

    #[test]
    fn heat_handles_single_undated_and_extreme_commits() {
        assert_eq!(file_heat(&[Some(5), Some(5)]), [1.0, 1.0]);
        assert_eq!(file_heat(&[Some(5), None]), [1.0, 0.0]);
        assert_eq!(file_heat(&[None, None]), [0.0, 0.0]);
        assert!(file_heat(&[]).is_empty());
        assert_eq!(file_heat(&[Some(i64::MAX), Some(i64::MIN)]), [1.0, 0.0]);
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
