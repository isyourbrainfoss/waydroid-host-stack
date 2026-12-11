//! Build legacy LE advertising data (AD structures) for the guest from what
//! BlueZ knows about a remote device.
//!
//! BlueZ does not expose the raw advertising PDU. It parses it into Device1
//! properties (Name/Alias, UUIDs, ServiceData, ManufacturerData,
//! AdvertisingFlags, AdvertisingData for the remaining "safe" AD types). We
//! rebuild valid AD structures from those, so Android scan filters (service
//! UUID, service data, manufacturer data, name) match like on a real radio.
//!
//! Rules:
//! - UUIDs are encoded in their shortest exact form (16, 32 or 128 bit,
//!   AD 0x03/0x05/0x07, or 0x02/0x04/0x06 when the list is incomplete).
//!   A UUID is never truncated: if it does not fit it is dropped (and the
//!   list is marked incomplete) - never sent as a wrong shorter value.
//! - Output is ADV payload (<= 31 bytes) plus a scan-response payload
//!   (<= 31 bytes) for what did not fit. The current guest HAL sends one
//!   payload for both PDUs, so the host only forwards the ADV part as
//!   raw_adv; the scan-response part is returned for callers/tests and a
//!   future guest change.

use std::collections::HashMap;

pub const LEGACY_MAX: usize = 31;

const BASE_SUFFIX: &str = "-0000-1000-8000-00805f9b34fb";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uuid {
    U16(u16),
    U32(u32),
    U128([u8; 16]), // big-endian (string order)
}

impl Uuid {
    /// Little-endian bytes as they go on air.
    pub fn le_bytes(&self) -> Vec<u8> {
        match self {
            Uuid::U16(v) => v.to_le_bytes().to_vec(),
            Uuid::U32(v) => v.to_le_bytes().to_vec(),
            Uuid::U128(b) => {
                let mut v = b.to_vec();
                v.reverse();
                v
            }
        }
    }
}

/// Parse "180f", "0000180f", or a full 36-char UUID; picks the shortest
/// exact representation (Bluetooth base UUID -> 16/32 bit).
pub fn parse_uuid(s: &str) -> Option<Uuid> {
    let s = s.trim().to_ascii_lowercase();
    let hex_ok = |h: &str| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit());
    match s.len() {
        4 if hex_ok(&s) => u16::from_str_radix(&s, 16).ok().map(Uuid::U16),
        8 if hex_ok(&s) => {
            let v = u32::from_str_radix(&s, 16).ok()?;
            Some(if v <= 0xffff {
                Uuid::U16(v as u16)
            } else {
                Uuid::U32(v)
            })
        }
        36 => {
            let b = s.as_bytes();
            if b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
                return None;
            }
            let hex: String = s.chars().filter(|c| *c != '-').collect();
            if hex.len() != 32 || !hex_ok(&hex) {
                return None;
            }
            if s.ends_with(BASE_SUFFIX) {
                let v = u32::from_str_radix(&hex[0..8], 16).ok()?;
                return Some(if v <= 0xffff {
                    Uuid::U16(v as u16)
                } else {
                    Uuid::U32(v)
                });
            }
            let mut out = [0u8; 16];
            for (i, o) in out.iter_mut().enumerate() {
                *o = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
            }
            Some(Uuid::U128(out))
        }
        _ => None,
    }
}

#[derive(Debug, Default, Clone)]
pub struct AdInput<'a> {
    /// AdvertisingFlags from BlueZ (first byte used); default 0x06.
    pub flags: Option<u8>,
    pub name: &'a str,
    /// Device address, used to skip BlueZ's synthetic alias "AA-BB-..".
    pub address: &'a str,
    pub service_uuids: &'a [String],
    pub service_data: Vec<(String, Vec<u8>)>,
    /// One entry per company id: company id LE (2 bytes) + data.
    pub manufacturer: Vec<Vec<u8>>,
    /// Extra raw AD structures from BlueZ AdvertisingData (type, data).
    pub extra_ad: Vec<(u8, Vec<u8>)>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AdPayload {
    pub adv: Vec<u8>,
    pub scan_rsp: Vec<u8>,
}

