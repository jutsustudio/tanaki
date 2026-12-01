//! Small pure helpers: ids, dates, sorting, number parsing, formatting.

use std::cmp::Ordering;

/// Stable 16-char lowercase hex id of a library-relative path (FNV-1a 64-bit).
pub fn stable_id(rel_path: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in rel_path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Unix seconds (UTC) to Komga's datetime format `yyyy-MM-ddTHH:mm:ssZ`.
pub fn iso_datetime(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs = unix_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs / 3_600;
    let minute = secs % 3_600 / 60;
    let second = secs % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// `yyyy-MM-dd` when the year is known; a missing or invalid month/day becomes 1.
pub fn iso_date(year: Option<i32>, month: Option<u32>, day: Option<u32>) -> Option<String> {
    let year = year?;
    let month = month.filter(|m| (1..=12).contains(m)).unwrap_or(1);
    let day = day.filter(|d| (1..=days_in_month(year, month)).contains(d)).unwrap_or(1);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Number of days in a month, accounting for leap years.
fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            let leap = year % 4 == 0 && year % 100 != 0 || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
    }
}

/// Natural, case-insensitive order: `p2.jpg` < `p10.jpg`; digit runs compare numerically.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let (start_i, start_j) = (i, j);
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let (run_a, run_b) = (&ab[start_i..i], &bb[start_j..j]);
            let zeros_a = run_a.iter().take_while(|b| **b == b'0').count();
            let zeros_b = run_b.iter().take_while(|b| **b == b'0').count();
            let (num_a, num_b) = (&run_a[zeros_a..], &run_b[zeros_b..]);
            let by_value = num_a.len().cmp(&num_b.len()).then_with(|| num_a.cmp(num_b));
            if by_value != Ordering::Equal {
                return by_value;
            }
            let by_zeros = zeros_a.cmp(&zeros_b);
            if by_zeros != Ordering::Equal {
                return by_zeros;
            }
        } else {
            let char_a = a[i..].chars().next().unwrap();
            let char_b = b[j..].chars().next().unwrap();
            let by_char = char_a.to_lowercase().cmp(char_b.to_lowercase());
            if by_char != Ordering::Equal {
                return by_char;
            }
            i += char_a.len_utf8();
            j += char_b.len_utf8();
        }
    }
    a.cmp(b)
}

/// Komga's `BinaryByteUnit.format`: `512 B`, `1.2 KiB`, `1,023.5 MiB`.
pub fn byte_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let tenths = (value * 10.0).round() as u64;
    let grouped = group_thousands(tenths / 10);
    match tenths % 10 {
        0 => format!("{grouped} {}", UNITS[unit]),
        frac => format!("{grouped}.{frac} {}", UNITS[unit]),
    }
}

/// Insert `,` separators every three digits of an integer.
fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        let remaining = digits.len() - idx;
        if remaining != digits.len() && remaining.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// First decimal number in a file stem: `0010.5` -> 10.5, `Chapter 12 - x` -> 12.
pub fn number_from_name(stem: &str) -> Option<f32> {
    let bytes = stem.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            return stem[start..i].parse::<f32>().ok();
        }
        i += 1;
    }
    None
}

/// Chapter number as text without a trailing `.0`: 10.0 -> `10`, 10.5 -> `10.5`.
pub fn number_string(n: f32) -> String {
    if n.fract() == 0.0 { format!("{}", n as i64) } else { format!("{n}") }
}

