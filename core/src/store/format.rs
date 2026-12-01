//! The `.mmh` history file (ADR 0016): a 16-byte header, then records. Little-endian on every OS,
//! so files move between machines as they are.

pub const MAGIC: &[u8; 4] = b"MMH1";
pub const HEADER: usize = 16;

const SERIES: u8 = 1;
const DESC: u8 = 2;
const VALUE: u8 = 3;

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    Raw = 0,
    Minute = 1,
    Hour = 2,
}

impl Tier {
    pub const ALL: [Tier; 3] = [Tier::Raw, Tier::Minute, Tier::Hour];

    pub fn dir(self) -> &'static str {
        match self {
            Tier::Raw => "raw",
            Tier::Minute => "minute",
            Tier::Hour => "hour",
        }
    }

    /// Bytes in a value record after the type byte.
    fn value_len(self) -> usize {
        match self {
            Tier::Raw => 2 + 4 + 4,
            _ => 2 + 4 + 4 + 4 + 4 + 2,
        }
    }

    /// Raw and minute values go in one file per UTC day; hour values in one per UTC month.
    pub fn period_start(self, ts: i64) -> i64 {
        let day = ts.div_euclid(DAY_MS);
        match self {
            Tier::Hour => {
                let (y, m, _) = civil(day);
                days_from_civil(y, m, 1) * DAY_MS
            }
            _ => day * DAY_MS,
        }
    }

    pub fn period_end(self, start: i64) -> i64 {
        match self {
            Tier::Hour => self.period_start(self.period_start(start) + 32 * DAY_MS),
            _ => start + DAY_MS,
        }
    }

    /// `2026-11-12.mmh`, or `2026-11.mmh` for hour files.
    pub fn file_name(self, start: i64) -> String {
        let (y, m, d) = civil(start.div_euclid(DAY_MS));
        match self {
            Tier::Hour => format!("{y:04}-{m:02}.mmh"),
            _ => format!("{y:04}-{m:02}-{d:02}.mmh"),
        }
    }
}

/// One value. Raw values have `min == max == avg` and `n == 1`; summaries cover `n` raw values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub ts: i64,
    pub avg: f32,
    pub min: f32,
    pub max: f32,
    pub n: u16,
}

impl Point {
    pub fn raw(ts: i64, v: f32) -> Self {
        Self {
            ts,
            avg: v,
            min: v,
            max: v,
            n: 1,
        }
    }
}

pub fn header(tier: Tier, start: i64) -> [u8; HEADER] {
    let mut h = [0; HEADER];
    h[..4].copy_from_slice(MAGIC);
    h[4] = tier as u8;
    h[8..].copy_from_slice(&start.to_le_bytes());
    h
}

/// Reads a header: the tier and the period's start, or `None` if it isn't a version 1 file.
pub fn read_header(bytes: &[u8]) -> Option<(Tier, i64)> {
    if bytes.len() < HEADER || &bytes[..4] != MAGIC {
        return None;
    }
    let tier = *Tier::ALL.iter().find(|t| **t as u8 == bytes[4])?;
    Some((tier, i64::from_le_bytes(bytes[8..16].try_into().ok()?)))
}

pub fn series_record(index: u16, key: &str) -> Vec<u8> {
    let mut r = vec![SERIES];
    r.extend(index.to_le_bytes());
    put_text(&mut r, key);
    r
}

pub fn desc_record(json: &str) -> Vec<u8> {
    let mut r = vec![DESC];
    put_text(&mut r, json);
    r
}

pub fn value_record(tier: Tier, start: i64, index: u16, p: &Point) -> Vec<u8> {
    let mut r = vec![VALUE];
    r.extend(index.to_le_bytes());
    r.extend(((p.ts - start) as u32).to_le_bytes());
    r.extend(p.avg.to_le_bytes());
    if tier != Tier::Raw {
        r.extend(p.min.to_le_bytes());
        r.extend(p.max.to_le_bytes());
        r.extend(p.n.to_le_bytes());
    }
    r
}

/// Texts are at most 64 KiB; longer ones are cut (keys and descriptions are far shorter).
fn put_text(r: &mut Vec<u8>, s: &str) {
    let mut end = s.len().min(u16::MAX as usize);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    r.extend((end as u16).to_le_bytes());
    r.extend(&s.as_bytes()[..end]);
}

/// A file's series and descriptions, read up to its last whole record.
pub struct Contents {
    pub tier: Tier,
    pub start: i64,
    /// Series keys by series number.
    pub series: Vec<String>,
    /// Metric descriptions as JSON, in the order written.
    pub descs: Vec<String>,
    /// Where the last whole record ends: anything after it is a torn write.
    pub valid_len: usize,
}

