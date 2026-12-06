//! Line protocol between the privileged guest app and `waydroid-gnss-host`.
//!
//! Spec: `protocol/gnss-v1.md`. One UTF-8 message per `\n`-terminated line.
//! Unknown commands are ignored. A malformed known command is an error.

use std::fmt;

pub const PROTOCOL_MAJOR: u32 = 1;
pub const HELLO_LINE: &str = "HELLO gnss 1";

/// Guest → host demand. `active` is any non-empty gps/network request.
/// `gps` is 1 when the gps provider itself is requested. The host still
/// starts EXACT GNSS for any active demand, including network-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demand {
    pub active: bool,
    pub interval_ms: u64,
    pub gps: bool,
}

impl Demand {
    pub const INACTIVE: Self = Self {
        active: false,
        interval_ms: 0,
        gps: false,
    };
}

/// One location fix. `description` is not on the wire; the compat file uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lon: f64,
    pub acc_m: f64,
    pub alt_m: Option<f64>,
    pub speed_mps: Option<f64>,
    pub bearing_deg: Option<f64>,
    pub unix_ms: u64,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Hello { major: u32 },
    Demand(Demand),
    Fix(Fix),
    Ignore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

pub fn hello_line() -> &'static str {
    HELLO_LINE
}

/// Finite decimal, trailing zeros stripped. `0` and `-0` both render as `0`.
pub fn fmt_f64(x: f64) -> String {
    if !x.is_finite() || x == 0.0 {
        return "0".to_string();
    }
    let s = format!("{x:.7}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fmt_opt(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => fmt_f64(x),
        _ => "-".to_string(),
    }
}

/// Empty field (compat file), not `-`.
fn fmt_opt_empty(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => fmt_f64(x),
        _ => String::new(),
    }
}

pub fn format_demand(d: &Demand) -> String {
    format!(
        "DEMAND active={} interval_ms={} gps={}",
        u8::from(d.active),
        d.interval_ms,
        u8::from(d.gps)
    )
}

pub fn format_fix_line(f: &Fix) -> String {
    format!(
        "FIX {} {} {} {} {} {} {}",
        fmt_f64(f.lat),
        fmt_f64(f.lon),
        fmt_f64(f.acc_m),
        fmt_opt(f.alt_m),
        fmt_opt(f.speed_mps),
        fmt_opt(f.bearing_deg),
        f.unix_ms
    )
}

/// Legacy `/run/waydroid-host-stack/gps-fix` line (unix seconds, `|` fields).
pub fn format_compat_line(f: &Fix) -> String {
    let desc: String = f
        .description
        .chars()
        .filter(|c| *c != '|' && *c != '\n' && *c != '\r')
        .collect();
    let desc = if desc.is_empty() {
        "geoclue".to_string()
    } else {
        desc
    };
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        fmt_f64(f.lat),
        fmt_f64(f.lon),
        fmt_f64(f.acc_m),
        fmt_opt_empty(f.alt_m),
        fmt_opt_empty(f.speed_mps),
        fmt_opt_empty(f.bearing_deg),
        f.unix_ms / 1000,
        desc
    )
}

pub fn fix_is_fresh(fix_unix_ms: u64, now_unix_ms: u64, max_age_ms: u64) -> bool {
    now_unix_ms.saturating_sub(fix_unix_ms) <= max_age_ms
}

pub fn parse_line(line: &str) -> Result<Incoming, ParseError> {
    let line = line.trim().trim_end_matches('\r');
    if line.is_empty() || line.starts_with('#') {
        return Ok(Incoming::Ignore);
    }
    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    match cmd {
        "HELLO" => parse_hello(parts),
        "DEMAND" => parse_demand(parts).map(Incoming::Demand),
        "FIX" => parse_fix(parts).map(Incoming::Fix),
        _ => Ok(Incoming::Ignore),
    }
}

fn parse_hello<'a>(mut parts: impl Iterator<Item = &'a str>) -> Result<Incoming, ParseError> {
    let proto = parts
        .next()
        .ok_or_else(|| ParseError("HELLO missing protocol".into()))?;
    if proto != "gnss" {
        return Err(ParseError(format!("HELLO protocol {proto}")));
    }
    let major = parts
        .next()
        .ok_or_else(|| ParseError("HELLO missing major".into()))?
        .parse::<u32>()
        .map_err(|_| ParseError("HELLO major".into()))?;
    if parts.next().is_some() {
        return Err(ParseError("HELLO trailing junk".into()));
    }
    Ok(Incoming::Hello { major })
}

fn parse_demand<'a>(parts: impl Iterator<Item = &'a str>) -> Result<Demand, ParseError> {
    let mut active = None;
    let mut interval = None;
    let mut gps = None;
    for tok in parts {
        let (k, v) = tok
            .split_once('=')
            .ok_or_else(|| ParseError(format!("DEMAND token {tok}")))?;
        match k {
            "active" => active = Some(parse_bit(v)?),
            "interval_ms" => {
                interval = Some(
                    v.parse::<u64>()
                        .map_err(|_| ParseError("DEMAND interval_ms".into()))?,
                );
            }
            "gps" => gps = Some(parse_bit(v)?),
            other => return Err(ParseError(format!("DEMAND unknown key {other}"))),
        }
    }
    Ok(Demand {
        active: active.ok_or_else(|| ParseError("DEMAND missing active".into()))?,
        interval_ms: interval.ok_or_else(|| ParseError("DEMAND missing interval_ms".into()))?,
        gps: gps.ok_or_else(|| ParseError("DEMAND missing gps".into()))?,
    })
}