struct Packer {
    adv: Vec<u8>,
    rsp: Vec<u8>,
}

impl Packer {
    /// Put a whole AD structure in ADV, else scan response, else drop.
    fn put(&mut self, ad_type: u8, data: &[u8]) -> bool {
        let need = 2 + data.len();
        if data.len() > 254 {
            return false;
        }
        let dst = if self.adv.len() + need <= LEGACY_MAX {
            &mut self.adv
        } else if self.rsp.len() + need <= LEGACY_MAX {
            &mut self.rsp
        } else {
            return false;
        };
        dst.push((1 + data.len()) as u8);
        dst.push(ad_type);
        dst.extend_from_slice(data);
        true
    }

    fn room_adv(&self) -> usize {
        LEGACY_MAX.saturating_sub(self.adv.len())
    }
    fn room_rsp(&self) -> usize {
        LEGACY_MAX.saturating_sub(self.rsp.len())
    }

    /// Pack a UUID list of one size. Whole UUIDs only; marks incomplete
    /// (complete_type - 1) when some UUIDs do not fit anywhere.
    fn put_uuid_list(&mut self, complete_type: u8, size: usize, uuids: &[Vec<u8>]) {
        if uuids.is_empty() {
            return;
        }
        let mut rest: Vec<Vec<u8>> = uuids.to_vec();
        let mut chunks: Vec<(bool, Vec<Vec<u8>>)> = Vec::new(); // (in_adv, uuids)
        for in_adv in [true, false] {
            let room = if in_adv {
                self.room_adv()
            } else {
                self.room_rsp()
            };
            if room < 2 + size {
                continue;
            }
            let n = ((room - 2) / size).min(rest.len());
            if n == 0 {
                continue;
            }
            chunks.push((in_adv, rest.drain(..n).collect()));
            if rest.is_empty() {
                break;
            }
        }
        let incomplete = !rest.is_empty() || chunks.len() > 1;
        let t = if incomplete {
            complete_type - 1
        } else {
            complete_type
        };
        for (in_adv, list) in chunks {
            let dst = if in_adv { &mut self.adv } else { &mut self.rsp };
            dst.push((1 + size * list.len()) as u8);
            dst.push(t);
            for u in list {
                dst.extend_from_slice(&u);
            }
        }
    }
}

fn is_synthetic_alias(name: &str, address: &str) -> bool {
    !address.is_empty() && name.eq_ignore_ascii_case(&address.replace(':', "-"))
}

/// Build ADV + scan-response AD structures. Priority (ADV first):
/// flags, name, manufacturer data, UUID lists (16, 32, 128 bit), service
/// data, other AD types. What does not fit in ADV goes to scan response;
/// what fits nowhere is dropped whole.
pub fn build(input: &AdInput) -> AdPayload {
    let mut p = Packer {
        adv: Vec::new(),
        rsp: Vec::new(),
    };
    p.put(0x01, &[input.flags.unwrap_or(0x06)]);

    let name = input.name;
    if !name.is_empty() && !is_synthetic_alias(name, input.address) {
        let nb = name.as_bytes();
        if 2 + nb.len() <= p.room_adv() || 2 + nb.len() <= p.room_rsp() {
            p.put(0x09, nb);
        } else {
            // Shortened Local Name (0x08), cut on a char boundary.
            let room = p.room_adv().max(p.room_rsp()).saturating_sub(2);
            let mut cut = room.min(nb.len());
            while cut > 0 && !name.is_char_boundary(cut) {
                cut -= 1;
            }
            if cut > 0 {
                p.put(0x08, &nb[..cut]);
            }
        }
    }

    let mut u16s = Vec::new();
    let mut u32s = Vec::new();
    let mut u128s = Vec::new();
    for s in input.service_uuids {
        match parse_uuid(s) {
            Some(u @ Uuid::U16(_)) if !u16s.contains(&u.le_bytes()) => u16s.push(u.le_bytes()),
            Some(u @ Uuid::U32(_)) if !u32s.contains(&u.le_bytes()) => u32s.push(u.le_bytes()),
            Some(u @ Uuid::U128(_)) if !u128s.contains(&u.le_bytes()) => u128s.push(u.le_bytes()),
            _ => {}
        }
    }
    // Same order as the old guest fallback (flags, name, manufacturer,
    // 16-bit) so known-good devices (Tesla key) see the same ADV bytes.
    for m in &input.manufacturer {
        if m.len() >= 2 {
            p.put(0xFF, m);
        }
    }
    p.put_uuid_list(0x03, 2, &u16s);
    p.put_uuid_list(0x05, 4, &u32s);
    p.put_uuid_list(0x07, 16, &u128s);

    for (u, data) in &input.service_data {
        let Some(uuid) = parse_uuid(u) else { continue };
        let t = match uuid {
            Uuid::U16(_) => 0x16,
            Uuid::U32(_) => 0x20,
            Uuid::U128(_) => 0x21,
        };
        let mut d = uuid.le_bytes();
        d.extend_from_slice(data);
        p.put(t, &d);
    }
    for (t, data) in &input.extra_ad {
        // Types we already rebuilt are skipped to avoid duplicates.
        if matches!(t, 0x01..=0x09 | 0x16 | 0x20 | 0x21 | 0xFF) {
            continue;
        }
        p.put(*t, data);
    }
    AdPayload {
        adv: p.adv,
        scan_rsp: p.rsp,
    }
}

