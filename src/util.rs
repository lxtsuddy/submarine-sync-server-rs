//! Util.php: small helpers used everywhere.

use crate::php;
use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use sha2::Sha256;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{LazyLock, OnceLock};

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The stored form of a token: HMAC-SHA256 with the pepper, as hex.
pub fn hash_token(raw: &str, pepper: &str) -> String {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(pepper.as_bytes())
        .expect("HMAC takes any key length");
    m.update(raw.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// Hex of N random bytes.
pub fn random_token(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::fill(&mut b[..]);
    hex::encode(b)
}

static EMAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?)*$").unwrap()
});

/// Util::validEmail.
pub fn valid_email(email: &str) -> bool {
    email.len() <= 191 && EMAIL_RE.is_match(email) && filter_validate_email(email)
}

/// PHP's FILTER_VALIDATE_EMAIL for the unquoted form (quoted local parts are
/// refused): local part 1-64 characters of dot-atoms; a domain of two or more
/// labels whose last starts with a letter (or is xn--); 254 characters at most.
pub fn filter_validate_email(email: &str) -> bool {
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || email.len() > 254 {
        return false;
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return false;
    }
    if !local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-.".contains(&b))
    {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for l in &labels {
        if l.is_empty()
            || l.len() > 63
            || l.starts_with('-')
            || l.ends_with('-')
            || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.as_bytes()[0].is_ascii_alphabetic() || tld.to_ascii_lowercase().starts_with("xn--")
}

/// A record's uuid, entity type and hex blob, as /sync and /shares/sync check them.
pub(crate) static UUID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{1,64}$").unwrap());
pub(crate) static ETYPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9_]{1,24}$").unwrap());
pub(crate) static HEX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]*$").unwrap());

static STAMP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{15}):[0-9]{5}:[0-9A-Za-z]{1,26}$").unwrap());

/// Util::validSyncStamp: "{ms:015}:{counter:05}:{node}", at most a day ahead.
pub fn valid_sync_stamp_at(uat: &str, now_ms: i64) -> bool {
    let Some(c) = STAMP_RE.captures(uat) else {
        return false;
    };
    c[1].parse::<i64>()
        .is_ok_and(|ms| ms <= now_ms + 86_400_000)
}

pub fn valid_sync_stamp(uat: &str) -> bool {
    valid_sync_stamp_at(uat, now_ms())
}

/// Util::passwordProblem.
pub fn password_problem(password: &str, min: usize) -> Option<String> {
    if password.len() < min {
        return Some(format!("The password needs {min} characters or more."));
    }
    if password.len() > 72 {
        return Some("The password is too long: 72 bytes at most (fewer letters outside A-Z, which take 2 to 4 bytes each).".into());
    }
    if password.contains('\0') {
        return Some("The password has a character that is not allowed.".into());
    }
    None
}

/// FILTER_VALIDATE_IP.
pub fn parse_ip(s: &str) -> Option<IpAddr> {
    s.parse().ok()
}

/// The addresses FILTER_FLAG_NO_PRIV_RANGE | FILTER_FLAG_NO_RES_RANGE refuse.
pub fn is_private_or_reserved(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || o[0] == 0
                || o[0] == 127
                || (o[0] == 169 && o[1] == 254)
                || o[0] >= 240
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || a.is_loopback()
                || a.is_unspecified()
                || a.to_ipv4_mapped().is_some()
        }
    }
}

fn ip_bytes(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(a) => a.octets().to_vec(),
        IpAddr::V6(a) => a.octets().to_vec(),
    }
}

/// Util::ipInCidr (compares the inet_pton bytes, so v4 never matches a v6 range).
pub fn ip_in_cidr(ip: &str, cidr: &str) -> bool {
    let Some((network, prefix)) = cidr.split_once('/') else {
        return matches!((parse_ip(ip), parse_ip(cidr)), (Some(a), Some(b)) if ip_bytes(a) == ip_bytes(b));
    };
    let (Some(a), Some(n)) = (parse_ip(ip), parse_ip(network)) else {
        return false;
    };
    let (a, n) = (ip_bytes(a), ip_bytes(n));
    if a.len() != n.len() || prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(prefix) = prefix.parse::<usize>() else {
        return false;
    };
    if prefix > a.len() * 8 {
        return false;
    }
    let (whole, extra) = (prefix / 8, prefix % 8);
    if a[..whole] != n[..whole] {
        return false;
    }
    if extra == 0 {
        return true;
    }
    let mask = (0xffu16 << (8 - extra)) as u8;
    (a[whole] & mask) == (n[whole] & mask)
}