/// Reads a whole file, calling `value` for each value. `None` if it isn't a version 1 file.
pub fn parse(bytes: &[u8], mut value: impl FnMut(u16, Point)) -> Option<Contents> {
    let (tier, start) = read_header(bytes)?;
    let mut c = Contents {
        tier,
        start,
        series: vec![],
        descs: vec![],
        valid_len: HEADER,
    };
    let mut at = HEADER;
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let f32_at = |i: usize| f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    while at < bytes.len() {
        let rest = bytes.len() - at - 1;
        let body = at + 1;
        let len = match bytes[at] {
            SERIES if rest >= 4 && rest >= 4 + u16_at(body + 2) as usize => {
                let n = u16_at(body + 2) as usize;
                let key = String::from_utf8_lossy(&bytes[body + 4..body + 4 + n]).into_owned();
                // series numbers are given out in order, so this is the next one
                if u16_at(body) as usize == c.series.len() {
                    c.series.push(key);
                }
                4 + n
            }
            DESC if rest >= 2 && rest >= 2 + u16_at(body) as usize => {
                let n = u16_at(body) as usize;
                c.descs
                    .push(String::from_utf8_lossy(&bytes[body + 2..body + 2 + n]).into_owned());
                2 + n
            }
            VALUE if rest >= tier.value_len() => {
                let ts = start
                    + u32::from_le_bytes(bytes[body + 2..body + 6].try_into().unwrap()) as i64;
                let avg = f32_at(body + 6);
                let p = if tier == Tier::Raw {
                    Point::raw(ts, avg)
                } else {
                    Point {
                        ts,
                        avg,
                        min: f32_at(body + 10),
                        max: f32_at(body + 14),
                        n: u16_at(body + 18),
                    }
                };
                value(u16_at(body), p);
                tier.value_len()
            }
            // a record cut short by a crash, or an unknown type: stop at the last whole record
            _ => break,
        };
        at = body + len;
        c.valid_len = at;
    }
    Some(c)
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-11-12T13:30:00Z
    const TS: i64 = 1_794_490_200_000;

    #[test]
    fn periods_and_names_follow_the_utc_calendar() {
        let day = Tier::Raw.period_start(TS);
        assert_eq!(Tier::Raw.file_name(day), "2026-11-12.mmh");
        assert_eq!(Tier::Raw.period_end(day) - day, DAY_MS);
        let month = Tier::Hour.period_start(TS);
        assert_eq!(Tier::Hour.file_name(month), "2026-11.mmh");
        assert_eq!(
            Tier::Hour.file_name(Tier::Hour.period_end(month)),
            "2026-12.mmh"
        );
        assert_eq!(Tier::Hour.period_end(month) - month, 30 * DAY_MS);
        // across a year end, and a leap day
        let dec = days_from_civil(2026, 12, 31) * DAY_MS;
        assert_eq!(
            Tier::Hour.file_name(Tier::Hour.period_end(dec)),
            "2027-01.mmh"
        );
        assert_eq!(civil(days_from_civil(2028, 2, 29)), (2028, 2, 29));
    }

    fn file(tier: Tier) -> Vec<u8> {
        let start = tier.period_start(TS);
        let mut f = header(tier, start).to_vec();
        f.extend(series_record(0, "cpu.usage"));
        f.extend(desc_record(r#"{"id":"cpu.usage"}"#));
        f.extend(value_record(
            tier,
            start,
            0,
            &Point {
                ts: TS,
                avg: 12.5,
                min: 3.0,
                max: 40.0,
                n: 60,
            },
        ));
        f.extend(value_record(tier, start, 0, &Point::raw(TS + 1000, 7.0)));
        f
    }

    #[test]
    fn records_read_back_as_written() {
        for tier in Tier::ALL {
            let mut values = vec![];
            let c = parse(&file(tier), |i, p| values.push((i, p))).unwrap();
            assert_eq!(
                (c.tier, c.series.as_slice()),
                (tier, ["cpu.usage".to_string()].as_slice())
            );
            assert_eq!(c.descs, [r#"{"id":"cpu.usage"}"#]);
            assert_eq!(values.len(), 2);
            assert_eq!(values[0].1.ts, TS);
            assert_eq!(values[0].1.avg, 12.5);
            let (min, n) = if tier == Tier::Raw {
                (12.5, 1)
            } else {
                (3.0, 60)
            };
            assert_eq!((values[0].1.min, values[0].1.n), (min, n));
            assert_eq!(c.valid_len, file(tier).len());
        }
    }

    #[test]
    fn a_torn_write_is_ignored_up_to_the_last_whole_record() {
        let whole = file(Tier::Minute);
        for cut in 1..22 {
            let torn = &whole[..whole.len() - cut];
            let mut n = 0;
            let c = parse(torn, |_, _| n += 1).unwrap();
            assert_eq!(n, 1, "cut {cut} bytes");
            assert_eq!(c.valid_len, whole.len() - 21);
        }
        assert!(parse(b"not a history file", |_, _| {}).is_none());
    }
}
