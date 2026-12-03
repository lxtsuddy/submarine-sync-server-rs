//! The panel's page text (admin-panel.php:83-137, 142-153, 225-229, 321-378), copied
//! byte for byte; the golden pages in testdata/ come from the PHP code itself (make.sh).

use crate::admin::{Listed, Totals};
use crate::php;

const CSS: &str = r#":root{--bg:#f6f7f9;--card:#fff;--ink:#1b1f24;--muted:#5b6672;--line:#dde2e8;--accent:#0b6bcb;--bad:#b42318;--ok:#067647;color-scheme:light}
@media (prefers-color-scheme:dark){:root{--bg:#0f1318;--card:#171c22;--ink:#e6eaef;--muted:#9aa5b1;--line:#2a323c;--accent:#5aa9f5;--bad:#f97066;--ok:#47cd89;color-scheme:dark}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:14px/1.45 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;padding:24px 16px}
main{max-width:1100px;margin:0 auto}h1{font-size:20px;margin:0 0 4px}h2{font-size:15px;margin:0 0 10px}
.muted{color:var(--muted)}.card{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:16px;margin:0 0 16px}
.top{display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:16px}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:10px}
.stat b{display:block;font-size:20px}.stat span{color:var(--muted);font-size:12px}
form.inline{display:inline}input,button{font:inherit}
input[type=text],input[type=email],input[type=password],input[type=search]{padding:7px 9px;border:1px solid var(--line);border-radius:6px;background:var(--bg);color:var(--ink);min-width:0}
button{padding:7px 12px;border-radius:6px;border:1px solid var(--line);background:var(--card);color:var(--ink);cursor:pointer}
button.primary{background:var(--accent);border-color:var(--accent);color:#fff}button.danger{color:var(--bad)}
.row{display:flex;gap:8px;flex-wrap:wrap;align-items:center}
.wrap{overflow-x:auto}table{border-collapse:collapse;width:100%}th,td{text-align:left;padding:8px 6px;border-top:1px solid var(--line);vertical-align:top;white-space:nowrap}
th{font-weight:600;color:var(--muted);font-size:12px;border-top:0}td.actions{white-space:normal;min-width:260px}td.actions form{margin:0 4px 4px 0}
.flash{padding:10px 12px;border-radius:8px;margin:0 0 16px;border:1px solid var(--line);background:var(--card)}.flash.err{border-color:var(--bad);color:var(--bad)}
.code{font:600 15px ui-monospace,Menlo,Consolas,monospace;padding:12px;border:1px dashed var(--line);border-radius:8px;user-select:all;word-break:break-all;background:var(--bg)}
.login{max-width:360px;margin:8vh auto}.login input{width:100%;margin:6px 0 12px}
.pill{font-size:12px;padding:1px 7px;border-radius:999px;border:1px solid var(--line)}.pill.banned{color:var(--bad)}.pill.active{color:var(--ok)}
.pager{display:flex;gap:12px;margin-top:10px}"#;

/// The "HTTPS needed" card (admin-panel.php:144-147), naming the Rust command.
pub const HTTPS_NEEDED: &str = "<div class=\"card login\"><h1>HTTPS needed</h1><p>The admin panel only opens over HTTPS, so the password and the session can't be read on the way. Open it at its https:// address, or use the command line: <code>submarine-sync-server admin</code>. (For a browser on the server itself, plain http can be switched on with SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL.)</p></div>";

/// admin-panel.php:207, naming the Rust command.
pub const TOO_MANY_TRIES: &str =
    "Too many failed tries. Wait a while, or use submarine-sync-server admin on the server.";

pub const INVITE_HOW: &str = "In Submarine: Cloud sync, set the sync server to this one, choose \"Have a verify token? Continue verifying\", paste the code, then choose a password.";

pub const RESET_HOW: &str = "In Submarine: Cloud sync, Sign in, \"Forgot password?\", \"Already have a reset token? Continue\", paste the code and choose a new password. Every device of the account is signed out.";

/// htmlspecialchars($s, ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8').
pub fn h(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#039;"),
            _ => o.push(c),
        }
    }
    o
}

