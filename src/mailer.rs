//! The account emails (verification, password reset, sign-in code, sharing-key
//! notice), sent over SMTP (Mailer.php).
//!
//! SMTP security (`mail.smtp_security`):
//!   `starttls`: plain connection, then STARTTLS. If the server doesn't offer
//!               it, nothing is sent.
//!   `tls`:      TLS from the first byte (usually port 465).
//!   `none`:     no encryption.
//! A user name is optional; without one the server is not asked to sign in.

use crate::audit::{self, Mode};
use crate::config::Config;
use crate::{php, util};
use regex::Regex;
use regex::bytes::Regex as BytesRegex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sqlx::mysql::MySqlPool;
use std::io;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const IO_TIMEOUT: Duration = Duration::from_secs(10);

pub fn enabled(cfg: &Config) -> bool {
    cfg.mail.transport != "off"
}

pub fn duration(seconds: i64) -> String {
    if seconds % 86400 == 0 {
        let d = seconds / 86400;
        return if d == 1 {
            "24 hours".to_string()
        } else {
            format!("{d} days")
        };
    }
    if seconds % 3600 == 0 {
        let h = seconds / 3600;
        return if h == 1 {
            "1 hour".to_string()
        } else {
            format!("{h} hours")
        };
    }
    format!("{} minutes", std::cmp::max(1, seconds / 60))
}

pub async fn send_verify(pool: &MySqlPool, cfg: &Config, to: &str, token: &str, ip: &str) -> bool {
    let ttl = duration(cfg.limits.verify_token_ttl);
    let lines = vec![
        "Hi,".to_string(),
        String::new(),
        "Use this code to verify your Submarine sync account:".to_string(),
        String::new(),
        format!("    {token}"),
        String::new(),
        "Paste it into the app, where it asks for the verify token.".to_string(),
        String::new(),
        format!(
            "The code works once and expires in {ttl}. If you didn't sign up, ignore this email."
        ),
    ];
    send(pool, cfg, to, "Your Submarine verification code", lines, ip).await
}

pub async fn send_reset(pool: &MySqlPool, cfg: &Config, to: &str, token: &str, ip: &str) -> bool {
    let ttl = duration(cfg.limits.reset_token_ttl);
    let lines = vec![
        "Hi,".to_string(),
        String::new(),
        "Someone, hopefully you, asked to reset the password of your Submarine sync".to_string(),
        "account. Use this code in the app to set a new password:".to_string(),
        String::new(),
        format!("    {token}"),
        String::new(),
        format!("The code works once and expires in {ttl}. If you didn't ask for it, ignore this"),
        "email: your account stays as it was.".to_string(),
        String::new(),
        "A new password signs every device out. Your profiles stay encrypted with their"
            .to_string(),
        "own passwords; this one only opens the sync account.".to_string(),
    ];
    send(
        pool,
        cfg,
        to,
        "Reset your Submarine sync password",
        lines,
        ip,
    )
    .await
}

pub async fn send_login_link(
    pool: &MySqlPool,
    cfg: &Config,
    to: &str,
    token: &str,
    ip: &str,
) -> bool {
    let ttl = duration(cfg.limits.login_token_ttl);
    let lines = vec![
        "Hi,".to_string(),
        String::new(),
        "Use this code to sign in to Submarine sync on your device:".to_string(),
        String::new(),
        format!("    {token}"),
        String::new(),
        format!(
            "The code works once and expires in {ttl}. If you didn't ask for it, ignore this email."
        ),
    ];
    send(pool, cfg, to, "Your Submarine sign-in code", lines, ip).await
}

/// Told to the account when its sharing key is set up for the first time.
pub async fn send_key_notice(pool: &MySqlPool, cfg: &Config, to: &str, ip: &str) -> bool {
    static IP_JUNK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^0-9A-Fa-f:.]").unwrap());
    let clean_ip = IP_JUNK.replace_all(ip, "");
    let lines = vec![
        "Hi,".to_string(),
        String::new(),
        "A sharing key was just set up for your Submarine sync account, from the".to_string(),
        format!(
            "address {clean_ip} at {} UTC.",
            chrono::Utc::now().format("%Y-%m-%d %H:%M")
        ),
        "Profiles that others share with you are sealed to this key.".to_string(),
        String::new(),
        "If that was you (choosing a sharing passphrase in the app), there's nothing to do."
            .to_string(),
        "If it wasn't, someone else is signed in to your account: set a new password".to_string(),
        "(\"Forgot password?\" in the app), which signs every device out, and tell the".to_string(),
        "server's admin.".to_string(),
    ];
    send(
        pool,
        cfg,
        to,
        "A sharing key was set up for your Submarine sync account",
        lines,
        ip,
    )
    .await
}

