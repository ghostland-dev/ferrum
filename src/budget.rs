//! Budgets: a number of tokens, or an amount of money, a key may use per hour, day, week or
//! calendar month.
//!
//! Windows are fixed and in UTC: an hourly budget resets on the hour, a daily one at
//! midnight UTC, a weekly one on Monday at midnight UTC and a monthly one on the first
//! day of the month. Usage is only known once a response has finished, so the request
//! that crosses the limit is completed and the next one is refused.

use std::{
    fmt,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Hour,
    Day,
    Week,
    Month,
}

impl Period {
    fn parse(p: &str) -> Option<Period> {
        Some(match p.trim().to_ascii_lowercase().as_str() {
            "hour" | "h" => Period::Hour,
            "day" | "d" => Period::Day,
            "week" | "w" => Period::Week,
            "month" | "m" => Period::Month,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Period::Hour => "hour",
            Period::Day => "day",
            Period::Week => "week",
            Period::Month => "month",
        }
    }

    fn tag(self) -> u64 {
        match self {
            Period::Hour => 1,
            Period::Day => 2,
            Period::Week => 3,
            Period::Month => 4,
        }
    }

    /// The window that contains `now` (Unix seconds): its number and the second it ends.
    pub fn window(self, now: u64) -> Window {
        let day = now / 86_400;
        let (id, end) = match self {
            Period::Hour => (now / 3600, (now / 3600 + 1) * 3600),
            Period::Day => (day, (day + 1) * 86_400),
            // 1970-01-01 was a Thursday: shifting by 3 days makes weeks start on Monday.
            Period::Week => {
                let w = (day + 3) / 7;
                (w, ((w + 1) * 7 - 3) * 86_400)
            }
            Period::Month => {
                let (y, m, _) = civil_from_days(day as i64);
                let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
                (
                    (y as u64) * 12 + (m as u64 - 1),
                    days_from_civil(ny, nm, 1) as u64 * 86_400,
                )
            }
        };
        Window {
            period: self,
            id,
            end,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub period: Period,
    pub id: u64,
    /// Unix second at which the window ends and usage starts again from zero.
    pub end: u64,
}

impl Window {
    /// A number that is different for every window of every period.
    pub fn key(&self) -> u64 {
        (self.period.tag() << 56) | self.id
    }

    /// Suffix of the Redis key holding this window's usage.
    pub fn redis_suffix(&self) -> String {
        format!("{}:{}", self.period.as_str(), self.id)
    }

    pub fn seconds_left(&self, now: u64) -> u64 {
        self.end.saturating_sub(now).max(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub tokens: u64,
    pub period: Period,
}

impl fmt::Display for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.tokens, self.period.as_str())
    }
}

impl Budget {
    /// Marker for `tokens=none`: no budget for this key, whatever the default.
    pub const NONE: Budget = Budget {
        tokens: 0,
        period: Period::Day,
    };

    /// Parses `N/period`: `500000/day`, `2m/month`, `50k/hour`, `1.5m/week`.
    pub fn parse(s: &str) -> Result<Budget, String> {
        let err = || {
            format!(
                "invalid token budget {s:?}: expected N/hour, N/day, N/week or N/month, for example 1m/day"
            )
        };
        let (n, p) = s.trim().split_once('/').ok_or_else(err)?;
        let period = Period::parse(p).ok_or_else(err)?;
        let n = n.trim().to_ascii_lowercase();
        let (digits, mult) = match n.as_bytes().last() {
            Some(b'k') => (&n[..n.len() - 1], 1_000f64),
            Some(b'm') => (&n[..n.len() - 1], 1_000_000f64),
            Some(b'g') | Some(b'b') => (&n[..n.len() - 1], 1_000_000_000f64),
            _ => (n.as_str(), 1f64),
        };
        let v: f64 = digits.parse().map_err(|_| err())?;
        let tokens = (v * mult).round();
        if !v.is_finite() || !(1.0..=1e18).contains(&tokens) {
            return Err(err());
        }
        Ok(Budget {
            tokens: tokens as u64,
            period,
        })
    }
}

/// A money budget: an amount of the price currency per period, kept in nanos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpendBudget {
    pub nanos: u64,
    pub period: Period,
}

impl fmt::Display for SpendBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/{}",
            crate::pricing::money(self.nanos),
            self.period.as_str()
        )
    }
}

impl SpendBudget {
    /// Marker for `spend=none`: no money budget for this key, whatever the default.
    pub const NONE: SpendBudget = SpendBudget {
        nanos: 0,
        period: Period::Day,
    };

