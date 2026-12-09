//! What the engine's program is asked on its command line, beyond running as the engine.
//!
//! `murmello engine <command>` operates the engine itself (`lifecycle`, `autostart`, updating it, the contract it
//! speaks). Any other command is the command line's (`cli/`, on Node): the agents and their conversations, asked of
//! a running engine through its API. This program is the door to both, so one name, `murmello`, does all of it, and
//! the part that operates the engine needs nothing but this program.

use std::ffi::OsString;
use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::lifecycle::{self, Running};
use crate::{autostart, places, runtimes};

const HELP: &str = "\
murmello engine: the Murmello engine on this computer, itself

  murmello engine start                     Starts it in the background; says where it runs when it already does
  murmello engine stop                      Stops it; its agents' sessions and terminals run on, for the next start
  murmello engine restart [--if-running]    Stops it and starts it again, on the release installed now
  murmello engine status [--json]           Whether it runs, its version and contract, its data folder and its log
  murmello engine update [--from <release>] Installs a newer release in its place and restarts a running engine
  murmello engine autostart [on|off]        Whether it starts when you log in
  murmello engine contract [--conversation] The API it speaks, as a document: its routes, or a conversation's frames
  murmello engine run                       Runs it here, in the foreground, until it is told to stop
  murmello engine version

A release is a folder, or an address on the web, that holds release.json, the archives it names and install.sh.
Without --from, update looks where MURMELLO_RELEASES says, else where the installed release came from.

It keeps its data in MURMELLO_ENGINE_DATA, else in data under MURMELLO_HOME, else under ~/.murmello.
Exit codes: 0 done, 1 it didn't happen, 2 the command was wrong, 3 no engine runs (status).";

fn failed(why: &str) -> ExitCode {
    eprintln!("murmello: {why}");
    ExitCode::FAILURE
}

fn wrong(why: &str) -> ExitCode {
    eprintln!("murmello: {why}\nSee murmello engine help.");
    ExitCode::from(2)
}

/// This program's version and the contract it speaks, as `--version` says them.
pub fn version() -> String {
    let (generation, revision) = crate::contract_version();
    format!("murmello {} (contract {generation}.{revision})", crate::VERSION)
}