async fn send(
    pool: &MySqlPool,
    cfg: &Config,
    to: &str,
    subject: &str,
    mut lines: Vec<String>,
    ip: &str,
) -> bool {
    if !enabled(cfg) {
        // Neither the address nor the code is logged: whoever reads the log could use it.
        eprintln!("[submarine] mail is off: nothing sent");
        return false;
    }
    if !util::filter_validate_email(to) {
        let _ = audit::log(
            pool,
            Mode::Web,
            None,
            Some(to),
            ip,
            "mail_failed",
            false,
            Some("invalid_recipient"),
        )
        .await;
        return false;
    }
    lines.push(String::new());
    let name = if cfg.mail.from_name.is_empty() {
        "Submarine sync"
    } else {
        cfg.mail.from_name.as_str()
    };
    lines.push(format!("\u{2014} {name}"));
    let body = lines.join("\r\n");
    match smtp_send(cfg, to, subject, &body).await {
        Ok(()) => true,
        Err(e) => {
            eprintln!("[submarine] mail not sent: {e}");
            let _ = audit::log(
                pool,
                Mode::Web,
                None,
                Some(to),
                ip,
                "mail_failed",
                false,
                Some(&php::mb_substr(&e, 200)),
            )
            .await;
            false
        }
    }
}

fn message_domain(cfg: &Config) -> String {
    let from = &cfg.mail.from_address;
    match from.rfind('@') {
        Some(at) => from[at + 1..].to_string(),
        None => "localhost".to_string(),
    }
}

fn strip_crlf_nul(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect()
}

fn encoded_subject(s: &str) -> String {
    use base64::Engine;
    let s = strip_crlf_nul(s);
    if !s.is_ascii() {
        format!(
            "=?UTF-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
        )
    } else {
        s
    }
}

fn encoded_display(s: &str) -> String {
    use base64::Engine;
    let s = strip_crlf_nul(s);
    if !s.is_ascii() {
        return format!(
            "=?UTF-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
        );
    }
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The headers (To and Subject first), a blank line and the body, before dot-stuffing.
pub fn message(
    cfg: &Config,
    to: &str,
    subject: &str,
    body: &str,
    date: &str,
    message_id: &str,
) -> String {
    let h = [
        format!("To: <{to}>"),
        format!("Subject: {}", encoded_subject(subject)),
        format!(
            "From: {} <{}>",
            encoded_display(&cfg.mail.from_name),
            cfg.mail.from_address
        ),
        format!("Date: {date}"),
        format!("Message-ID: <{message_id}>"),
        "MIME-Version: 1.0".to_string(),
        "Content-Type: text/plain; charset=UTF-8".to_string(),
        "Content-Transfer-Encoding: 8bit".to_string(),
        "Auto-Submitted: auto-generated".to_string(),
    ];
    format!("{}\r\n\r\n{body}", h.join("\r\n"))
}

fn hello_name(cfg: &Config) -> String {
    static HOST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9.-]+\.[A-Za-z0-9-]+$").unwrap());
    if let Ok(h) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let h = php::trim(&h);
        if HOST.is_match(h) {
            return h.to_string();
        }
    }
    message_domain(cfg)
}

// --- TLS ---------------------------------------------------------------

/// With `smtp_verify_peer = false`: every certificate is accepted; only the
/// handshake signatures are checked.
#[derive(Debug)]
struct AcceptAny(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

fn connector(verify_peer: bool) -> Result<TlsConnector, rustls::Error> {
    let provider: Arc<CryptoProvider> = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?;
    let config = if verify_peer {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        builder.with_root_certificates(roots).with_no_client_auth()
    } else {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny(
                provider.signature_verification_algorithms,
            )))
            .with_no_client_auth()
    };
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn tls_handshake(
    tcp: TcpStream,
    host: &str,
    verify_peer: bool,
) -> Result<TlsStream<TcpStream>, String> {
    let connector = connector(verify_peer).map_err(|e| e.to_string())?;
    let name = ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    match timeout(IO_TIMEOUT, connector.connect(name, tcp)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("timed out".to_string()),
    }
}