/// Util::rateKeyIp: an IPv6 address counts as its /64; IPv4-mapped as IPv4.
pub fn rate_key_ip(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            let mut o = v6.octets();
            o[8..].fill(0);
            format!("{}/64", Ipv6Addr::from(o))
        }
        _ => ip.to_string(),
    }
}

/// Host names of trusted proxies, looked up once per request.
#[derive(Default)]
pub struct Resolver {
    cache: HashMap<String, Vec<IpAddr>>,
}

impl Resolver {
    pub async fn resolve(&mut self, host: &str) -> Vec<IpAddr> {
        if let Some(v) = self.cache.get(host) {
            return v.clone();
        }
        let v: Vec<IpAddr> = match tokio::net::lookup_host((host, 0)).await {
            Ok(it) => it.map(|sa| sa.ip()).collect(),
            Err(_) => Vec::new(),
        };
        self.cache.insert(host.to_string(), v.clone());
        v
    }
}

/// Util::isTrustedProxy: a host name is looked up only for a private or loopback peer.
pub async fn is_trusted_proxy(ip: &str, trusted: &[String], r: &mut Resolver) -> bool {
    let Some(addr) = parse_ip(ip) else {
        return false;
    };
    let private = is_private_or_reserved(&addr);
    for entry in trusted {
        if parse_ip(entry).is_some() || entry.contains('/') {
            if ip_in_cidr(ip, entry) {
                return true;
            }
            continue;
        }
        if !private {
            continue;
        }
        if r.resolve(entry).await.contains(&addr) {
            return true;
        }
    }
    false
}

static PORT_V6: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[([0-9A-Fa-f:.]+)\](?::[0-9]+)?$").unwrap());
static PORT_V4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{1,3}(?:\.[0-9]{1,3}){3}):[0-9]+$").unwrap());

fn strip_port(hop: &str) -> String {
    if let Some(c) = PORT_V6.captures(hop) {
        return c[1].to_string();
    }
    if let Some(c) = PORT_V4.captures(hop) {
        return c[1].to_string();
    }
    hop.to_string()
}

/// Util::clientIp. `header_value` is the configured header's value (several
/// lines of it joined with ", "), or None.
pub async fn client_ip(
    remote: &str,
    header_value: Option<&str>,
    trusted: &[String],
    header_name: &str,
    r: &mut Resolver,
) -> String {
    let value = php::trim(header_value.unwrap_or(""));
    if value.is_empty() || trusted.is_empty() || !is_trusted_proxy(remote, trusted, r).await {
        return remote.to_string();
    }
    if header_name != "X-Forwarded-For" {
        return if parse_ip(value).is_some() {
            value.to_string()
        } else {
            remote.to_string()
        };
    }
    let chain: Vec<&str> = value.split(',').map(php::trim).collect();
    for i in (0..chain.len()).rev() {
        let hop = strip_port(chain[i]);
        if parse_ip(&hop).is_none() {
            return if i == chain.len() - 1 {
                remote.to_string()
            } else {
                strip_port(chain[i + 1])
            };
        }
        if !is_trusted_proxy(&hop, trusted, r).await {
            return hop;
        }
    }
    strip_port(chain[0])
}

/// Util::isHttps. This server speaks plain HTTP itself, so only a trusted
/// proxy's X-Forwarded-Proto (its right-most value) can say https.
pub async fn is_https(
    remote: &str,
    forwarded_proto: Option<&str>,
    trusted: &[String],
    r: &mut Resolver,
) -> bool {
    let proto = forwarded_proto
        .unwrap_or("")
        .rsplit(',')
        .next()
        .map(|p| php::trim(p).to_ascii_lowercase())
        .unwrap_or_default();
    proto == "https" && !trusted.is_empty() && is_trusted_proxy(remote, trusted, r).await
}