/// Image MIME type from a file name's extension, or None for non-images.
pub fn mime_from_ext(name: &str) -> Option<&'static str> {
    const IMAGE_EXTENSIONS: [(&str, &str); 7] = [
        ("jpg", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        ("png", "image/png"),
        ("webp", "image/webp"),
        ("gif", "image/gif"),
        ("avif", "image/avif"),
        ("jxl", "image/jxl"),
    ];
    let (_, ext) = name.rsplit_once('.')?;
    IMAGE_EXTENSIONS.iter().find_map(|(suffix, mime)| ext.eq_ignore_ascii_case(suffix).then_some(*mime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_id_is_fnv1a_hex() {
        assert_eq!(stable_id(""), "cbf29ce484222325");
        assert_eq!(stable_id("a"), "af63dc4c8601ec8c");
        assert_eq!(stable_id("books/Page 1.jpg").len(), 16);
    }

    #[test]
    fn iso_datetime_formats_utc() {
        assert_eq!(iso_datetime(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_datetime(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(iso_datetime(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_datetime(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn iso_date_handles_missing_and_invalid_parts() {
        assert_eq!(iso_date(None, Some(1), Some(1)), None);
        assert_eq!(iso_date(Some(2024), None, None).as_deref(), Some("2024-01-01"));
        assert_eq!(iso_date(Some(2024), Some(13), Some(1)).as_deref(), Some("2024-01-01"));
        assert_eq!(iso_date(Some(2023), Some(2), Some(29)).as_deref(), Some("2023-02-01"));
        assert_eq!(iso_date(Some(2024), Some(2), Some(29)).as_deref(), Some("2024-02-29"));
        assert_eq!(iso_date(Some(2024), Some(4), Some(31)).as_deref(), Some("2024-04-01"));
    }

    #[test]
    fn natural_cmp_orders_numbers() {
        assert_eq!(natural_cmp("p2.jpg", "p10.jpg"), Ordering::Less);
        assert_eq!(natural_cmp("a1", "a01"), Ordering::Less);
        assert_eq!(natural_cmp("Page_9", "page_10"), Ordering::Less);
        assert_eq!(natural_cmp("Ёж 2", "Ёж 10"), Ordering::Less);
        assert_eq!(natural_cmp("same", "same"), Ordering::Equal);

        let mut names = ["10.jpg", "9.jpg", "1.jpg", "100.jpg"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["1.jpg", "9.jpg", "10.jpg", "100.jpg"]);
    }

    #[test]
    fn natural_cmp_does_not_overflow_on_long_runs() {
        let shorter = "9".repeat(40);
        let longer = format!("1{}", "0".repeat(40));
        assert_eq!(natural_cmp(&shorter, &longer), Ordering::Less);
    }

    #[test]
    fn byte_size_matches_komga_format() {
        assert_eq!(byte_size(0), "0 B");
        assert_eq!(byte_size(512), "512 B");
        assert_eq!(byte_size(1536), "1.5 KiB");
        assert_eq!(byte_size(1_048_576), "1 MiB");
        assert_eq!(byte_size(1023 * 1024 * 1024 + 512 * 1024), "1,023.5 MiB");
    }

    #[test]
    fn number_from_name_finds_first_number() {
        assert_eq!(number_from_name("0010.5"), Some(10.5));
        assert_eq!(number_from_name("Chapter 12 - x"), Some(12.0));
        assert_eq!(number_from_name("v2 c15"), Some(2.0));
        assert_eq!(number_from_name("abc"), None);
        assert_eq!(number_from_name("12."), Some(12.0));
    }

    #[test]
    fn number_string_drops_trailing_zero() {
        assert_eq!(number_string(10.0), "10");
        assert_eq!(number_string(10.5), "10.5");
    }

    #[test]
    fn mime_from_ext_maps_images() {
        assert_eq!(mime_from_ext("a.JPG"), Some("image/jpeg"));
        assert_eq!(mime_from_ext("a.jpeg"), Some("image/jpeg"));
        assert_eq!(mime_from_ext("a.png"), Some("image/png"));
        assert_eq!(mime_from_ext("a.webp"), Some("image/webp"));
        assert_eq!(mime_from_ext("a.gif"), Some("image/gif"));
        assert_eq!(mime_from_ext("a.avif"), Some("image/avif"));
        assert_eq!(mime_from_ext("a.jxl"), Some("image/jxl"));
        assert_eq!(mime_from_ext("a.txt"), None);
        assert_eq!(mime_from_ext("noext"), None);
    }
}
