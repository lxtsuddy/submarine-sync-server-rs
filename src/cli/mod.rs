//! The command line: `submarine-sync-server <serve|migrate|cron|admin> [arguments]`.
//! Each subcommand parses its own arguments the way its PHP script does.

pub mod admin;
pub mod cron;
pub mod migrate;
pub mod serve;

const USAGE: &str = "Usage: submarine-sync-server <serve|migrate|cron|admin> [arguments]

  serve                  Run the HTTP server.
  migrate [--wait=N]     Make or bring up to date the database tables.
  cron [--loop]          Clean up once (or every hour, with --loop).
  admin <command> ...    Accounts and checks; run 'admin help' for the list.
";

pub fn main(args: Vec<String>) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        print!("{USAGE}");
        return 2;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match cmd.as_str() {
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            0
        }
        "migrate" => rt.block_on(migrate::run(rest)),
        "admin" => rt.block_on(admin::run(rest)),
        "cron" => rt.block_on(cron::run(rest)),
        "serve" => rt.block_on(serve::run(rest)),
        _ => {
            eprint!("Unknown command: {cmd}\n\n{USAGE}");
            2
        }
    }
}