/// Convenience: service data map -> sorted vec (stable output).
pub fn service_data_vec(m: &HashMap<String, Vec<u8>>) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<_> = m.iter().map(|(k, d)| (k.clone(), d.clone())).collect();
    v.sort();
    v
}

/// Parse AD structures (for tests and sanity checks): Some(list) when valid.
pub fn parse_ad(buf: &[u8]) -> Option<Vec<(u8, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        let len = buf[i] as usize;
        if len == 0 {
            break;
        }
        if i + 1 + len > buf.len() {
            return None;
        }
        out.push((buf[i + 1], buf[i + 2..i + 1 + len].to_vec()));
        i += 1 + len;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWIP_SVC: &str = "18fa8491-0ac4-8421-0677-329c013f34a0";
    const SWIP_ID: &str = "00000000-7050-4e45-0025-50080000001a";

    fn uuids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// All UUIDs (any size) carried in an AD payload, as parsed values.
    fn ad_uuids(buf: &[u8]) -> Vec<Uuid> {
        let mut out = Vec::new();
        for (t, d) in parse_ad(buf).expect("valid AD") {
            let size = match t {
                0x02 | 0x03 => 2,
                0x04 | 0x05 => 4,
                0x06 | 0x07 => 16,
                _ => continue,
            };
            assert_eq!(d.len() % size, 0, "UUID list length must be whole UUIDs");
            for c in d.chunks(size) {
                out.push(match size {
                    2 => Uuid::U16(u16::from_le_bytes([c[0], c[1]])),
                    4 => Uuid::U32(u32::from_le_bytes([c[0], c[1], c[2], c[3]])),
                    _ => {
                        let mut b = [0u8; 16];
                        b.copy_from_slice(c);
                        b.reverse();
                        Uuid::U128(b)
                    }
                });
            }
        }
        out
    }

    fn check_limits(p: &AdPayload) {
        assert!(p.adv.len() <= LEGACY_MAX);
        assert!(p.scan_rsp.len() <= LEGACY_MAX);
        parse_ad(&p.adv).expect("adv valid");
        parse_ad(&p.scan_rsp).expect("rsp valid");
    }

    #[test]
    fn parse_sizes() {
        assert_eq!(parse_uuid("180f"), Some(Uuid::U16(0x180f)));
        assert_eq!(
            parse_uuid("0000180f-0000-1000-8000-00805f9b34fb"),
            Some(Uuid::U16(0x180f))
        );
        assert_eq!(
            parse_uuid("1234abcd-0000-1000-8000-00805f9b34fb"),
            Some(Uuid::U32(0x1234abcd))
        );
        // The old guest fallback turned this into 16-bit 0x8491: must stay 128-bit.
        assert!(matches!(parse_uuid(SWIP_SVC), Some(Uuid::U128(_))));
        assert_eq!(parse_uuid("not-a-uuid"), None);
    }

    #[test]
    fn swipbox_128bit_service_uuid_in_adv() {
        let u = uuids(&[SWIP_SVC, SWIP_ID]);
        let p = build(&AdInput {
            name: "SwipBox",
            address: "00:60:37:00:00:01",
            service_uuids: &u,
            ..Default::default()
        });
        check_limits(&p);
        let adv = ad_uuids(&p.adv);
        assert_eq!(adv, vec![parse_uuid(SWIP_SVC).unwrap()]);
        // LE byte order on air.
        let raw = Uuid::U128([
            0x18, 0xfa, 0x84, 0x91, 0x0a, 0xc4, 0x84, 0x21, 0x06, 0x77, 0x32, 0x9c, 0x01, 0x3f,
            0x34, 0xa0,
        ])
        .le_bytes();
        assert!(p.adv.windows(16).any(|w| w == raw.as_slice()));
        // Name kept in ADV, second 128-bit UUID goes whole to scan response.
        assert!(parse_ad(&p.adv)
            .unwrap()
            .iter()
            .any(|(t, d)| *t == 0x09 && d == b"SwipBox"));
        assert_eq!(ad_uuids(&p.scan_rsp), vec![parse_uuid(SWIP_ID).unwrap()]);
        // Split list is marked incomplete.
        assert!(parse_ad(&p.adv).unwrap().iter().any(|(t, _)| *t == 0x06));
    }

    #[test]
    fn sixteen_bit_only() {
        let u = uuids(&[
            "0000180f-0000-1000-8000-00805f9b34fb",
            "0000180a-0000-1000-8000-00805f9b34fb",
        ]);
        let p = build(&AdInput {
            name: "Sensor",
            service_uuids: &u,
            ..Default::default()
        });
        check_limits(&p);
        assert_eq!(ad_uuids(&p.adv), vec![Uuid::U16(0x180f), Uuid::U16(0x180a)]);
        assert!(parse_ad(&p.adv).unwrap().iter().any(|(t, _)| *t == 0x03));
    }

    #[test]
    fn thirty_two_bit_only() {
        let u = uuids(&["1234abcd-0000-1000-8000-00805f9b34fb"]);
        let p = build(&AdInput {
            service_uuids: &u,
            ..Default::default()
        });
        check_limits(&p);
        assert_eq!(ad_uuids(&p.adv), vec![Uuid::U32(0x1234abcd)]);
        assert!(parse_ad(&p.adv)
            .unwrap()
            .iter()
            .any(|(t, d)| *t == 0x05 && d.len() == 4));
    }

    #[test]
    fn mixed_sizes_never_truncated() {
        let u = uuids(&[
            "0000fe95-0000-1000-8000-00805f9b34fb",
            "1234abcd-0000-1000-8000-00805f9b34fb",
            SWIP_SVC,
            SWIP_ID,
            "6e400001-b5a3-f393-e0a9-e50e24dcca9e",
        ]);
        let p = build(&AdInput {
            name: "Mixed device",
            service_uuids: &u,
            ..Default::default()
        });
        check_limits(&p);
        let mut all = ad_uuids(&p.adv);
        all.extend(ad_uuids(&p.scan_rsp));
        // Every UUID that was sent is an exact input UUID (no bogus short values).
        let expected: Vec<Uuid> = u.iter().map(|s| parse_uuid(s).unwrap()).collect();
        for x in &all {
            assert!(expected.contains(x), "unexpected UUID {x:?}");
        }
        assert!(all.contains(&Uuid::U16(0xfe95)));
        assert!(all.contains(&Uuid::U32(0x1234abcd)));
        assert!(all.contains(&parse_uuid(SWIP_SVC).unwrap()));
    }

    #[test]
    fn tesla_like_name_beacon_and_service() {
        // Tesla vehicle beacon: name "S<16 hex>C", 16-bit service 0x1122,
        // plus 128-bit GATT services BlueZ learned from an earlier connection.
        let u = uuids(&[
            "00001122-0000-1000-8000-00805f9b34fb",
            "00000211-b2d1-43f0-9b88-960cebf8b91e",
        ]);
        let p = build(&AdInput {
            name: "S07fddb4345403f66C",
            manufacturer: vec![vec![0x4c, 0x00, 0x02, 0x15]],
            service_uuids: &u,
            ..Default::default()
        });
        check_limits(&p);
        let ad = parse_ad(&p.adv).unwrap();
        // ADV keeps the old layout: flags, name, manufacturer data.
        assert!(ad
            .iter()
            .any(|(t, d)| *t == 0x09 && d == b"S07fddb4345403f66C"));
        assert!(ad
            .iter()
            .any(|(t, d)| *t == 0xFF && d == &vec![0x4c, 0x00, 0x02, 0x15]));
        // UUIDs that do not fit go whole to scan response, never truncated.
        let mut all = ad_uuids(&p.adv);
        all.extend(ad_uuids(&p.scan_rsp));
        assert!(all.contains(&Uuid::U16(0x1122)));
        assert!(all.contains(&parse_uuid("00000211-b2d1-43f0-9b88-960cebf8b91e").unwrap()));
        // Without manufacturer data the 16-bit service fits in ADV.
        let p2 = build(&AdInput {
            name: "S07fddb4345403f66C",
            service_uuids: &u,
            ..Default::default()
        });
        check_limits(&p2);
        assert!(ad_uuids(&p2.adv).contains(&Uuid::U16(0x1122)));
    }

    #[test]
    fn service_and_manufacturer_data() {
        let sd = vec![
            (
                "0000fe2c-0000-1000-8000-00805f9b34fb".to_string(),
                vec![1, 2],
            ),
            (SWIP_SVC.to_string(), vec![9]),
        ];
        let p = build(&AdInput {
            service_data: sd,
            manufacturer: vec![vec![0x59, 0x00, 7]],
            ..Default::default()
        });
        check_limits(&p);
        let mut all = parse_ad(&p.adv).unwrap();
        all.extend(parse_ad(&p.scan_rsp).unwrap());
        assert!(all
            .iter()
            .any(|(t, d)| *t == 0x16 && d == &vec![0x2c, 0xfe, 1, 2]));
        let mut want = parse_uuid(SWIP_SVC).unwrap().le_bytes();
        want.push(9);
        assert!(all.iter().any(|(t, d)| *t == 0x21 && d == &want));
        assert!(all
            .iter()
            .any(|(t, d)| *t == 0xFF && d == &vec![0x59, 0x00, 7]));
    }

    #[test]
    fn synthetic_alias_is_not_sent_as_name() {
        let u = uuids(&[SWIP_SVC]);
        let p = build(&AdInput {
            name: "AA-BB-CC-DD-EE-FF",
            address: "AA:BB:CC:DD:EE:FF",
            service_uuids: &u,
            ..Default::default()
        });
        assert!(!parse_ad(&p.adv)
            .unwrap()
            .iter()
            .any(|(t, _)| *t == 0x09 || *t == 0x08));
        assert_eq!(ad_uuids(&p.adv), vec![parse_uuid(SWIP_SVC).unwrap()]);
    }

    #[test]
    fn too_many_128_bit_dropped_whole() {
        let many: Vec<String> = (0..6)
            .map(|i| format!("{i:08x}-1111-2222-3333-444455556666"))
            .collect();
        let p = build(&AdInput {
            service_uuids: &many,
            ..Default::default()
        });
        check_limits(&p);
        let mut all = ad_uuids(&p.adv);
        all.extend(ad_uuids(&p.scan_rsp));
        assert_eq!(all.len(), 2);
        for x in &all {
            assert!(matches!(x, Uuid::U128(_)));
        }
    }

    #[test]
    fn extra_ad_types_passed_through() {
        let p = build(&AdInput {
            extra_ad: vec![(0x0a, vec![0xf4]), (0x09, b"dup".to_vec())],
            ..Default::default()
        });
        let ad = parse_ad(&p.adv).unwrap();
        assert!(ad.iter().any(|(t, d)| *t == 0x0a && d == &vec![0xf4]));
        assert!(!ad.iter().any(|(t, _)| *t == 0x09));
    }
}