// --- the connection ----------------------------------------------------

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Stream {
    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf).await,
            Stream::Tls(s) => s.read(buf).await,
        }
    }

    async fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Stream::Plain(s) => {
                s.write_all(data).await?;
                s.flush().await
            }
            Stream::Tls(s) => {
                s.write_all(data).await?;
                s.flush().await
            }
        }
    }
}

struct Conn {
    stream: Stream,
    buf: Vec<u8>,
}

impl Conn {
    /// fgets($sock, 2048): up to 2047 bytes, or through the first "\n".
    /// None when nothing could be read (closed, timed out, error).
    async fn read_line(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(p) = self.buf.iter().position(|&b| b == b'\n') {
                let n = (p + 1).min(2047);
                return Some(self.buf.drain(..n).collect());
            }
            if self.buf.len() >= 2047 {
                return Some(self.buf.drain(..2047).collect());
            }
            let mut tmp = [0u8; 4096];
            match timeout(IO_TIMEOUT, self.stream.read(&mut tmp)).await {
                Ok(Ok(n)) if n > 0 => self.buf.extend_from_slice(&tmp[..n]),
                _ => {
                    return if self.buf.is_empty() {
                        None
                    } else {
                        Some(std::mem::take(&mut self.buf))
                    };
                }
            }
        }
    }

    async fn expect(&mut self, expected: &[i64]) -> Result<Vec<u8>, String> {
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let Some(line) = self.read_line().await else {
                return Err("the mail server did not answer in time".to_string());
            };
            buf.extend_from_slice(&line);
            if line.len() < 4 {
                return Err("the mail server sent an answer that could not be read".to_string());
            }
            // "250-..." goes on; "250 ...", and a last line with no text
            // ("250" alone, RFC 5321 4.2), end the answer.
            if line[3] != b'-' {
                break;
            }
            if buf.len() > 65536 {
                return Err("the mail server sent too long an answer".to_string());
            }
        }
        let code = php::int_from_str(&String::from_utf8_lossy(&buf[..3]));
        if !expected.contains(&code) {
            let text = String::from_utf8_lossy(&buf);
            return Err(format!(
                "the mail server said: {}",
                php::trim(&php::mb_substr(&text, 300))
            ));
        }
        Ok(buf)
    }

    async fn write(&mut self, line: &str) -> Result<(), String> {
        let mut data = Vec::with_capacity(line.len() + 2);
        data.extend_from_slice(line.as_bytes());
        data.extend_from_slice(b"\r\n");
        match timeout(IO_TIMEOUT, self.stream.write_all(&data)).await {
            Ok(Ok(())) => Ok(()),
            _ => Err("could not write to the mail server".to_string()),
        }
    }

    /// STARTTLS upgrade. Bytes the server sent after its 220 would be read as
    /// part of the encrypted session; refuse them.
    async fn upgrade(self, host: &str, verify_peer: bool) -> Result<Conn, String> {
        const FAILED: &str = "the TLS handshake with the mail server failed";
        let Stream::Plain(tcp) = self.stream else {
            return Err(FAILED.to_string());
        };
        if !self.buf.is_empty() {
            return Err(FAILED.to_string());
        }
        let tls = tls_handshake(tcp, host, verify_peer)
            .await
            .map_err(|_| FAILED.to_string())?;
        Ok(Conn {
            stream: Stream::Tls(Box::new(tls)),
            buf: Vec::new(),
        })
    }
}

static STARTTLS_RE: LazyLock<BytesRegex> =
    LazyLock::new(|| BytesRegex::new(r"(?mi-u)^250[ -]STARTTLS\b").unwrap());
static AUTH_PLAIN_RE: LazyLock<BytesRegex> =
    LazyLock::new(|| BytesRegex::new(r"(?mi-u)^250[ -]AUTH\b[^\r\n]*\bPLAIN\b").unwrap());
static LEADING_DOT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\.").unwrap());

