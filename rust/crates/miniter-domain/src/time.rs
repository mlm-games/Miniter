use serde::{Deserialize, Serialize};
use std::ops::{Add, Sub};

macro_rules! impl_micros_common {
    ($ty:ident) => {
        impl $ty {
            pub const ZERO: Self = Self(0);

            pub fn from_micros(us: i64) -> Self {
                Self(us)
            }

            pub fn from_secs(s: f64) -> Self {
                Self((s * 1_000_000.0) as i64)
            }

            pub fn as_micros(self) -> i64 {
                self.0
            }

            pub fn as_secs_f64(self) -> f64 {
                self.0 as f64 / 1_000_000.0
            }

            pub fn clamp_non_negative(self) -> Self {
                Self(self.0.max(0))
            }
        }
    };
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
pub struct Timestamp(pub i64);

impl_micros_common!(Timestamp);

impl Timestamp {
    pub fn from_millis(ms: f64) -> Self {
        Self((ms * 1_000.0) as i64)
    }

    pub fn as_millis_f64(self) -> f64 {
        self.0 as f64 / 1_000.0
    }
}

impl Add<MediaDuration> for Timestamp {
    type Output = Self;
    fn add(self, rhs: MediaDuration) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl Sub for Timestamp {
    type Output = MediaDuration;
    fn sub(self, rhs: Self) -> MediaDuration {
        MediaDuration(self.0.saturating_sub(rhs.0))
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
pub struct MediaDuration(pub i64);

impl_micros_common!(MediaDuration);

impl MediaDuration {
    pub fn is_zero(self) -> bool {
        self.0 == 0
    }

    pub fn is_positive(self) -> bool {
        self.0 > 0
    }

    pub fn is_negative(self) -> bool {
        self.0 < 0
    }
}

impl Add for MediaDuration {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl Sub for MediaDuration {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Timestamp,
    pub end: Timestamp,
}

impl TimeRange {
    pub fn new(start: Timestamp, end: Timestamp) -> Self {
        debug_assert!(start <= end, "TimeRange start must be <= end");
        Self { start, end }
    }

    pub fn duration(self) -> MediaDuration {
        self.end - self.start
    }

    pub fn contains(self, t: Timestamp) -> bool {
        t >= self.start && t < self.end
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let s = self.start.max(other.start);
        let e = self.end.min(other.end);
        if s < e {
            Some(Self { start: s, end: e })
        } else {
            None
        }
    }
}

/// Scale integer microseconds by a float ratio (clip `speed`) rounding to
/// nearest instead of truncating. Truncation biases every trim/split by up to
/// 1µs in one direction and accumulates across repeated edits; rounding keeps
/// the error bounded at ±0.5µs per operation.

pub fn scale_us_round(us: i64, ratio: f64) -> i64 {
    if !ratio.is_finite() {
        return us;
    }
    (us as f64 * ratio).round() as i64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRate {
    num: i64,
    den: i64,
}

impl FrameRate {
    pub fn new(num: i64, den: i64) -> Self {
        Self {
            num: num.max(1),
            den: den.max(1),
        }
    }

    pub fn frame_at(self, micros: i64) -> i64 {
        let divisor = 1_000_000 * i128::from(self.den);
        saturate((i128::from(micros) * i128::from(self.num)).div_euclid(divisor))
    }

    pub fn nearest_frame(self, micros: i64) -> i64 {
        let divisor = 1_000_000 * i128::from(self.den);
        saturate((i128::from(micros) * i128::from(self.num) + divisor / 2).div_euclid(divisor))
    }

    fn micros_parts(self, frames: i64) -> (i128, i128) {
        let scaled = i128::from(frames) * i128::from(self.den);
        let divisor = i128::from(self.num);
        let seconds = scaled.div_euclid(divisor);
        let fraction = scaled.rem_euclid(divisor) * 1_000_000;
        let whole = i128::from(saturate(seconds)) * 1_000_000 + fraction / divisor;
        (whole, fraction % divisor)
    }

    pub fn frame_start_us(self, frame: i64) -> i64 {
        let (whole, remainder) = self.micros_parts(frame);
        saturate(whole + i128::from(remainder != 0))
    }

    pub fn duration_us(self, frames: i64) -> i64 {
        let (whole, remainder) = self.micros_parts(frames);
        saturate(whole + i128::from(frames < 0 && remainder != 0))
    }

    pub fn nearest_us(self, frames: i64) -> i64 {
        let (whole, remainder) = self.micros_parts(frames);
        saturate(whole + i128::from(remainder * 2 >= i128::from(self.num)))
    }
}

fn saturate(value: i128) -> i64 {
    value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Inverse of [`scale_us_round`]: timeline microseconds per source microsecond.
/// Non-finite or zero ratios pass the value through; callers validate speed.
pub fn unscale_us_round(us: i64, ratio: f64) -> i64 {
    if !ratio.is_finite() || ratio == 0.0 {
        return us;
    }
    (us as f64 / ratio).round() as i64
}

#[cfg(test)]
mod time_scale_tests {
    use super::*;

    #[test]
    fn fractional_frame_boundaries_round_trip_without_drift() {
        let rate = super::FrameRate::new(30_000, 1001);
        assert_eq!(rate.duration_us(1), 33_366);
        assert_eq!(rate.frame_start_us(1), 33_367);
        for frame in [-123_456, -1, 0, 1, 123_456, 10_000_000] {
            let start = rate.frame_start_us(frame);
            assert_eq!(rate.frame_at(start), frame);
            assert_eq!(rate.frame_at(start - 1), frame - 1);
            assert_eq!(rate.nearest_frame(rate.nearest_us(frame)), frame);
        }
    }

    #[test]
    fn scale_rounds_instead_of_truncating() {
        assert_eq!(scale_us_round(7, 0.5), 4);
        assert_eq!(scale_us_round(7, 2.0), 14);
        assert_eq!(unscale_us_round(200_000, 3.0), 66_667);
    }

    #[test]
    fn roundtrip_stays_bounded() {
        let mut v = 1_000_000i64;
        for _ in 0..1000 {
            v = unscale_us_round(scale_us_round(v, 1.7), 1.7);
        }
        assert!((v - 1_000_000).abs() <= 1, "drifted to {v}");
    }

    #[test]
    fn non_finite_ratio_passes_through() {
        assert_eq!(scale_us_round(42, f64::NAN), 42);
        assert_eq!(scale_us_round(42, f64::INFINITY), 42);
        assert_eq!(unscale_us_round(42, 0.0), 42);
    }
}