/// Prints a document whole. A reader that stops early (a pager, `head`) is no failure.
fn document(text: &str) -> ExitCode {
    let _ = std::io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

fn where_it_runs(engine: &Running) -> String {
    match &engine.url {
        Some(url) => format!("process {}, at {url}", engine.pid),
        None => format!("process {}, still starting", engine.pid),
    }
}

fn start(data: &Path) -> ExitCode {
    match lifecycle::start(data) {
        Ok((engine, true)) => {
            println!("Murmello's engine is running: {}.", where_it_runs(&engine));
            ExitCode::SUCCESS
        }
        Ok((engine, false)) => {
            println!("Murmello's engine was running already: {}.", where_it_runs(&engine));
            ExitCode::SUCCESS
        }
        Err(why) => failed(&why),
    }
}

fn stop(data: &Path) -> ExitCode {
    match lifecycle::stop(data) {
        Ok(Some(pid)) => {
            println!("Murmello's engine stopped (process {pid}). What its agents were running runs on.");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("No engine was running.");
            ExitCode::SUCCESS
        }
        Err(why) => failed(&why),
    }
}

fn status(data: &Path, flags: &[&str]) -> ExitCode {
    let said = lifecycle::status(data, autostart::is_on(), flags.contains(&"--remote"));
    let running = said["running"] == true;
    if flags.contains(&"--json") {
        println!("{said}");
    } else {
        let text = |value: &serde_json::Value| value.as_str().unwrap_or("?").to_owned();
        let engine = &said["engine"];
        let runs = if running {
            let at = engine["url"].as_str().map_or("still starting".to_owned(), |url| format!("at {url}"));
            format!("running, process {}, {at}", engine["pid"])
        } else {
            "not running".to_owned()
        };
        let contract = &said["contract"];
        println!(
            "murmello   {}, contract {}.{} ({})",
            crate::VERSION,
            contract["generation"],
            contract["revision"],
            text(&said["program"])
        );
        println!("engine     {runs}");
        // An engine started before an update runs the release it was started from until it is restarted. One that
        // doesn't say its version is from before engines did.
        let runs = engine["version"].as_str();
        if engine["url"].is_string() && runs != Some(crate::VERSION) {
            let runs = runs.map_or("an earlier build".to_owned(), |runs| format!("release {runs}"));
            println!("           it runs {runs}: murmello engine restart moves it to {}", crate::VERSION);
        }
        println!("data       {}", text(&said["data"]));
        println!("log        {}", text(&said["log"]));
        println!("autostart  {}", if said["autostart"] == true { "on: it starts when you log in" } else { "off" });
    }
    if running { ExitCode::SUCCESS } else { ExitCode::from(3) }
}

/// Where releases are, when `update` isn't told: `MURMELLO_RELEASES`, else what the installer wrote down
/// (`<home>/releases`, one line).
fn releases() -> Option<String> {
    let set = std::env::var("MURMELLO_RELEASES").ok();
    let kept = || std::fs::read_to_string(places::home().ok()?.join("releases")).ok();
    set.or_else(kept).map(|address| address.trim().to_owned()).filter(|address| !address.is_empty())
}

/// Installs the release at `address` in place of this one, by the release's own installer (`install.sh` there): the
/// one way a release is put on a computer, the first time and every time after. The installer restarts a running
/// engine onto the new release; hosts and terminals run on through it, as through any restart.
fn update(address: Option<&str>) -> ExitCode {
    let Some(address) = address.map(str::to_owned).or_else(releases) else {
        return wrong("no release is named: give one with --from <folder or address>, or set MURMELLO_RELEASES");
    };
    let on_the_web = address.starts_with("http://") || address.starts_with("https://");
    let fetched = std::env::temp_dir().join(format!("murmello-install-{}.sh", crate::ids::random_hex(6)));
    let installer = if on_the_web {
        let got = std::process::Command::new("curl")
            .args(["-fsSL", "--retry", "2", "--connect-timeout", "10", "-o"])
            .arg(&fetched)
            .arg(format!("{}/install.sh", address.trim_end_matches('/')))
            .status();
        if !got.is_ok_and(|status| status.success()) {
            let _ = std::fs::remove_file(&fetched);
            return failed(&format!("the installer couldn't be fetched from {address}"));
        }
        fetched.clone()
    } else {
        Path::new(&address).join("install.sh")
    };
    if !installer.is_file() {
        return failed(&format!("there is no release at {address}: it has no install.sh"));
    }
    let ran = std::process::Command::new("sh").arg(&installer).arg(&address).status();
    let _ = std::fs::remove_file(&fetched);
    match ran {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => failed(&format!("the installer couldn't be run: {error}")),
    }
}

fn set_autostart(asked: Option<&str>) -> ExitCode {
    match asked {
        None => {
            println!("{}", if autostart::is_on() { "on: the engine starts when you log in" } else { "off" });
            ExitCode::SUCCESS
        }
        Some("on") => match places::command().and_then(|command| autostart::on(&command)) {
            Ok(file) => {
                println!(
                    "The engine starts when you log in, from the next login on ({}). To start it now: murmello engine start",
                    file.display()
                );
                if !cfg!(target_os = "macos") {
                    println!(
                        "For it to start with the computer, before you log in, and to run on after you log out: loginctl enable-linger"
                    );
                }
                ExitCode::SUCCESS
            }
            Err(why) => failed(&why),
        },
        Some("off") => match autostart::off() {
            Ok(was) => {
                println!(
                    "{}",
                    if was {
                        "The engine no longer starts when you log in."
                    } else {
                        "It wasn't set to start at login."
                    }
                );
                ExitCode::SUCCESS
            }
            Err(why) => failed(&why),
        },
        Some(other) => wrong(&format!("autostart takes on or off, not {other}")),
    }
}

/// `murmello engine <command>`.
pub fn engine(arguments: &[OsString]) -> ExitCode {
    let words: Vec<&str> = arguments.iter().filter_map(|word| word.to_str()).collect();
    if words.len() != arguments.len() {
        return wrong("an argument isn't text");
    }
    let Some((&command, rest)) = words.split_first() else {
        println!("{HELP}");
        return ExitCode::from(2);
    };
    let takes = |allowed: &[&str]| rest.iter().find(|word| !allowed.contains(word)).copied();
    let data = match places::data() {
        Ok(data) => data,
        Err(why) => return failed(&why),
    };
    match command {
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        "version" | "--version" => {
            println!("{}", version());
            ExitCode::SUCCESS
        }
        "run" if rest.is_empty() => crate::serve(),
        "start" if rest.is_empty() => start(&data),
        "stop" if rest.is_empty() => stop(&data),
        "restart" => {
            if let Some(extra) = takes(&["--if-running"]) {
                return wrong(&format!("restart doesn't take {extra}"));
            }
            if !rest.is_empty() && lifecycle::running(&data).is_none() {
                println!("No engine is running, so none was restarted.");
                return ExitCode::SUCCESS;
            }
            if let Err(why) = lifecycle::stop(&data) {
                return failed(&why);
            }
            start(&data)
        }
        "status" => match takes(&["--json", "--remote"]) {
            Some(extra) => wrong(&format!("status doesn't take {extra}")),
            None => status(&data, rest),
        },
        "update" => match rest {
            [] => update(None),
            ["--from", address] => update(Some(address)),
            _ => wrong("update takes --from <folder or address>, or nothing"),
        },
        "autostart" if rest.len() <= 1 => set_autostart(rest.first().copied()),
        "contract" => match rest {
            [] => document(crate::CONTRACT),
            ["--conversation"] => document(crate::CONVERSATION_CONTRACT),
            _ => wrong("contract takes --conversation, or nothing"),
        },
        "run" | "start" | "stop" | "autostart" => wrong(&format!("{command} was given too much")),
        other => wrong(&format!("there is no engine command {other}")),
    }
}

/// The Node that runs the command line: `MURMELLO_NODE`, else the first on this process's `PATH`, else the first on
/// the person's own, as their login shell has it (a program started without their profile, over SSH or by the system,
/// has a `PATH` without it).
fn node() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MURMELLO_NODE") {
        return Some(PathBuf::from(path));
    }
    if let Some(found) = std::env::var("PATH").ok().and_then(|path| runtimes::find("node", &path)) {
        return Some(found);
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    runtime.block_on(async { runtimes::find("node", runtimes::person_path().await) })
}

/// Any command that isn't the engine's own: this process becomes the command line (`cli/`), with the same arguments.
pub fn command_line(arguments: &[OsString]) -> ExitCode {
    let script = std::env::var_os("MURMELLO_CLI")
        .map(PathBuf::from)
        .or_else(|| places::shipped("cli/murmello.mjs", "cli/dist/murmello.mjs"));
    let Some(script) = script else {
        return failed(
            "its command line isn't beside this program (cli/murmello.mjs); murmello engine help says what this program does alone",
        );
    };
    let Some(node) = node() else {
        return failed(
            "this command needs Node.js 22 or later, and none is on your PATH; murmello engine … needs none",
        );
    };
    let error = std::process::Command::new(node).arg(script).args(arguments).exec();
    failed(&format!("Node.js couldn't be started: {error}"))
}