    /// Parses `AMOUNT/period`: `20/month`, `0.50/day`, `1000/week`.
    pub fn parse(s: &str) -> Result<SpendBudget, String> {
        let err = || {
            format!(
                "invalid spend budget {s:?}: expected AMOUNT/hour, /day, /week or /month, for example 20/month"
            )
        };
        let (n, p) = s.trim().split_once('/').ok_or_else(err)?;
        let period = Period::parse(p).ok_or_else(err)?;
        let nanos = crate::pricing::parse_decimal(n, 9)
            .filter(|v| (1..=1_000_000_000_000_000_000).contains(v))
            .ok_or_else(err)?;
        Ok(SpendBudget { nanos, period })
    }
}

/// Tokens (or nanos) used by one key in the current window, on this instance.
#[derive(Default)]
pub struct LocalUsage {
    window: AtomicU64,
    used: AtomicU64,
}

impl LocalUsage {
    pub fn get(&self, w: &Window) -> u64 {
        if self.window.load(Relaxed) == w.key() {
            self.used.load(Relaxed)
        } else {
            0
        }
    }

    pub fn add(&self, w: &Window, n: u64) -> u64 {
        let k = w.key();
        if self.window.swap(k, Relaxed) != k {
            // A new window: start from zero. Two requests finishing at the boundary may
            // lose a few tokens to each other, which is acceptable for a budget.
            self.used.store(0, Relaxed);
        }
        self.used.fetch_add(n, Relaxed) + n
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// Calendar conversions from Howard Hinnant's public domain algorithms.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_budgets() {
        assert_eq!(
            Budget::parse("500000/day").unwrap(),
            Budget {
                tokens: 500_000,
                period: Period::Day
            }
        );
        assert_eq!(Budget::parse("2m/month").unwrap().tokens, 2_000_000);
        assert_eq!(Budget::parse("1.5M/week").unwrap().tokens, 1_500_000);
        assert_eq!(Budget::parse("50k/hour").unwrap().period, Period::Hour);
        for bad in ["", "100", "0/day", "-5/day", "x/day", "10/year", "1e30/day"] {
            assert!(Budget::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_spend_budgets() {
        let b = SpendBudget::parse("20/month").unwrap();
        assert_eq!(b.nanos, 20_000_000_000);
        assert_eq!(b.period, Period::Month);
        assert_eq!(SpendBudget::parse("0.5/day").unwrap().nanos, 500_000_000);
        assert_eq!(
            SpendBudget::parse("0.5/day").unwrap().to_string(),
            "0.5/day"
        );
        for bad in ["", "20", "0/day", "-1/day", "1e3/day", "5/year", "$5/day"] {
            assert!(SpendBudget::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn windows_end_at_the_right_time() {
        // 2026-12-19T17:45:10Z, a Saturday
        let t = 1_797_702_310;
        assert_eq!(Period::Hour.window(t).end, 1_797_703_200); // 18:00
        assert_eq!(Period::Day.window(t).end, 1_797_724_800); // 2026-12-20T00:00
        assert_eq!(Period::Week.window(t).end, 1_797_811_200); // Monday 2026-12-21
        assert_eq!(Period::Month.window(t).end, 1_798_761_600); // 2027-01-01
                                                                // Last second of a window and first second of the next one
        let w = Period::Month.window(1_798_761_599);
        assert_eq!(w.end, 1_798_761_600);
        assert_ne!(w.id, Period::Month.window(1_798_761_600).id);
        // February of a leap year
        let feb = days_from_civil(2028, 2, 10) as u64 * 86_400;
        assert_eq!(
            Period::Month.window(feb).end,
            days_from_civil(2028, 3, 1) as u64 * 86_400
        );
        assert_eq!(civil_from_days(days_from_civil(2028, 2, 29)), (2028, 2, 29));
    }

    #[test]
    fn local_usage_resets_with_the_window() {
        let u = LocalUsage::default();
        let a = Period::Hour.window(7200);
        let b = Period::Hour.window(10_800);
        assert_eq!(u.add(&a, 10), 10);
        assert_eq!(u.add(&a, 5), 15);
        assert_eq!(u.get(&b), 0);
        assert_eq!(u.add(&b, 3), 3);
        assert_eq!(u.get(&a), 0);
        assert_ne!(Period::Day.window(0).key(), Period::Hour.window(0).key());
    }
}