/// The page around a body (admin_page()).
pub fn admin_page(title: &str, body: &str, nonce: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex,nofollow\"><title>{}</title><style nonce=\"{}\">{CSS}</style></head><body><main>{body}</main></body></html>",
        h(title),
        h(nonce)
    )
}

/// base64_encode(random_bytes(16)).
pub fn nonce() -> String {
    use base64::Engine;
    let mut b = [0u8; 16];
    rand::fill(&mut b[..]);
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// The sign-in card (admin-panel.php:225-229).
pub fn login(panel: &str, error: Option<&str>) -> String {
    format!(
        "<div class=\"card login\"><h1>Submarine sync</h1><p class=\"muted\">Admin panel</p>{}<form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"do\" value=\"login\"><label for=\"pw\">Admin password</label><input id=\"pw\" type=\"password\" name=\"password\" autocomplete=\"current-password\" autofocus required><button class=\"primary\" type=\"submit\">Sign in</button></form></div>",
        error
            .map(|e| format!("<div class=\"flash err\">{}</div>", h(e)))
            .unwrap_or_default(),
        h(panel)
    )
}

/// $hidden: one hidden input per field, in order.
pub fn hidden(fields: &[(&str, String)]) -> String {
    fields
        .iter()
        .map(|(k, v)| {
            format!(
                "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
                h(k),
                h(v)
            )
        })
        .collect()
}

/// bytes_text().
pub fn bytes_text(b: i64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1048576 {
        format!("{} KB", php::round_1(b as f64 / 1024.0))
    } else {
        format!("{} MB", php::round_1(b as f64 / 1048576.0))
    }
}

fn gmdate(ts: i64, fmt: &str) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.format(fmt).to_string())
        .unwrap_or_default()
}

/// when_text(): how long ago, with the UTC time as its title.
pub fn when_text(ts: Option<i64>, now: i64) -> String {
    let ts = match ts {
        Some(t) if t != 0 => t,
        _ => return "<span class=\"muted\">-</span>".to_string(),
    };
    let s = now - ts;
    let t = if s < 120 {
        "just now".to_string()
    } else if s < 7200 {
        format!("{} min ago", s / 60)
    } else if s < 172800 {
        format!("{} h ago", s / 3600)
    } else {
        gmdate(ts, "%Y-%m-%d")
    };
    format!(
        "<span title=\"{} UTC\">{}</span>",
        gmdate(ts, "%Y-%m-%d %H:%M"),
        h(&t)
    )
}

/// How long a code works (admin-panel.php:333).
pub fn life_text(ttl: i64) -> String {
    if ttl % 86400 == 0 {
        format!("{} day{}", ttl / 86400, if ttl == 86400 { "" } else { "s" })
    } else {
        format!("{} hours", ttl / 3600)
    }
}

/// $self (admin-panel.php:243): the panel with this page's search and page number. Whether a
/// `?` follows is decided on `$q !== '' || $page > 1`; array_filter then drops a `'0'` search.
pub fn self_url(panel: &str, q: &str, page: i64) -> String {
    if q.is_empty() && page <= 1 {
        return panel.to_string();
    }
    let mut f: Vec<(&str, String)> = Vec::new();
    if php::truthy(q) {
        f.push(("q", q.to_string()));
    }
    if page > 1 {
        f.push(("page", page.to_string()));
    }
    format!("{panel}?{}", php::http_build_query(&f))
}

/// The pager's $link (admin-panel.php:373), escaped.
pub fn page_link(panel: &str, q: &str, page: i64) -> String {
    let mut f: Vec<(&str, String)> = Vec::new();
    if php::truthy(q) {
        f.push(("q", q.to_string()));
    }
    if page != 0 {
        f.push(("page", page.to_string()));
    }
    h(&format!("{panel}?{}", php::http_build_query(&f)))
}

/// An invitation or reset code, shown once.
pub struct CodeBox {
    pub title: String,
    pub code: String,
    pub ttl: i64,
    pub how: &'static str,
}

/// What the signed-in page shows (admin-panel.php:311-378).
pub struct Dashboard<'a> {
    pub panel: &'a str,
    pub self_url: &'a str,
    pub csrf: &'a str,
    pub q: &'a str,
    pub flash: Option<&'a str>,
    pub code_box: Option<&'a CodeBox>,
    pub totals: &'a Totals,
    pub signup_open: bool,
    pub total: i64,
    pub page: i64,
    pub pages: i64,
    pub rows: &'a [Listed],
    pub now: i64,
}

