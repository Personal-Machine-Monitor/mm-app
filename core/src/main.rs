mod alerts;
mod api;
mod app;
mod cli;
mod collect;
mod collectors;
mod config;
mod discovery;
mod events;
mod fleetfile;
mod hub;
mod logging;
mod pairing;
mod proto;
mod service;
mod store;
mod transport;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use tokio_util::sync::CancellationToken;

fn usage() -> String {
    format!(
        "usage: mm-core <command> [--config PATH]\n\nservice:\n  run                      run in the foreground (Ctrl-C to stop)\n  install [--role R] [--pair HOST CODE]\n                           install this binary as the service; optionally set the role and pair\n  update                   (from a new binary) replace the installed one and restart\n  uninstall [--purge]      remove the service (--purge: also the program, identity, pairings, config)\n  status                   service state and paths\n  dump                     one collection cycle as JSON\n\nfleet (talk to the running service):\n{}",
        cli::COMMANDS
    )
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    let mut rest = Vec::new();
    let mut config_file = None;
    let mut as_service = false;
    let mut install = service::InstallOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config_file = Some(PathBuf::from(args.next().context("--config needs a path")?))
            }
            // set by the service definitions that `install` writes; not for interactive use
            "--service" => as_service = true,
            "--prune" | "--purge" => rest.push(arg), // for `fleet apply` and `uninstall`
            // `send`'s options, a value each
            "--source" | "--severity" | "--title" if cmd == "send" => {
                let value = args
                    .next()
                    .with_context(|| format!("{arg} needs a value"))?;
                rest.extend([arg, value]);
            }
            "--role" => {
                install.role = Some(
                    args.next()
                        .context("--role needs agent, host or both")?
                        .parse()?,
                )
            }
            "--pair" => {
                let host = args.next().context("--pair needs a host and a code")?;
                let code = args.next().context("--pair needs a host and a code")?;
                install.pair = Some((host, code));
            }
            // `events delete` and `alerts add` options: their own parsers check them
            flag if (cmd == "events" || cmd == "alerts") && flag.starts_with("--") => {
                rest.push(arg)
            }
            flag if flag.starts_with("--") => bail!("unknown option {flag:?}\n\n{}", usage()),
            _ => rest.push(arg),
        }
    }
    let paths = config::Paths::resolve(config_file);

    match (cmd.as_str(), rest.as_slice()) {
        ("run", []) if as_service => service::run_as_service(paths),
        ("run", []) => {
            logging::init_stderr();
            app::run_blocking(&paths, CancellationToken::new())
        }
        ("dump", []) => {
            logging::init_stderr();
            app::dump(&paths)
        }
        ("install", []) => service::install(&install),
        ("update", []) => service::update(),
        ("uninstall", []) => service::uninstall(false),
        ("uninstall", [p]) if p == "--purge" => service::uninstall(true),
        ("status", []) => service::status(&paths),
        ("--version" | "-V", []) => {
            println!("mm-core {}", env!("MM_VERSION"));
            Ok(())
        }
        ("" | "help" | "--help" | "-h", _) => {
            println!("{}", usage());
            Ok(())
        }
        (cmd, args) => cli::run(cmd, args, &paths),
    }
}