/// Util::dockerGateway: in the Docker image (SUBMARINE_IN_DOCKER=1), the container's default
/// gateway, the address connections from the host machine to the published port arrive
/// from. None anywhere else, and when it can't be read: outside a container, the default
/// gateway is a router.
pub fn docker_gateway() -> Option<String> {
    static GW: OnceLock<Option<String>> = OnceLock::new();
    GW.get_or_init(|| {
        if std::env::var("SUBMARINE_IN_DOCKER").as_deref() != Ok("1") {
            return None;
        }
        gateway_from_route(&std::fs::read_to_string("/proc/net/route").ok()?)
    })
    .clone()
}

/// The default route's gateway in /proc/net/route text. Destination 0.0.0.0 is the default
/// route; the gateway is a 32-bit number in the machine's own byte order.
pub fn gateway_from_route(text: &str) -> Option<String> {
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let gw = f.get(2).copied().unwrap_or("");
        if f.get(1) == Some(&"00000000")
            && gw.len() == 8
            && gw.bytes().all(|b| b.is_ascii_hexdigit())
            && gw != "00000000"
        {
            let n = u32::from_str_radix(gw, 16).ok()?;
            return Some(Ipv4Addr::from(n.to_ne_bytes()).to_string());
        }
    }
    None
}

pub const MAX_OBJECT_KEYS: usize = 1000;
const MAX_JSON_DEPTH: usize = 64;

/// Util::jsonShapeOk: one linear pass, refusing an object with more than
/// MAX_OBJECT_KEYS keys or nesting past MAX_JSON_DEPTH. Bodies under 16 KB skip it.
pub fn json_shape_ok(raw: &[u8]) -> bool {
    let len = raw.len();
    if len < 16384 {
        return true;
    }
    let mut keys = vec![0usize; MAX_JSON_DEPTH + 2];
    let mut is_object = [false; MAX_JSON_DEPTH + 2];
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < len {
        match raw[i..]
            .iter()
            .position(|&c| matches!(c, b'"' | b'{' | b'}' | b'[' | b']'))
        {
            None => break,
            Some(p) => i += p,
        }
        let c = raw[i];
        if c == b'"' {
            let mut j = i + 1;
            loop {
                match raw[j..].iter().position(|&c| c == b'"') {
                    None => return true, // not JSON; json_decode says so
                    Some(p) => j += p,
                }
                let mut backslashes = 0;
                let mut k = j - 1;
                while k > i && raw[k] == b'\\' {
                    backslashes += 1;
                    k -= 1;
                }
                if backslashes % 2 == 0 {
                    break;
                }
                j += 1;
            }
            if depth > 0 && is_object[depth] {
                let mut n = j + 1;
                while n < len && matches!(raw[n], b' ' | b'\n' | b'\r' | b'\t') {
                    n += 1;
                }
                if n < len && raw[n] == b':' {
                    keys[depth] += 1;
                    if keys[depth] > MAX_OBJECT_KEYS {
                        return false;
                    }
                }
            }
            i = j + 1;
        } else if c == b'{' || c == b'[' {
            depth += 1;
            if depth > MAX_JSON_DEPTH {
                return false;
            }
            is_object[depth] = c == b'{';
            keys[depth] = 0;
            i += 1;
        } else {
            depth = depth.saturating_sub(1);
            i += 1;
        }
    }
    true
}

/// Util::holdUntil: wait until the request is `floor_ms` old.
pub async fn hold_until(start: tokio::time::Instant, floor_ms: u64) {
    tokio::time::sleep_until(start + std::time::Duration::from_millis(floor_ms)).await;
}

