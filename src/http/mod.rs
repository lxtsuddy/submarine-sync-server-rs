pub mod access_log;
pub mod body;
pub mod conn;
pub mod pipeline;
pub mod response;
pub mod vars;

use axum::http::HeaderMap;

/// The header's value as PHP's `$_SERVER` holds it: several lines joined with
/// ", ", bytes that aren't UTF-8 kept (lossily) rather than dropped; `None`
/// when the header is absent.
pub(crate) fn header_joined(headers: &HeaderMap, name: &str) -> Option<String> {
    let lines: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(", "))
    }
}
