//! config-test.php's first half (phase 1 ported the rest): every setting the README's table
//! lists reaches the settings, docker-compose.yml passes it to the app, and deploy/kubernetes
//! has it too. And the version is the same in Cargo.toml, the compose file, the kustomization
//! and every image reference in the docs and deploy files.

use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use submarine_sync_server::config;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The names in the README's settings table ("`SUBMARINE_SMTP_HOST`, `_PORT`").
fn readme_names() -> Vec<String> {
    let tick = Regex::new("`([A-Z_]+)`").unwrap();
    let last = Regex::new("_[A-Z]+$").unwrap();
    let mut names: Vec<String> = Vec::new();
    for line in read("README.md").lines() {
        if !line.starts_with("| `SUBMARINE_") {
            continue;
        }
        let cell = line.split('|').nth(1).unwrap();
        let found: Vec<&str> = tick
            .captures_iter(cell)
            .map(|c| c.get(1).unwrap().as_str())
            .collect();
        let first = found[0];
        for n in found.iter() {
            let name = if n.starts_with("SUBMARINE_") {
                n.to_string()
            } else {
                format!("{}{n}", last.replace(first, ""))
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// A value for each, where it must land, and what it must be there.
fn cases() -> Vec<(&'static str, String, Vec<&'static str>, Value)> {
    let pepper = "ab".repeat(20);
    vec![
        (
            "SUBMARINE_DB_HOST",
            "db.example".into(),
            vec!["db", "host"],
            json!("db.example"),
        ),
        (
            "SUBMARINE_DB_PORT",
            "3307".into(),
            vec!["db", "port"],
            json!(3307),
        ),
        (
            "SUBMARINE_DB_NAME",
            "n1".into(),
            vec!["db", "name"],
            json!("n1"),
        ),
        (
            "SUBMARINE_DB_USER",
            "u1".into(),
            vec!["db", "user"],
            json!("u1"),
        ),
        (
            "SUBMARINE_DB_PASSWORD",
            "p1".into(),
            vec!["db", "password"],
            json!("p1"),
        ),
        (
            "SUBMARINE_TOKEN_PEPPER",
            pepper.clone(),
            vec!["security", "token_pepper"],
            json!(pepper),
        ),
        (
            "SUBMARINE_SIGNUP",
            "open".into(),
            vec!["signup"],
            json!("open"),
        ),
        (
            "SUBMARINE_MAX_ACCOUNTS",
            "12".into(),
            vec!["max_accounts"],
            json!(12),
        ),
        (
            "SUBMARINE_BASE_PATH",
            "/sub/".into(),
            vec!["base_path"],
            json!("/sub"),
        ),
        (
            "SUBMARINE_TRUSTED_PROXIES",
            "10.0.0.1, caddy".into(),
            vec!["security", "trusted_proxies"],
            json!(["10.0.0.1", "caddy"]),
        ),
        (
            "SUBMARINE_CLIENT_IP_HEADER",
            "X-Real-IP".into(),
            vec!["security", "client_ip_header"],
            json!("X-Real-IP"),
        ),
        (
            "SUBMARINE_KEYS_NEED_PASSWORD",
            "1".into(),
            vec!["security", "keys_need_password"],
            json!(true),
        ),
        (
            "SUBMARINE_MAIL_TRANSPORT",
            "smtp".into(),
            vec!["mail", "transport"],
            json!("smtp"),
        ),
        (
            "SUBMARINE_MAIL_FROM",
            "a@b.example".into(),
            vec!["mail", "from_address"],
            json!("a@b.example"),
        ),
        (
            "SUBMARINE_MAIL_FROM_NAME",
            "Name\r\nX: y".into(),
            vec!["mail", "from_name"],
            json!("NameX: y"),
        ),
        (
            "SUBMARINE_SMTP_HOST",
            "smtp.example".into(),
            vec!["mail", "smtp_host"],
            json!("smtp.example"),
        ),
        (
            "SUBMARINE_SMTP_PORT",
            "465".into(),
            vec!["mail", "smtp_port"],
            json!(465),
        ),
        (
            "SUBMARINE_SMTP_SECURITY",
            "TLS".into(),
            vec!["mail", "smtp_security"],
            json!("tls"),
        ),
        (
            "SUBMARINE_SMTP_USER",
            "user".into(),
            vec!["mail", "smtp_user"],
            json!("user"),
        ),
        (
            "SUBMARINE_SMTP_PASSWORD",
            "secret".into(),
            vec!["mail", "smtp_password"],
            json!("secret"),
        ),
        (
            "SUBMARINE_SMTP_VERIFY_PEER",
            "false".into(),
            vec!["mail", "smtp_verify_peer"],
            json!(false),
        ),
        (
            "SUBMARINE_MAIL_PER_HOUR",
            "55".into(),
            vec!["mail", "per_hour"],
            json!(55),
        ),
        (
            "SUBMARINE_ADMIN_PASSWORD_HASH",
            "$2y$10$abc".into(),
            vec!["admin", "password_hash"],
            json!("$2y$10$abc"),
        ),
        (
            "SUBMARINE_ADMIN_PATH",
            "/manage/".into(),
            vec!["admin", "path"],
            json!("/manage"),
        ),
        (
            "SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL",
            "yes".into(),
            vec!["admin", "allow_http_local"],
            json!(true),
        ),
        (
            "SUBMARINE_QUOTA_MB",
            "7".into(),
            vec!["quota", "bytes"],
            json!(7 * 1024 * 1024),
        ),
        (
            "SUBMARINE_QUOTA_RECORDS",
            "300".into(),
            vec!["quota", "records"],
            json!(300),
        ),
        (
            "SUBMARINE_QUOTA_PROFILES",
            "9".into(),
            vec!["quota", "profiles"],
            json!(9),
        ),
        (
            "SUBMARINE_QUOTA_SHARES",
            "4".into(),
            vec!["quota", "shares"],
            json!(4),
        ),
        (
            "SUBMARINE_TOKEN_TTL_DAYS",
            "30".into(),
            vec!["token_ttl_seconds"],
            json!(30 * 86400),
        ),
        (
            "SUBMARINE_LOGIN_FLOOR_MS",
            "1500".into(),
            vec!["limits", "login_fail_floor_ms"],
            json!(1500),
        ),
    ]
}

#[test]
fn every_readme_setting_reaches_the_config_compose_and_kubernetes() {
    let names = readme_names();
    assert!(names.len() > 20, "the README lists settings: {names:?}");
    let compose = read("docker-compose.yml");
    let k8s = format!(
        "{}\n{}",
        read("deploy/kubernetes/base/config.yaml"),
        read("deploy/kubernetes/secret.example.yaml")
    );
    let cases = cases();
    let mut fails = Vec::new();
    for name in &names {
        let Some((_, value, path, want)) = cases.iter().find(|c| c.0 == name) else {
            fails.push(format!("{name} has a case in this test"));
            continue;
        };
        let env: config::Env = [(name.clone(), value.clone())].into_iter().collect();
        let all = config::load_value(&env, None).unwrap();
        let got = path.iter().fold(&all, |v, k| &v[*k]);
        if got != want {
            fails.push(format!(
                "{name} reaches {}: got {got}, expected {want}",
                path.join(".")
            ));
        }
        let key = Regex::new(&format!(r"(?m)^\s+{name}:")).unwrap();
        if !key.is_match(&compose) {
            fails.push(format!("{name} is passed by docker-compose.yml"));
        }
        if !key.is_match(&k8s) {
            fails.push(format!(
                "{name} is in deploy/kubernetes (config.yaml or secret.example.yaml)"
            ));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn env_example_mentions_the_main_settings() {
    let env = read(".env.example");
    for n in [
        "SUBMARINE_DB_PASSWORD",
        "SUBMARINE_TOKEN_PEPPER",
        "SUBMARINE_SIGNUP",
        "SUBMARINE_ADMIN_ALLOW_HTTP_LOCAL",
        "SUBMARINE_KEYS_NEED_PASSWORD",
    ] {
        assert!(env.contains(&format!("{n}=")), ".env.example mentions {n}");
    }
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files_under(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn the_version_is_the_same_everywhere() {
    let version = Regex::new(r#"(?m)^version = "([0-9.]+)"$"#)
        .unwrap()
        .captures(&read("Cargo.toml"))
        .unwrap()[1]
        .to_string();
    let image =
        Regex::new(r"ghcr\.io/lxtsuddy/submarine-sync-server-rs:([0-9][0-9A-Za-z.-]*)").unwrap();
    let compose = read("docker-compose.yml");
    assert_eq!(
        image.captures_iter(&compose).count(),
        2,
        "app and cron name the image"
    );
    let tag = Regex::new(r#"newTag: "([^"]+)""#)
        .unwrap()
        .captures(&read("deploy/kubernetes/base/kustomization.yaml"))
        .unwrap()[1]
        .to_string();
    assert_eq!(tag, version, "kustomization newTag");
    let mut files = vec![root().join("README.md"), root().join("docker-compose.yml")];
    files_under(&root().join("deploy"), &mut files);
    if root().join("docs/RELEASING.md").exists() {
        files.push(root().join("docs/RELEASING.md"));
    }
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        for c in image.captures_iter(&text) {
            assert_eq!(&c[1], version, "{}: {}", f.display(), &c[0]);
        }
    }
}
