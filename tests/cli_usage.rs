use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_submarine-sync-server"))
}

#[test]
fn no_command_prints_usage_and_exits_2() {
    let out = bin().output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("Usage: submarine-sync-server <serve|migrate|cron|admin>"),
        "{text}"
    );
}

#[test]
fn unknown_command_exits_2() {
    let out = bin().arg("bogus").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Unknown command: bogus"));
}

#[test]
fn cron_loop_ends_on_sigterm_between_passes() {
    // No token pepper: the pass reports the settings problem and the loop waits for the next hour.
    let mut child = bin()
        .args(["cron", "--loop"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("SUBMARINE_CONFIG_FILE", "/nonexistent/config.toml")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if std::time::Instant::now() >= deadline {
            // Do not leave the child loop running after a failed check.
            let _ = child.kill();
            panic!("still running 5 s after SIGTERM");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0), "{status:?}");
}
