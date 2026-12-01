//J971_r37_010
//! UEFI GetTime's calendar, converted before the firmware runtime is left behind.
//! Layout and timezone sign: UEFI 2.11 §8.3.1,
//! https://uefi.org/specs/UEFI/2.11/08_Services_Runtime_Services.html

/// NIMBUS treats an unspecified firmware timezone as a UTC RTC, the Unix convention.
/// A specified UEFI timezone follows Localtime = UTC - TimeZone. — KESTREL
pub const UNSPECIFIED_TIMEZONE: i16 = 2047;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EfiTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub pad1: u8,
    pub nanosecond: u32,
    pub timezone: i16,
    pub daylight: u8,
    pub pad2: u8,
}

const _: () = assert!(core::mem::size_of::<EfiTime>() == 16);

const fn leap(year: u16) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

impl EfiTime {
    /// Reject malformed, pre-epoch or unrepresentable firmware dates. Daylight bits
    /// describe firmware adjustment policy; the returned local time is already adjusted.
    pub fn unix_nanos(self) -> Option<u64> {
        if !(1970..=9999).contains(&self.year)
            || !(1..=12).contains(&self.month)
            || self.hour > 23
            || self.minute > 59
            || self.second > 59
            || self.nanosecond >= 1_000_000_000
            || self.daylight & !3 != 0
            || (self.timezone != UNSPECIFIED_TIMEZONE && !(-1440..=1440).contains(&self.timezone))
        {
            return None;
        }
        let months = [
            31,
            if leap(self.year) { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        if self.day == 0 || self.day > months[usize::from(self.month - 1)] {
            return None;
        }
        let mut days = 0i64;
        for year in 1970..self.year {
            days += if leap(year) { 366 } else { 365 };
        }
        days += months[..usize::from(self.month - 1)]
            .iter()
            .map(|&d| i64::from(d))
            .sum::<i64>();
        days += i64::from(self.day - 1);
        let timezone = if self.timezone == UNSPECIFIED_TIMEZONE {
            0
        } else {
            i64::from(self.timezone)
        };
        let seconds = days * 86400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second)
            + timezone * 60;
        u64::try_from(seconds)
            .ok()?
            .checked_mul(1_000_000_000)?
            .checked_add(u64::from(self.nanosecond))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: u16, month: u8, day: u8) -> EfiTime {
        EfiTime {
            year,
            month,
            day,
            ..EfiTime::default()
        }
    }

    #[test]
    fn utc_epoch_leap_centuries_and_fraction() {
        assert_eq!(date(1970, 1, 1).unix_nanos(), Some(0));
        assert_eq!(date(2000, 1, 1).unix_nanos(), Some(946_684_800_000_000_000));
        assert_eq!(
            date(2000, 2, 29).unix_nanos(),
            Some(951_782_400_000_000_000)
        );
        assert_eq!(date(2100, 2, 29).unix_nanos(), None);
        assert_eq!(date(2000, 2, 30).unix_nanos(), None);
        assert_eq!(
            EfiTime {
                nanosecond: 123,
                ..date(1970, 1, 1)
            }
            .unix_nanos(),
            Some(123)
        );
    }

    #[test]
    fn timezone_uses_uefi_sign_and_unspecified_uses_utc_rtc_convention() {
        let utc = date(2000, 1, 1).unix_nanos().unwrap();
        assert_eq!(
            EfiTime {
                timezone: 480,
                ..date(2000, 1, 1)
            }
            .unix_nanos(),
            Some(utc + 8 * 3600_000_000_000)
        );
        assert_eq!(
            EfiTime {
                timezone: -60,
                ..date(2000, 1, 1)
            }
            .unix_nanos(),
            Some(utc - 3600_000_000_000)
        );
        assert_eq!(
            EfiTime {
                timezone: 420,
                daylight: 3,
                ..date(2000, 1, 1)
            }
            .unix_nanos(),
            Some(utc + 7 * 3600_000_000_000)
        );
        assert_eq!(
            EfiTime {
                timezone: UNSPECIFIED_TIMEZONE,
                ..date(2000, 1, 1)
            }
            .unix_nanos(),
            Some(utc)
        );
    }

    #[test]
    fn malformed_and_out_of_range_clocks_are_unavailable() {
        for time in [
            date(1969, 12, 31),
            date(9999, 1, 1),
            date(2026, 0, 1),
            date(2026, 13, 1),
            date(2026, 1, 0),
            EfiTime {
                hour: 24,
                ..date(2026, 1, 1)
            },
            EfiTime {
                nanosecond: 1_000_000_000,
                ..date(2026, 1, 1)
            },
            EfiTime {
                timezone: 2046,
                ..date(2026, 1, 1)
            },
        ] {
            assert_eq!(time.unix_nanos(), None);
        }
    }
}
