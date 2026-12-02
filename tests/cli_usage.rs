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
