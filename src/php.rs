//! The PHP behaviours the port depends on: what trim() strips, what (int)
//! and empty() make of a value, how json_encode()/json_decode() are called.

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// PHP trim(): only " \t\n\r\0\x0B".
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'))
}

/// `$arr[$key]`: a JSON object's member, or a list's element by its index.
pub fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key),
        Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
        _ => None,
    }
}

/// Util::str: a field as a string, '' for anything that isn't one.
pub fn str_of(v: &Value, key: &str) -> String {
    match field(v, key) {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn float_to_int(f: f64) -> i64 {
    if f.is_finite() { f as i64 } else { 0 }
}

/// zend_dval_to_lval for a float value: non-finite gives 0, in range truncates,
/// and out of range wraps modulo 2^64 (PHP 8 `(int)`, unlike the string path).
fn wrap_float_to_int(f: f64) -> i64 {
    if !f.is_finite() {
        return 0;
    }
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f) {
        return f as i64;
    }
    // Out of range means |f| >= 2^63, so f is integral and fmod is exact.
    let m = f % 18_446_744_073_709_551_616.0;
    (m as i128).rem_euclid(1i128 << 64) as u64 as i64
}

static NUMERIC_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?").unwrap());

/// (int) of a string: leading whitespace, then the longest numeric prefix.
pub fn int_from_str(s: &str) -> i64 {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    let Some(m) = NUMERIC_PREFIX.find(t) else {
        return 0;
    };
    let p = m.as_str();
    if p.contains(['.', 'e', 'E']) {
        return float_to_int(p.parse::<f64>().unwrap_or(0.0));
    }
    match p.parse::<i128>() {
        Ok(v) => v.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
        Err(_) => {
            if p.starts_with('-') {
                i64::MIN
            } else {
                i64::MAX
            }
        }
    }
}

/// PHP (int) of a decoded JSON value.
pub fn int_cast(v: Option<&Value>) -> i64 {
    match v {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| wrap_float_to_int(n.as_f64().unwrap_or(0.0))),
        Some(Value::String(s)) => int_from_str(s),
        Some(Value::Array(a)) => i64::from(!a.is_empty()),
        Some(Value::Object(o)) => i64::from(!o.is_empty()),
    }
}

/// PHP empty().
pub fn empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => !b,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s.is_empty() || s == "0",
        Some(Value::Array(a)) => a.is_empty(),
        Some(Value::Object(o)) => o.is_empty(),
    }
}

/// PHP (string).
pub fn to_string(v: &Value) -> String {
    match v {
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                let f = n.as_f64().unwrap_or(0.0);
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{}", f as i64)
                } else {
                    format!("{f}")
                }
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => "Array".into(),
    }
}

/// is_array() of a decoded value: a JSON list or object.
pub fn is_array(v: &Value) -> bool {
    matches!(v, Value::Array(_) | Value::Object(_))
}

/// foreach ($arr as $v): a list's items, or an object's values in order.
pub fn values(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        Value::Object(o) => o.values().collect(),
        _ => Vec::new(),
    }
}

pub fn count(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    }
}

/// is_int() of a decoded JSON value (a number past i64 is a float in PHP).
pub fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(n) if n.as_i64().is_some())
}