fn parse_bit(v: &str) -> Result<bool, ParseError> {
    match v {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(ParseError(format!("expected 0 or 1, got {v}"))),
    }
}

fn parse_fix<'a>(mut parts: impl Iterator<Item = &'a str>) -> Result<Fix, ParseError> {
    let lat = parse_required(parts.next(), "lat")?;
    let lon = parse_required(parts.next(), "lon")?;
    let acc = parse_required(parts.next(), "acc")?;
    let alt = parse_optional(parts.next(), "alt")?;
    let speed = parse_optional(parts.next(), "speed")?;
    let bearing = parse_optional(parts.next(), "bearing")?;
    let unix_ms = parts
        .next()
        .ok_or_else(|| ParseError("FIX missing unix_ms".into()))?
        .parse::<u64>()
        .map_err(|_| ParseError("FIX unix_ms".into()))?;
    if parts.next().is_some() {
        return Err(ParseError("FIX trailing junk".into()));
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(ParseError("FIX lat/lon out of range".into()));
    }
    if acc < 0.0 {
        return Err(ParseError("FIX accuracy".into()));
    }
    Ok(Fix {
        lat,
        lon,
        acc_m: acc,
        alt_m: alt,
        speed_mps: speed,
        bearing_deg: bearing,
        unix_ms,
        description: String::new(),
    })
}

fn parse_required(tok: Option<&str>, name: &str) -> Result<f64, ParseError> {
    let tok = tok.ok_or_else(|| ParseError(format!("FIX missing {name}")))?;
    if tok == "-" {
        return Err(ParseError(format!("FIX {name} required")));
    }
    let v: f64 = tok.parse().map_err(|_| ParseError(format!("FIX {name}")))?;
    if !v.is_finite() {
        return Err(ParseError(format!("FIX {name}")));
    }
    Ok(v)
}

fn parse_optional(tok: Option<&str>, name: &str) -> Result<Option<f64>, ParseError> {
    let tok = tok.ok_or_else(|| ParseError(format!("FIX missing {name}")))?;
    if tok == "-" {
        return Ok(None);
    }
    let v: f64 = tok.parse().map_err(|_| ParseError(format!("FIX {name}")))?;
    if !v.is_finite() {
        return Err(ParseError(format!("FIX {name}")));
    }
    Ok(Some(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demand_roundtrip_and_order() {
        let d = Demand {
            active: true,
            interval_ms: 1000,
            gps: true,
        };
        let line = format_demand(&d);
        assert_eq!(line, "DEMAND active=1 interval_ms=1000 gps=1");
        assert_eq!(parse_line(&line).unwrap(), Incoming::Demand(d));
        let flipped = parse_line("DEMAND gps=0 interval_ms=5000 active=1").unwrap();
        assert_eq!(
            flipped,
            Incoming::Demand(Demand {
                active: true,
                interval_ms: 5000,
                gps: false
            })
        );
        assert_eq!(
            parse_line("DEMAND active=0 interval_ms=0 gps=0").unwrap(),
            Incoming::Demand(Demand::INACTIVE)
        );
    }

    #[test]
    fn fix_roundtrip_optional_fields() {
        let f = Fix {
            lat: 59.93516,
            lon: 10.946037,
            acc_m: 1.5,
            alt_m: Some(176.8),
            speed_mps: Some(0.0),
            bearing_deg: Some(90.0),
            unix_ms: 1_717_000_000_123,
            description: String::new(),
        };
        let line = format_fix_line(&f);
        assert_eq!(line, "FIX 59.93516 10.946037 1.5 176.8 0 90 1717000000123");
        let parsed = match parse_line(&line).unwrap() {
            Incoming::Fix(p) => p,
            other => panic!("{other:?}"),
        };
        assert_eq!(parsed.lat, f.lat);
        assert_eq!(parsed.alt_m, Some(176.8));
        assert_eq!(parsed.speed_mps, Some(0.0));

        let bare = Fix {
            lat: 1.0,
            lon: 2.0,
            acc_m: 50.0,
            alt_m: None,
            speed_mps: None,
            bearing_deg: None,
            unix_ms: 5,
            description: "a|b".into(),
        };
        assert_eq!(format_fix_line(&bare), "FIX 1 2 50 - - - 5");
        assert_eq!(format_compat_line(&bare), "1|2|50||||0|ab");
        assert!(parse_line("FIX 91 0 1 - - - 1").is_err());
        assert!(parse_line("FIX 1 2 - - - - 1").is_err());
    }

    #[test]
    fn hello_and_ignore() {
        assert_eq!(
            parse_line("HELLO gnss 1").unwrap(),
            Incoming::Hello { major: 1 }
        );
        assert_eq!(parse_line("# comment").unwrap(), Incoming::Ignore);
        assert_eq!(parse_line("FUTURE thing").unwrap(), Incoming::Ignore);
        assert!(parse_line("HELLO gnss").is_err());
        assert!(parse_line("DEMAND active=2 interval_ms=1 gps=1").is_err());
        assert!(parse_line("DEMAND active=1 gps=1").is_err());
    }

    #[test]
    fn freshness() {
        assert!(fix_is_fresh(1_000, 1_500, 1_000));
        assert!(fix_is_fresh(1_000, 2_000, 1_000));
        assert!(!fix_is_fresh(1_000, 2_001, 1_000));
        assert!(fix_is_fresh(5_000, 1_000, 1_000));
    }
}