/// Util::constantTimeJitter: 80-220 ms.
pub async fn constant_time_jitter() {
    let us: u64 = rand::random_range(80_000..=220_000);
    tokio::time::sleep(std::time::Duration::from_micros(us)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_plain_printable_form_only() {
        for (addr, ok) in [
            ("first.last+tag@sub.example.co", true),
            ("o'neil@example.com", true),
            ("a@b", false),
            ("\"quoted\"@example.com", false),
            ("\"a\x1b[8mb\"@example.com", false),
            ("\"a\\ b\"@example.com", false),
            ("x\n@example.com", false),
            ("a b@example.com", false),
            ("ab@-example.com", false),
        ] {
            assert_eq!(valid_email(addr), ok, "{addr:?}");
        }
        assert!(!valid_email(&format!("{}@example.com", "a".repeat(65))));
        assert!(!valid_email("a..b@example.com"));
        assert!(!valid_email(".a@example.com"));
        assert!(!valid_email("a@example.1com"));
    }

    #[test]
    fn stamp_rule() {
        let ms = now_ms();
        let stamp = |m: i64, node: &str| format!("{m:015}:{:05}:{node}", 0);
        for (label, s, want) in [
            ("now", stamp(ms, "a1b2c3d4e5f60718"), true),
            (
                "escrow sentinel",
                "000000000000000:00000:0".to_string(),
                true,
            ),
            (
                "backfill sentinel",
                "000000000000001:00000:backfill".to_string(),
                true,
            ),
            (
                "23 hours ahead",
                stamp(ms + 23 * 3_600_000, "a1b2c3d4e5f60718"),
                true,
            ),
            (
                "25 hours ahead",
                stamp(ms + 25 * 3_600_000, "a1b2c3d4e5f60718"),
                false,
            ),
            (
                "all nines",
                "999999999999999:00000:remote".to_string(),
                false,
            ),
            ("short millis", "1234:00000:node".to_string(), false),
            ("node with a dash", stamp(ms, "ab-cd"), false),
            (
                "trailing newline",
                format!("{}\n", stamp(ms, "a1b2c3d4e5f60718")),
                false,
            ),
            (
                "unicode digits",
                "١٢٣٤٥٦٧٨٩٠١٢٣٤٥:00000:a".to_string(),
                false,
            ),
        ] {
            assert_eq!(valid_sync_stamp_at(&s, ms), want, "{label}");
        }
    }

    #[test]
    fn rate_keys() {
        for (inp, want) in [
            ("2001:db8:1:2:3:4:5:6", "2001:db8:1:2::/64"),
            ("2001:db8:1:2:ffff:ffff:ffff:ffff", "2001:db8:1:2::/64"),
            ("2001:db8::1", "2001:db8::/64"),
            ("::ffff:198.51.100.7", "198.51.100.7"),
            ("198.51.100.7", "198.51.100.7"),
            ("not an ip", "not an ip"),
        ] {
            assert_eq!(rate_key_ip(inp), want, "{inp}");
        }
    }

    #[test]
    fn cidr() {
        assert!(ip_in_cidr("172.18.0.3", "172.16.0.0/12"));
        assert!(!ip_in_cidr("172.32.0.1", "172.16.0.0/12"));
        assert!(ip_in_cidr("10.0.0.5", "10.0.0.5"));
        assert!(!ip_in_cidr("::ffff:10.0.0.5", "10.0.0.0/8"));
        assert!(ip_in_cidr("2001:db8::5", "2001:db8::/32"));
        assert!(!ip_in_cidr("10.0.0.5", "10.0.0.0/33"));
        assert!(!ip_in_cidr("10.0.0.5", "10.0.0.0/x"));
    }

    fn v(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    async fn ip_case(
        remote: &str,
        xff: Option<&str>,
        real: Option<&str>,
        cf: Option<&str>,
        trusted: &[&str],
        header: &str,
    ) -> String {
        let value = match header {
            "X-Real-IP" => real,
            "CF-Connecting-IP" => cf,
            _ => xff,
        };
        client_ip(remote, value, &v(trusted), header, &mut Resolver::default()).await
    }

    #[tokio::test]
    async fn client_ip_cases() {
        let x = "X-Forwarded-For";
        assert_eq!(
            ip_case("198.51.100.7", Some("203.0.113.9"), None, None, &[], x).await,
            "198.51.100.7"
        );
        assert_eq!(
            ip_case(
                "198.51.100.7",
                Some("203.0.113.9"),
                None,
                None,
                &["10.0.0.5"],
                x
            )
            .await,
            "198.51.100.7"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                Some("203.0.113.9"),
                None,
                None,
                &["10.0.0.5"],
                x
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "172.18.0.3",
                Some("203.0.113.9"),
                None,
                None,
                &["172.16.0.0/12"],
                x
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                Some("1.2.3.4, 203.0.113.9"),
                None,
                None,
                &["10.0.0.5"],
                x
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                Some("1.2.3.4, 203.0.113.9, 10.0.0.6"),
                None,
                None,
                &["10.0.0.0/24"],
                x
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                Some("203.0.113.9:4711"),
                None,
                None,
                &["10.0.0.5"],
                x
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                Some("[2001:db8::5]:443"),
                None,
                None,
                &["10.0.0.5"],
                x
            )
            .await,
            "2001:db8::5"
        );
        assert_eq!(
            ip_case("10.0.0.5", Some("nope"), None, None, &["10.0.0.5"], x).await,
            "10.0.0.5"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                Some("1.1.1.1"),
                Some("203.0.113.9"),
                None,
                &["10.0.0.5"],
                "X-Real-IP"
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "10.0.0.5",
                None,
                None,
                Some("2001:db8::7"),
                &["10.0.0.5"],
                "CF-Connecting-IP"
            )
            .await,
            "2001:db8::7"
        );
        assert_eq!(
            ip_case(
                "127.0.0.1",
                Some("203.0.113.9"),
                None,
                None,
                &["localhost"],
                x
            )
            .await,
            "203.0.113.9"
        );
        assert_eq!(
            ip_case(
                "127.0.0.1",
                Some("203.0.113.9"),
                None,
                None,
                &["no-such-host.invalid"],
                x
            )
            .await,
            "127.0.0.1"
        );
        assert_eq!(
            ip_case(
                "198.51.100.7",
                Some("203.0.113.9"),
                None,
                None,
                &["localhost"],
                x
            )
            .await,
            "198.51.100.7"
        );
    }

    #[tokio::test]
    async fn https_through_a_trusted_proxy() {
        let mut r = Resolver::default();
        assert!(is_https("10.0.0.5", Some("https"), &v(&["10.0.0.5"]), &mut r).await);
        assert!(!is_https("10.0.0.5", Some("https"), &v(&["10.0.0.9"]), &mut r).await);
        assert!(!is_https("10.0.0.5", Some("https, http"), &v(&["10.0.0.5"]), &mut r).await);
        assert!(is_https("10.0.0.5", Some("http, https"), &v(&["10.0.0.5"]), &mut r).await);
        assert!(!is_https("10.0.0.5", None, &v(&["10.0.0.5"]), &mut r).await);
    }

    #[test]
    fn passwords() {
        assert_eq!(
            password_problem("short", 8).as_deref(),
            Some("The password needs 8 characters or more.")
        );
        assert!(
            password_problem(&"a".repeat(73), 8)
                .unwrap()
                .starts_with("The password is too long")
        );
        assert_eq!(
            password_problem("abcd\0efgh", 8).as_deref(),
            Some("The password has a character that is not allowed.")
        );
        assert_eq!(password_problem("correct horse", 8), None);
    }

    #[test]
    fn tokens() {
        assert_eq!(random_token(24).len(), 48);
        assert_eq!(
            hash_token("x", "k"),
            "c38edc8815c8489f64738978f44008f8596345545f0baa68ef6fcf5c53e57189"
        );
    }

    // tests/json-shape-test.php
    fn keys(range: std::ops::RangeInclusive<usize>) -> String {
        range
            .map(|n| format!("\"k{n}\":1"))
            .collect::<Vec<_>>()
            .join(",")
    }

    #[test]
    fn json_shape_guard() {
        let pad = " ".repeat(20000);
        let mut recs = Vec::new();
        for i in 0..5000 {
            recs.push(serde_json::json!({"uuid": format!("{i:032x}"), "entity_type": "servers", "updated_at": "000001760000000:00001:abcd",
                "deleted": false, "blob": "ab".repeat(350), "rev": i, "edited_by": "me@example.com", "x": 1}));
        }
        let legit = serde_json::to_vec(
            &serde_json::json!({"profile": "abc", "since": "", "records": recs}),
        )
        .unwrap();
        let t = std::time::Instant::now();
        assert!(json_shape_ok(&legit));
        assert!(t.elapsed().as_secs_f64() < 1.0);
        let tiny = serde_json::to_vec(
            &serde_json::json!({"records": vec![serde_json::json!({"a":1,"b":2,"c":3}); 100000]}),
        )
        .unwrap();
        assert!(json_shape_ok(&tiny));
        let flood = format!("{{{}}}", keys(0..=107000));
        assert!(!json_shape_ok(flood.as_bytes()));
        let nested = format!(
            "{{\"profile\":\"p\",\"records\":[{{\"uuid\":\"u\",\"blob\":\"b\",{}}}]}}{pad}",
            keys(0..=5000)
        );
        assert!(!json_shape_ok(nested.as_bytes()));
        assert!(json_shape_ok(
            format!("{{{}}}{pad}", keys(1..=MAX_OBJECT_KEYS)).as_bytes()
        ));
        assert!(!json_shape_ok(
            format!("{{{}}}{pad}", keys(1..=MAX_OBJECT_KEYS + 1)).as_bytes()
        ));
        let padded = format!("[{}{flood}]", "{},".repeat(50000));
        assert!(!json_shape_ok(padded.as_bytes()));
        let tricky = format!(
            "{}{pad}",
            serde_json::json!({"records": [{"name": "a\"b\":1,\"c\":2", "note": "{\"x\":1,\"y\":2,\"z\":3}", "blob": "\"\\\\".repeat(10)}]})
        );
        assert!(json_shape_ok(tricky.as_bytes()));
        let escaped = format!("{{\"a\\\"b\":1,\"c\\\\\":2,{}}}{pad}", keys(0..=1200));
        assert!(!json_shape_ok(escaped.as_bytes()));
        assert!(!json_shape_ok(
            format!("{}{}{pad}", "[".repeat(100), "]".repeat(100)).as_bytes()
        ));
        assert!(json_shape_ok(
            format!("{}{}{pad}", "[".repeat(10), "]".repeat(10)).as_bytes()
        ));
        assert!(json_shape_ok(
            format!("{{\"a\":\"{}", "x".repeat(20000)).as_bytes()
        ));
        assert!(json_shape_ok("hello ".repeat(5000).as_bytes()));
        assert!(json_shape_ok(b"{\"a\":1}"));
        let small = format!("{{{}}}", keys(0..=1500));
        assert!(small.len() < 16384 && json_shape_ok(small.as_bytes()));
    }

    const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
eth0\t00000000\t0101A8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0\n\
eth0\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";

    #[test]
    #[cfg(target_endian = "little")]
    fn the_default_route_gives_the_gateway() {
        // The gateway is a 32-bit number in the machine's own byte order (PHP: pack('L')).
        assert_eq!(gateway_from_route(ROUTE).as_deref(), Some("192.168.1.1"));
        assert_eq!(
            gateway_from_route("eth0 00000000 010011AC 0003\n").as_deref(),
            Some("172.17.0.1")
        );
    }

    #[test]
    fn no_default_route_no_gateway() {
        assert_eq!(gateway_from_route(""), None);
        assert_eq!(gateway_from_route("eth0\t0001A8C0\t0101A8C0\t0001\n"), None);
        assert_eq!(gateway_from_route("eth0\t00000000\t00000000\t0001\n"), None);
        assert_eq!(gateway_from_route("eth0\t00000000\t0101A8C\t0003\n"), None);
        assert_eq!(gateway_from_route("eth0\t00000000\t0101A8CZ\t0003\n"), None);
    }

    #[test]
    fn the_gateway_rule_is_only_for_the_docker_image() {
        // SUBMARINE_IN_DOCKER is not set where the tests run.
        assert_eq!(std::env::var("SUBMARINE_IN_DOCKER").ok(), None);
        assert_eq!(docker_gateway(), None);
    }
}