pub async fn smtp_send(cfg: &Config, to: &str, subject: &str, body: &str) -> Result<(), String> {
    use base64::Engine;
    let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
    let m = &cfg.mail;
    let host = m.smtp_host.as_str();
    let port = m.smtp_port;
    let security = m.smtp_security.as_str();
    let verify = m.smtp_verify_peer;

    let connect_err = |e: String| format!("could not connect to {host}:{port} ({e})");
    let tcp = match timeout(IO_TIMEOUT, TcpStream::connect((host, port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(connect_err(e.to_string())),
        Err(_) => return Err(connect_err("connection timed out".to_string())),
    };
    let stream = if security == "tls" {
        Stream::Tls(Box::new(
            tls_handshake(tcp, host, verify)
                .await
                .map_err(connect_err)?,
        ))
    } else {
        Stream::Plain(tcp)
    };
    let mut c = Conn {
        stream,
        buf: Vec::new(),
    };

    c.expect(&[220]).await?;
    let name = hello_name(cfg);
    c.write(&format!("EHLO {name}")).await?;
    let mut ehlo = c.expect(&[250]).await?;
    if security == "starttls" {
        if !STARTTLS_RE.is_match(&ehlo) {
            return Err("the mail server does not offer STARTTLS; nothing was sent (set the security to tls or none if that is right)".to_string());
        }
        c.write("STARTTLS").await?;
        c.expect(&[220]).await?;
        c = c.upgrade(host, verify).await?;
        c.write(&format!("EHLO {name}")).await?;
        ehlo = c.expect(&[250]).await?;
    }
    let user = m.smtp_user.as_str();
    if !user.is_empty() {
        let pass = m.smtp_password.as_str();
        if AUTH_PLAIN_RE.is_match(&ehlo) {
            c.write(&format!(
                "AUTH PLAIN {}",
                b64(format!("\0{user}\0{pass}").as_bytes())
            ))
            .await?;
            c.expect(&[235]).await?;
        } else {
            c.write("AUTH LOGIN").await?;
            c.expect(&[334]).await?;
            c.write(&b64(user.as_bytes())).await?;
            c.expect(&[334]).await?;
            c.write(&b64(pass.as_bytes())).await?;
            c.expect(&[235]).await?;
        }
    }
    c.write(&format!("MAIL FROM:<{}>", m.from_address)).await?;
    c.expect(&[250]).await?;
    c.write(&format!("RCPT TO:<{to}>")).await?;
    c.expect(&[250, 251]).await?;
    c.write("DATA").await?;
    c.expect(&[354]).await?;
    let date = chrono::Utc::now()
        .format("%a, %d %b %Y %H:%M:%S +0000")
        .to_string();
    let message_id = format!("{}@{}", util::random_token(12), message_domain(cfg));
    let msg = message(cfg, to, subject, body, &date, &message_id);
    let msg = LEADING_DOT_RE.replace_all(&msg, "..").into_owned(); // RFC 5321 4.5.2
    c.write(&msg).await?;
    c.write(".").await?;
    c.expect(&[250]).await?;
    let _ = timeout(IO_TIMEOUT, c.stream.write_all(b"QUIT\r\n")).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn cfg(port: u16, security: &str, user: &str) -> Config {
        let env: crate::config::Env = [
            ("SUBMARINE_TOKEN_PEPPER", "ab".repeat(20)),
            ("SUBMARINE_MAIL_TRANSPORT", "smtp".into()),
            ("SUBMARINE_MAIL_FROM", "sync@stage.test".into()),
            ("SUBMARINE_MAIL_FROM_NAME", "Test sync".into()),
            ("SUBMARINE_SMTP_HOST", "127.0.0.1".into()),
            ("SUBMARINE_SMTP_PORT", port.to_string()),
            ("SUBMARINE_SMTP_SECURITY", security.into()),
            ("SUBMARINE_SMTP_USER", user.into()),
            ("SUBMARINE_SMTP_PASSWORD", "mail secret 1".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        crate::config::typed(&crate::config::load_value(&env, None).unwrap())
    }

    /// A one-connection SMTP server: `ehlo` is its EHLO answer; `bare` ends
    /// every answer with the code alone. Returns what the client sent.
    async fn fake(ehlo: &'static str, bare: bool) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r);
            let mut seen = Vec::new();
            let say = |s: &str| {
                if bare {
                    let (c, t) = s.split_at(3);
                    format!("{c}-{}\r\n{c}\r\n", t.trim_start())
                } else {
                    format!("{s}\r\n")
                }
            };
            w.write_all(say("220 fake.test ESMTP").as_bytes())
                .await
                .unwrap();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                let l = line.trim_end_matches(['\r', '\n']).to_string();
                seen.push(l.clone());
                if in_data {
                    if l == "." {
                        in_data = false;
                        w.write_all(say("250 queued").as_bytes()).await.unwrap();
                    }
                    continue;
                }
                let up = l.to_ascii_uppercase();
                let ans = if up.starts_with("EHLO") {
                    ehlo.to_string()
                } else if up.starts_with("AUTH PLAIN") {
                    "235 ok".into()
                } else if up == "AUTH LOGIN" {
                    "334 VXNlcm5hbWU6".into()
                } else if up.starts_with("MAIL") || up.starts_with("RCPT") {
                    "250 ok".into()
                } else if up == "DATA" {
                    in_data = true;
                    "354 go".into()
                } else if up == "QUIT" {
                    w.write_all(say("221 bye").as_bytes()).await.ok();
                    break;
                } else if seen
                    .iter()
                    .rev()
                    .nth(1)
                    .is_some_and(|p| p.to_ascii_uppercase() == "AUTH LOGIN")
                {
                    "334 UGFzc3dvcmQ6".into()
                } else {
                    "235 ok".into()
                };
                w.write_all(
                    if ans.contains("\r\n") {
                        format!("{ans}\r\n")
                    } else {
                        say(&ans)
                    }
                    .as_bytes(),
                )
                .await
                .unwrap();
            }
            seen
        });
        (port, h)
    }

    #[tokio::test]
    async fn plain_with_auth_plain() {
        let (port, h) = fake("250-fake.test\r\n250 AUTH PLAIN LOGIN", false).await;
        let c = cfg(port, "none", "mailer");
        smtp_send(
            &c,
            "two@stage.test",
            "Your Submarine verification code",
            "Hi,\r\n.dot line",
        )
        .await
        .unwrap();
        let seen = h.await.unwrap();
        assert!(seen.iter().any(|l| l
            == &format!(
                "AUTH PLAIN {}",
                base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    "\0mailer\0mail secret 1"
                )
            )));
        assert!(seen.contains(&"MAIL FROM:<sync@stage.test>".to_string()));
        assert!(seen.contains(&"RCPT TO:<two@stage.test>".to_string()));
        assert!(seen.contains(&"From: \"Test sync\" <sync@stage.test>".to_string()));
        assert!(seen.contains(&"To: <two@stage.test>".to_string()));
        assert!(seen.contains(&"Subject: Your Submarine verification code".to_string()));
        assert!(seen.contains(&"..dot line".to_string()), "dot-stuffed");
    }

    #[tokio::test]
    async fn auth_login_when_plain_is_not_offered() {
        let (port, h) = fake("250-fake.test\r\n250 AUTH LOGIN", false).await;
        smtp_send(&cfg(port, "none", "mailer"), "a@stage.test", "s", "b")
            .await
            .unwrap();
        assert!(h.await.unwrap().contains(&"AUTH LOGIN".to_string()));
    }

    #[tokio::test]
    async fn no_user_no_auth_and_bare_answers() {
        let (port, h) = fake("250-fake.test\r\n250 AUTH PLAIN", true).await;
        smtp_send(&cfg(port, "none", ""), "a@stage.test", "s", "b")
            .await
            .unwrap();
        assert!(!h.await.unwrap().iter().any(|l| l.starts_with("AUTH")));
    }

    #[tokio::test]
    async fn starttls_required_but_not_offered() {
        let (port, _h) = fake("250-fake.test\r\n250 AUTH PLAIN", false).await;
        let e = smtp_send(&cfg(port, "starttls", "mailer"), "a@stage.test", "s", "b")
            .await
            .unwrap_err();
        assert!(e.contains("does not offer STARTTLS"), "{e}");
    }

    #[test]
    fn durations_and_headers() {
        assert_eq!(duration(86400), "24 hours");
        assert_eq!(duration(7 * 86400), "7 days");
        assert_eq!(duration(3600), "1 hour");
        assert_eq!(duration(900), "15 minutes");
        let mut c = cfg(25, "none", "");
        c.mail.from_name = "Sync Bcc: x".into();
        let m = message(
            &c,
            "a@b.example",
            "Subject é",
            "body",
            "Thu, 01 Jan 2026 00:00:00 +0000",
            "abc@stage.test",
        );
        assert!(m.starts_with("To: <a@b.example>\r\nSubject: =?UTF-8?B?"));
        assert!(m.contains("From: \"Sync Bcc: x\" <sync@stage.test>\r\nDate: Thu, 01 Jan 2026 00:00:00 +0000\r\nMessage-ID: <abc@stage.test>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\nAuto-Submitted: auto-generated\r\n\r\nbody"));
    }
}