/// The signed-in page's body (admin-panel.php:321-378).
pub fn dashboard(d: &Dashboard) -> String {
    let form = |what: &str, extra: &[(&str, String)], label: &str, class: &str| -> String {
        let mut f = vec![("do", what.to_string()), ("csrf", d.csrf.to_string())];
        f.extend(extra.iter().cloned());
        format!(
            "<form class=\"inline\" method=\"post\" action=\"{}\">{}<button type=\"submit\"{}>{}</button></form>",
            h(d.self_url),
            hidden(&f),
            if class.is_empty() {
                String::new()
            } else {
                format!(" class=\"{class}\"")
            },
            h(label)
        )
    };

    let mut html = format!(
        "<div class=\"top\"><div><h1>Submarine sync</h1><div class=\"muted\">Admin panel. Accounts and sizes only; profiles stay encrypted.</div></div>{}</div>",
        form("logout", &[], "Sign out", "")
    );
    if let Some(f) = d.flash {
        html += &format!("<div class=\"flash\">{}</div>", h(f));
    }
    if let Some(c) = d.code_box {
        html += &format!(
            "<div class=\"card\"><h2>{}</h2><p class=\"muted\">Give this code to the person. It works once, for {}. It is shown only now.</p><div class=\"code\">{}</div><p>{}</p></div>",
            h(&c.title),
            h(&life_text(c.ttl)),
            h(&c.code),
            h(c.how)
        );
    }
    let t = d.totals;
    html += &format!(
        "<div class=\"card stats\"><div class=\"stat\"><b>{}</b><span>active accounts</span></div><div class=\"stat\"><b>{}</b><span>not finished</span></div><div class=\"stat\"><b>{}</b><span>suspended</span></div><div class=\"stat\"><b>{}</b><span>personal profiles</span></div><div class=\"stat\"><b>{}</b><span>shared profiles</span></div><div class=\"stat\"><b>{}</b><span>stored, {} records</span></div></div>",
        php::number_format(t.active),
        php::number_format(t.pending),
        php::number_format(t.banned),
        php::number_format(t.profiles),
        php::number_format(t.shares),
        h(&bytes_text(t.bytes)),
        php::number_format(t.records)
    );
    html += &format!(
        "<div class=\"card\"><h2>Invite someone</h2><form method=\"post\" action=\"{}\" class=\"row\">{}<input type=\"email\" name=\"email\" placeholder=\"email address\" required maxlength=\"191\"><button class=\"primary\" type=\"submit\">Make an invitation code</button></form><p class=\"muted\">Sign-up on this server: {}</p></div>",
        h(d.self_url),
        hidden(&[("do", "invite".to_string()), ("csrf", d.csrf.to_string())]),
        if d.signup_open {
            "open to anyone (code by mail)."
        } else {
            "by invitation only."
        }
    );
    html += &format!(
        "<div class=\"card\"><div class=\"top\"><h2>Accounts ({})</h2><form method=\"get\" action=\"{}\" class=\"row\"><input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"search email\"><button type=\"submit\">Search</button></form></div><div class=\"wrap\"><table><tr><th>Email</th><th>Status</th><th>Created</th><th>Last seen</th><th>Profiles</th><th>Storage</th><th>Actions</th></tr>",
        php::number_format(d.total),
        h(d.panel),
        h(d.q)
    );
    for u in d.rows {
        let status = match u.status.as_str() {
            "banned" => "suspended",
            "pending" => "not finished",
            _ => "active",
        };
        let seen = u.last_seen.unwrap_or(0).max(u.last_login.unwrap_or(0));
        let uid = [("uid", u.id.to_string())];
        let mut acts = String::new();
        if u.status == "active" {
            acts += &form("reset", &uid, "Reset code", "");
            acts += &form("signout", &uid, "Sign out everywhere", "");
        }
        acts += &(if u.status == "banned" {
            form("unsuspend", &uid, "Unsuspend", "")
        } else {
            form("suspend", &uid, "Suspend", "")
        });
        acts += &format!(
            "<form class=\"inline row\" method=\"post\" action=\"{}\">{}<input type=\"text\" name=\"confirm\" placeholder=\"type the email to delete\" autocomplete=\"off\" size=\"22\"><button class=\"danger\" type=\"submit\">Delete</button></form>",
            h(d.self_url),
            hidden(&[
                ("do", "delete".to_string()),
                ("csrf", d.csrf.to_string()),
                ("uid", u.id.to_string())
            ])
        );
        html += &format!(
            "<tr><td>{}</td><td><span class=\"pill {}\">{}</span></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"actions\">{}</td></tr>",
            h(&u.email),
            h(&u.status),
            h(status),
            h(&u.created.chars().take(10).collect::<String>()),
            when_text((seen != 0).then_some(seen), d.now),
            u.profiles,
            h(&bytes_text(u.bytes)),
            acts
        );
    }
    if d.rows.is_empty() {
        html += &format!(
            "<tr><td colspan=\"7\" class=\"muted\">No accounts{}</td></tr>",
            if d.q.is_empty() { " yet." } else { " match." }
        );
    }
    html += "</table></div>";
    if d.pages > 1 {
        html += "<div class=\"pager\">";
        if d.page > 1 {
            html += &format!(
                "<a href=\"{}\">Newer</a>",
                page_link(d.panel, d.q, d.page - 1)
            );
        }
        html += &format!(
            "<span class=\"muted\">Page {} of {}</span>",
            d.page, d.pages
        );
        if d.page < d.pages {
            html += &format!(
                "<a href=\"{}\">Older</a>",
                page_link(d.panel, d.q, d.page + 1)
            );
        }
        html += "</div>";
    }
    html += "</div>";
    html
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    const NONCE: &str = "bm9uY2Uw/+==";

    #[test]
    fn the_css_is_phps() {
        // sha256 of PHP admin-panel.php lines 91-110 joined by "\n", without the last newline.
        assert_eq!(
            hex::encode(Sha256::digest(CSS.as_bytes())),
            "5812af550b016dbea1cb788d5583d3f3fa56fa3d110b87a1bf69fcb7d71a05bf"
        );
    }

    #[test]
    fn the_sign_in_page_is_phps() {
        assert_eq!(
            admin_page(
                "Submarine sync: admin",
                &login("/sub/manage", Some("Wrong password.")),
                NONCE
            ),
            include_str!("testdata/login.html")
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn listed(
        id: i64,
        email: &str,
        status: &str,
        created: &str,
        last_login: Option<i64>,
        last_seen: Option<i64>,
        profiles: i64,
        bytes: i64,
    ) -> Listed {
        Listed {
            id,
            email: email.into(),
            status: status.into(),
            created: created.into(),
            last_login,
            last_seen,
            profiles,
            bytes,
        }
    }

    #[test]
    fn the_dashboard_is_phps() {
        let rows = [
            listed(
                7,
                "x'\"><img src=x onerror=alert(1)>@evil.test",
                "active",
                "2026-12-01 10:11:12",
                Some(999990000),
                Some(999999950),
                2,
                1000,
            ),
            listed(
                6,
                "p@stage.test",
                "pending",
                "2026-11-30 00:00:00",
                None,
                None,
                0,
                0,
            ),
            listed(
                5,
                "b@stage.test",
                "banned",
                "2026-01-02 03:04:05",
                Some(990000000),
                None,
                1,
                2097152,
            ),
        ];
        let totals = Totals {
            active: 1234,
            pending: 5,
            banned: 0,
            profiles: 1,
            shares: 1000,
            records: 1234567,
            bytes: 1536,
        };
        let code = CodeBox {
            title: "Invitation for bob@stage.test".into(),
            code: "ab".repeat(24),
            ttl: 604800,
            how: INVITE_HOW,
        };
        let csrf = "c".repeat(64);
        let self_url = self_url("/sub/manage", "0", 2);
        let d = Dashboard {
            panel: "/sub/manage",
            self_url: &self_url,
            csrf: &csrf,
            q: "0",
            flash: Some("Deleted <b>x'y\"@z.test</b> & everything it held."),
            code_box: Some(&code),
            totals: &totals,
            signup_open: false,
            total: 120,
            page: 2,
            pages: 3,
            rows: &rows,
            now: 1000000000,
        };
        assert_eq!(
            admin_page("Submarine sync: admin", &dashboard(&d), NONCE),
            include_str!("testdata/dashboard.html")
        );

        let totals = Totals {
            active: 0,
            pending: 0,
            banned: 0,
            profiles: 0,
            shares: 0,
            records: 0,
            bytes: 0,
        };
        let self_url = self_url_of("zz", 1);
        let d = Dashboard {
            panel: "/sub/manage",
            self_url: &self_url,
            csrf: &csrf,
            q: "zz",
            flash: None,
            code_box: None,
            totals: &totals,
            signup_open: true,
            total: 0,
            page: 1,
            pages: 1,
            rows: &[],
            now: 1000000000,
        };
        assert_eq!(
            admin_page("Submarine sync: admin", &dashboard(&d), NONCE),
            include_str!("testdata/dashboard-empty.html")
        );
    }

    fn self_url_of(q: &str, page: i64) -> String {
        self_url("/sub/manage", q, page)
    }

    #[test]
    fn helpers_like_php() {
        assert_eq!(h("a&b<c>\"d'e"), "a&amp;b&lt;c&gt;&quot;d&#039;e");
        let bytes: Vec<String> = [0, 1023, 1024, 1536, 2048, 1048575, 1048576, 5347737]
            .into_iter()
            .map(bytes_text)
            .collect();
        assert_eq!(
            bytes,
            [
                "0 B", "1023 B", "1 KB", "1.5 KB", "2 KB", "1024 KB", "1 MB", "5.1 MB"
            ]
        );
        let now = 1000000;
        assert_eq!(when_text(None, now), "<span class=\"muted\">-</span>");
        assert_eq!(when_text(Some(0), now), "<span class=\"muted\">-</span>");
        assert_eq!(
            when_text(Some(now - 119), now),
            "<span title=\"1970-01-12 13:44 UTC\">just now</span>"
        );
        assert_eq!(
            when_text(Some(now - 7199), now),
            "<span title=\"1970-01-12 11:46 UTC\">119 min ago</span>"
        );
        assert_eq!(
            when_text(Some(now - 172799), now),
            "<span title=\"1970-01-10 13:46 UTC\">47 h ago</span>"
        );
        assert_eq!(
            when_text(Some(now - 172800), now),
            "<span title=\"1970-01-10 13:46 UTC\">1970-01-10</span>"
        );
        assert_eq!(life_text(86400), "1 day");
        assert_eq!(life_text(604800), "7 days");
        assert_eq!(life_text(108000), "30 hours");
        assert_eq!(life_text(5400), "1 hours");
    }

    #[test]
    fn self_and_page_links_like_php() {
        assert_eq!(self_url("/manage", "", 1), "/manage");
        // array_filter drops '0', but the '?' was already decided on $q !== ''.
        assert_eq!(self_url("/manage", "0", 1), "/manage?");
        assert_eq!(self_url("/manage", "0", 2), "/manage?page=2");
        assert_eq!(self_url("/manage", "", 2), "/manage?page=2");
        assert_eq!(
            self_url("/manage", "a b*~", 3),
            "/manage?q=a+b%2A%7E&page=3"
        );
        assert_eq!(page_link("/manage", "0", 1), "/manage?page=1");
        assert_eq!(page_link("/m", "a&b", 2), "/m?q=a%26b&amp;page=2");
    }

    #[test]
    fn the_https_page_names_the_rust_command() {
        assert!(HTTPS_NEEDED.contains("<h1>HTTPS needed</h1>"));
        assert!(HTTPS_NEEDED.contains("<code>submarine-sync-server admin</code>"));
        assert!(!HTTPS_NEEDED.contains("php"));
        assert_eq!(
            TOO_MANY_TRIES,
            "Too many failed tries. Wait a while, or use submarine-sync-server admin on the server."
        );
    }

    #[test]
    fn nonces_are_16_random_bytes_in_base64() {
        let (a, b) = (nonce(), nonce());
        assert_eq!(a.len(), 24);
        assert_ne!(a, b);
    }
}
