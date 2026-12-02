// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Conversion between [`SystemTime`] and a manifest `mtime`: a signed count of
//! microseconds since 1970-01-01T00:00:00 UTC, negative for earlier times.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The manifest `mtime` of `time`, rounded down to a whole microsecond, as
/// the Python implementation's `st_mtime_ns // 1000` is.
///
/// Returns `None` when the result does not fit in `i64`, about 292,000 years
/// from 1970.
pub(crate) fn to_micros(time: SystemTime) -> Option<i64> {
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i128::try_from(after.as_nanos()).ok()?,
        Err(before) => i128::try_from(before.duration().as_nanos())
            .ok()?
            .checked_neg()?,
    };
    i64::try_from(nanos.div_euclid(1000)).ok()
}

/// The [`SystemTime`] of a manifest `mtime`, or `None` when the platform
/// cannot represent it.
pub(crate) fn from_micros(micros: i64) -> Option<SystemTime> {
    let offset = Duration::from_micros(micros.unsigned_abs());
    if micros >= 0 {
        UNIX_EPOCH.checked_add(offset)
    } else {
        UNIX_EPOCH.checked_sub(offset)
    }
}

/// The manifest `mtime` of `meta`, the metadata of the file at `path`. The
/// error for a time outside the `i64` range names the file.
pub(crate) fn of_metadata(meta: &std::fs::Metadata, path: &std::path::Path) -> crate::Result<i64> {
    of_time(meta.modified()?, path)
}

/// The manifest `mtime` of `modified`, the modification time of the file at
/// `path`. The error for a time outside the `i64` range names the file.
fn of_time(modified: SystemTime, path: &std::path::Path) -> crate::Result<i64> {
    to_micros(modified).ok_or_else(|| {
        crate::SnapshotError::Task(format!(
            "{}: file modification time {modified:?} is outside the range of a manifest mtime",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_time_in_range() {
        let path = std::path::Path::new("dir/a.txt");
        assert_eq!(of_time(UNIX_EPOCH, path).unwrap(), 0);
    }

    /// `SystemTime` on Unix reaches past the `i64` microsecond range.
    #[cfg(unix)]
    #[test]
    fn of_time_out_of_range_is_a_task_error() {
        let path = std::path::Path::new("dir/a.txt");
        let t = UNIX_EPOCH + Duration::from_micros(i64::MAX as u64 + 1);
        assert_eq!(
            of_time(t, path).unwrap_err().to_string(),
            "Task error: dir/a.txt: file modification time SystemTime { tv_sec: 9223372036854, tv_nsec: 775808000 } is outside the range of a manifest mtime"
        );
    }

    #[test]
    fn after_epoch() {
        let t = UNIX_EPOCH + Duration::from_micros(1_577_836_800_000_000);
        assert_eq!(to_micros(t), Some(1_577_836_800_000_000));
        assert_eq!(from_micros(1_577_836_800_000_000), Some(t));
    }

    #[test]
    fn epoch_is_zero() {
        assert_eq!(to_micros(UNIX_EPOCH), Some(0));
        assert_eq!(from_micros(0), Some(UNIX_EPOCH));
    }

    #[test]
    fn before_epoch_is_negative() {
        let t = UNIX_EPOCH - Duration::from_secs(315_619_200);
        assert_eq!(to_micros(t), Some(-315_619_200_000_000));
        assert_eq!(from_micros(-315_619_200_000_000), Some(t));
    }

    /// Sub-microsecond times round toward negative infinity on both sides of
    /// the epoch, as Python's floor division does. The offsets are whole
    /// multiples of 100 ns, the resolution of `SystemTime` on Windows.
    #[test]
    fn rounds_down() {
        assert_eq!(to_micros(UNIX_EPOCH + Duration::from_nanos(1_900)), Some(1));
        assert_eq!(to_micros(UNIX_EPOCH - Duration::from_nanos(100)), Some(-1));
        assert_eq!(
            to_micros(UNIX_EPOCH - Duration::from_nanos(1_000)),
            Some(-1)
        );
        assert_eq!(
            to_micros(UNIX_EPOCH - Duration::from_nanos(1_100)),
            Some(-2)
        );
    }

    /// The `i64` bounds round-trip wherever the platform can represent them.
    /// Unix can; Windows cannot represent times before 1601.
    #[test]
    fn i64_bounds() {
        for micros in [i64::MIN, i64::MAX] {
            if let Some(t) = from_micros(micros) {
                assert_eq!(to_micros(t), Some(micros));
            }
        }
        #[cfg(unix)]
        assert!(from_micros(i64::MIN).is_some() && from_micros(i64::MAX).is_some());
    }

    #[test]
    fn out_of_i64_range_is_none() {
        let Some(t) = UNIX_EPOCH.checked_add(Duration::from_micros(i64::MAX as u64 + 1)) else {
            return; // This platform cannot represent the time at all.
        };
        assert_eq!(to_micros(t), None);
    }
}
