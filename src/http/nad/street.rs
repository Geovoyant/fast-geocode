use xxhash_rust::xxh3::xxh3_64;
pub(super) fn tag(s: &str) -> u16 {
    if s.is_empty() {
        0
    } else {
        (xxh3_64(s.as_bytes()) as u16).max(1)
    }
}
pub(super) fn street_key(line: &str, state: &str) -> Option<(u32, u16, String)> {
    let mut words: Vec<_> = line
        .split_whitespace()
        .map(|w| match w {
            "AV" => "AVE",
            "PLAZA" => "PLZ",
            "WY" => "WAY",
            "BOUL" => "BLVD",
            "LA" => "LN",
            "STR" => "ST",
            "ROUTE" => "RTE",
            _ => w,
        })
        .collect();
    let mut d = 0;
    let mut t = 0;
    if words.len() > 1
        && let Some(i) = DIRS.iter().position(|&x| x == words[words.len() - 1])
    {
        d = i;
        words.pop();
    }
    if words.len() > 1
        && let Some(i) = TYPES.iter().position(|&x| x == words[words.len() - 1])
    {
        t = i;
        words.pop();
    }
    if words.len() > 1
        && d == 0
        && let Some(i) = DIRS.iter().position(|&x| x == words[0])
    {
        d = i;
        words.remove(0);
    }
    if words.is_empty() {
        return None;
    }
    let mut stem = String::from(state);
    for &w in &words {
        if let Some(i) = ORD.iter().position(|&x| x == w) {
            stem.push_str(&i.to_string());
            continue;
        }
        let mut v = w;
        for suffix in ["ST", "ND", "RD", "TH"] {
            if let Some(base) = w.strip_suffix(suffix)
                && !base.is_empty()
                && base.bytes().all(|b| b.is_ascii_digit())
            {
                v = base;
            }
        }
        stem.extend(v.chars().filter(|c| c.is_alphanumeric()));
    }
    if stem.len() == state.len() {
        return None;
    }
    Some((
        xxh3_64(stem.as_bytes()) as u32,
        (t * 16 + d) as u16,
        words.join(" "),
    ))
}

pub(super) const DIRS: &[&str] = &["", "N", "S", "E", "W", "NE", "NW", "SE", "SW"];
pub(super) const TYPES: &[&str] = &[
    "", "ST", "RD", "AVE", "DR", "BLVD", "PL", "HWY", "LN", "WAY", "CIR", "CT", "TER", "PKWY",
    "TRL", "SQ", "EXPY", "PKE", "TPKE", "PLZ", "LOOP", "PATH", "CV", "PT", "RUN", "RDG", "XING",
    "ROW", "TRCE", "WALK", "BND", "GLN", "PASS", "VW", "CRK", "CMNS", "HW", "TR", "RISE", "HL",
    "EXT", "RDWY",
];
pub(super) const ORD: &[&str] = &[
    "", "FIRST", "SECOND", "THIRD", "FOURTH", "FIFTH", "SIXTH", "SEVENTH", "EIGHTH", "NINTH",
    "TENTH", "ELEVENTH", "TWELFTH",
];
