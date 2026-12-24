//! Small dependency-free helpers: ids, clocks, RFC 3339 and proto Duration.

use rand::seq::SliceRandom;
use rand::Rng;
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 32-char lowercase hex uuid4, the id format MLflow uses for runs and datasets.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `My%20Runs` -> `My Runs`; malformed escapes are kept as they are.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Random `predicate-noun-123` run name, same scheme as MLflow.
pub fn random_run_name() -> String {
    let mut rng = rand::thread_rng();
    for _ in 0..10 {
        let p = crate::names::PREDICATES.choose(&mut rng).unwrap();
        let n = crate::names::NOUNS.choose(&mut rng).unwrap();
        let name = format!("{p}-{n}-{}", rng.gen_range(0..1000));
        if name.len() <= 20 {
            return name;
        }
    }
    format!("run-{}", rng.gen_range(0..1000))
}

/// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Format epoch millis as `2024-01-02T03:04:05.678Z` (protobuf Timestamp JSON).
pub fn format_rfc3339_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000);
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    let sod = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Parse an RFC 3339 timestamp into epoch millis. Supports `Z` and `+hh:mm`.
pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)? as u32, num(8, 10)? as u32);
    let (h, mi, se) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let mut rest = &s[19..];
    let mut frac_ms = 0i64;
    if let Some(r) = rest.strip_prefix('.') {
        let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        let mut f = digits.clone();
        f.truncate(3);
        while f.len() < 3 {
            f.push('0');
        }
        frac_ms = f.parse().ok()?;
        rest = &r[digits.len()..];
    }
    let offset_min = match rest {
        "" | "Z" | "z" => 0,
        o if o.len() == 6 => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            sign * (o[1..3].parse::<i64>().ok()? * 60 + o[4..6].parse::<i64>().ok()?)
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    let secs = days * 86_400 + h * 3600 + mi * 60 + se - offset_min * 60;
    Some(secs * 1000 + frac_ms)
}

/// Format millis as a protobuf Duration JSON string (`"1.5s"`).
pub fn format_duration_ms(ms: i64) -> String {
    if ms % 1000 == 0 {
        format!("{}s", ms / 1000)
    } else {
        let s = format!("{:.3}", ms as f64 / 1000.0);
        format!("{}s", s.trim_end_matches('0'))
    }
}

/// Parse a protobuf Duration JSON string (`"1.5s"`) into millis.
pub fn parse_duration_ms(s: &str) -> Option<i64> {
    let v: f64 = s.trim().strip_suffix('s')?.parse().ok()?;
    Some((v * 1000.0).round() as i64)
}

/// Human friendly duration as shown in MLflow's UI (`118ms`, `3.0s`, `2.1min`, `1.5h`).
pub fn human_duration(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 3_600_000 {
        format!("{:.1}min", ms as f64 / 60_000.0)
    } else if ms < 86_400_000 {
        format!("{:.1}h", ms as f64 / 3_600_000.0)
    } else {
        format!("{:.1}d", ms as f64 / 86_400_000.0)
    }
}

/// Relative time ("49 seconds ago"), the style of MLflow's runs table.
pub fn time_ago(then_ms: i64, now: i64) -> String {
    let s = ((now - then_ms) / 1000).max(0);
    let (v, unit) = if s < 60 {
        (s, "second")
    } else if s < 3600 {
        (s / 60, "minute")
    } else if s < 86_400 {
        (s / 3600, "hour")
    } else if s < 30 * 86_400 {
        (s / 86_400, "day")
    } else if s < 365 * 86_400 {
        (s / (30 * 86_400), "month")
    } else {
        (s / (365 * 86_400), "year")
    };
    format!("{v} {unit}{} ago", if v == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_roundtrip() {
        let ms = 1_797_760_019_061;
        let s = format_rfc3339_ms(ms);
        assert_eq!(s, "2026-12-20T09:46:59.061Z");
        assert_eq!(parse_rfc3339_ms(&s), Some(ms));
        assert_eq!(parse_rfc3339_ms("2026-12-20T10:46:59.061+01:00"), Some(ms));
        assert_eq!(parse_rfc3339_ms("2026-12-20T09:46:59.061123456Z"), Some(ms));
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration_ms(1500), "1.5s");
        assert_eq!(format_duration_ms(0), "0s");
        assert_eq!(parse_duration_ms("0.429s"), Some(429));
        assert_eq!(human_duration(118), "118ms");
        assert_eq!(human_duration(3000), "3.0s");
    }

    #[test]
    fn run_names() {
        for _ in 0..100 {
            let n = random_run_name();
            assert!(n.len() <= 20 && n.matches('-').count() >= 2, "{n}");
        }
    }
}