/// mb_substr($s, 0, $n).
pub fn mb_substr(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// PHP hash_equals on two strings.
pub fn hash_equals(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// PHP truthiness of a string.
pub fn truthy(s: &str) -> bool {
    !s.is_empty() && s != "0"
}

/// `round($x, 1)` as PHP prints it: `5` for 5.0, `1.5` for 1.5.
pub fn round_1(x: f64) -> String {
    let r = (x * 10.0).round() / 10.0;
    let s = format!("{r}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

/// urlencode(): only `[A-Za-z0-9_.-]` stay; a space is `+`; every other byte is `%XX`
/// (upper-case hex). Unlike form_urlencoded, `*` and `~` are encoded too.
pub fn urlencode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// http_build_query() of string fields, in their order.
pub fn http_build_query(fields: &[(&str, String)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// number_format($n) of an integer: thousands separated by commas.
pub fn number_format(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut o = String::new();
    if n < 0 {
        o.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// ctype_digit() of a string: not empty, ASCII digits only.
pub fn ctype_digit(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// json_encode($v, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES): PHP still
/// escapes U+2028 and U+2029 under those flags.
pub fn json_encode(v: &Value) -> String {
    serde_json::to_string(v)
        .unwrap_or_default()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Deepest [ / { nesting outside strings.
fn nesting_depth(raw: &[u8]) -> usize {
    let (mut depth, mut max, mut in_str, mut esc) = (0usize, 0usize, false, false);
    for &c in raw {
        if in_str {
            if esc {
                esc = false
            } else if c == b'\\' {
                esc = true
            } else if c == b'"' {
                in_str = false
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// json_decode($raw, true, 512), then `is_array($decoded) ? $decoded : []`.
pub fn json_decode(raw: &[u8]) -> Value {
    let empty = || Value::Object(Map::new());
    if nesting_depth(raw) > 512 {
        return empty();
    }
    let mut de = serde_json::Deserializer::from_slice(raw);
    de.disable_recursion_limit();
    let v = Value::deserialize(&mut de).and_then(|v| de.end().map(|_| v));
    match v {
        Ok(v @ (Value::Array(_) | Value::Object(_))) => v,
        _ => empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trim_is_ascii_only() {
        assert_eq!(trim(" \t\n\r\0\x0Bab \u{a0}"), "ab \u{a0}");
    }

    #[test]
    fn str_of_is_empty_for_non_strings() {
        let b = json!({"a": "x", "n": 5, "l": ["x"], "z": null});
        assert_eq!(str_of(&b, "a"), "x");
        assert_eq!(str_of(&b, "n"), "");
        assert_eq!(str_of(&b, "l"), "");
        assert_eq!(str_of(&b, "z"), "");
        assert_eq!(str_of(&b, "missing"), "");
        assert_eq!(str_of(&json!(["x"]), "0"), "x");
    }

    #[test]
    fn int_cast_follows_php() {
        assert_eq!(int_cast(None), 0);
        assert_eq!(int_cast(Some(&json!(null))), 0);
        assert_eq!(int_cast(Some(&json!(true))), 1);
        assert_eq!(int_cast(Some(&json!(42))), 42);
        assert_eq!(int_cast(Some(&json!(4.9))), 4);
        assert_eq!(int_cast(Some(&json!("12abc"))), 12);
        assert_eq!(int_cast(Some(&json!("  7"))), 7);
        assert_eq!(int_cast(Some(&json!("1e3"))), 1000);
        assert_eq!(int_cast(Some(&json!("abc"))), 0);
        assert_eq!(int_cast(Some(&json!("99999999999999999999"))), i64::MAX);
        assert_eq!(int_cast(Some(&json!([]))), 0);
        assert_eq!(int_cast(Some(&json!([0]))), 1);
        assert_eq!(int_cast(Some(&json!({"a": 1}))), 1);
        // Out-of-range floats wrap modulo 2^64 (zend_dval_to_lval), not saturate.
        // 1e20 = 5 * 2^64 + 7766279631452241920, and that remainder is below 2^63.
        assert_eq!(int_cast(Some(&json!(1e20))), 7766279631452241920);
        // Decodes as a float: 18446744073709551615 rounds to 2^64, and 2^64 mod 2^64 is 0.
        assert_eq!(int_cast(Some(&json!(18446744073709551615u64))), 0);
        // -1e20 = -5 * 2^64 - 7766279631452241920, so the wrapped value is the negation.
        assert_eq!(int_cast(Some(&json!(-1e20))), -7766279631452241920);
        // 2^63 mod 2^64 = 2^63, which as a signed value is i64::MIN.
        assert_eq!(int_cast(Some(&json!(9223372036854775808u64))), i64::MIN);
    }

    #[test]
    fn empty_follows_php() {
        for v in [
            json!(null),
            json!(false),
            json!(0),
            json!(0.0),
            json!(""),
            json!("0"),
            json!([]),
            json!({}),
        ] {
            assert!(empty(Some(&v)), "{v}");
        }
        for v in [
            json!(true),
            json!(1),
            json!("a"),
            json!("00"),
            json!([0]),
            json!({"a": 0}),
        ] {
            assert!(!empty(Some(&v)), "{v}");
        }
        assert!(empty(None));
    }

    #[test]
    fn is_int_only_for_integers() {
        assert!(is_int(&json!(5)));
        assert!(!is_int(&json!(5.0)));
        assert!(!is_int(&json!("5")));
        assert!(!is_int(&json!(18446744073709551615u64)));
    }

    #[test]
    fn values_of_list_and_map_keep_order() {
        let v: Value = json_decode(br#"{"b": 1, "a": 2}"#);
        assert_eq!(values(&v), vec![&json!(1), &json!(2)]);
        assert_eq!(count(&json!([1, 2, 3])), 3);
    }

    #[test]
    fn json_encode_matches_php_flags() {
        assert_eq!(
            json_encode(&json!({"a": "é/\u{2028}"})),
            "{\"a\":\"é/\\u2028\"}"
        );
    }

    #[test]
    fn json_decode_falls_back_to_empty_object() {
        assert_eq!(json_decode(b"not json"), json!({}));
        assert_eq!(json_decode(b"\"a string\""), json!({}));
        assert_eq!(json_decode(b"5"), json!({}));
        assert_eq!(json_decode(b"[1]"), json!([1]));
        assert_eq!(json_decode(br#"{"a":"\ud800"}"#), json!({}));
        let deep_ok = format!("{}{}", "[".repeat(512), "]".repeat(512));
        assert_ne!(json_decode(deep_ok.as_bytes()), json!({}));
        let too_deep = format!("{}{}", "[".repeat(513), "]".repeat(513));
        assert_eq!(json_decode(too_deep.as_bytes()), json!({}));
    }

    #[test]
    fn to_string_follows_php() {
        assert_eq!(to_string(&json!(null)), "");
        assert_eq!(to_string(&json!(true)), "1");
        assert_eq!(to_string(&json!(false)), "");
        assert_eq!(to_string(&json!(12)), "12");
        assert_eq!(to_string(&json!(1.5)), "1.5");
        assert_eq!(to_string(&json!(["x"])), "Array");
    }

    #[test]
    fn mb_substr_counts_characters() {
        assert_eq!(mb_substr("ééé", 2), "éé");
    }

    #[test]
    fn quota_text_numbers() {
        assert_eq!(round_1(5.0), "5");
        assert_eq!(round_1(1.5), "1.5");
        assert_eq!(round_1(1.0 / 1024.0), "0");
        assert_eq!(round_1(0.25), "0.3");
    }

    #[test]
    fn urlencode_like_php() {
        // php -r 'echo urlencode("a*b~c d");' → a%2Ab%7Ec+d
        assert_eq!(urlencode("a*b~c d"), "a%2Ab%7Ec+d");
        assert_eq!(urlencode("AZaz09_.-"), "AZaz09_.-");
        assert_eq!(urlencode("a&b=c/é"), "a%26b%3Dc%2F%C3%A9");
        // http_build_query(['q' => 'a b*~', 'page' => 3])
        assert_eq!(
            http_build_query(&[("q", "a b*~".to_string()), ("page", "3".to_string())]),
            "q=a+b%2A%7E&page=3"
        );
        assert_eq!(http_build_query(&[]), "");
    }

    #[test]
    fn number_format_like_php() {
        assert_eq!(number_format(0), "0");
        assert_eq!(number_format(999), "999");
        assert_eq!(number_format(1000), "1,000");
        assert_eq!(number_format(1234567), "1,234,567");
        assert_eq!(number_format(-1234), "-1,234");
    }

    #[test]
    fn ctype_digit_like_php() {
        assert!(ctype_digit("0123"));
        assert!(!ctype_digit(""));
        assert!(!ctype_digit("12a"));
        assert!(!ctype_digit("-1"));
        assert!(!ctype_digit(" 1"));
    }
}
