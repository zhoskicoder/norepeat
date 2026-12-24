use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use norepeat::hook::{self, Host};
use norepeat::scan::Report;
use norepeat::start;

const HELP: &str = "\
norepeat: keeps tokens out of Claude Code and Codex chats that nobody needs there

  norepeat scan [DIR] [--top N]   what cost the most in past Claude Code chats, and what would
                                  have been saved (DIR: a folder of session logs; default:
                                  ~/.claude/projects)
  norepeat scan --codex [DIR]     the same for Codex chats (default: ~/.codex/sessions)
  norepeat scan --short           only the main numbers, without any names, to paste somewhere
  norepeat start --show           what a chat no longer starts with, and why
  norepeat saved                  what was left out of tool results since it was installed
  norepeat hook                   run by Claude Code, with the event as JSON on standard input
  norepeat hook --codex           the same, run by Codex

Environment variables:
  NOREPEAT_OFF=1                  switch everything off
  NOREPEAT_START=off              leave the start of a chat as it is
  NOREPEAT_KEEP=NAME,NAME         tools, connectors or skills that always stay in front
  NOREPEAT_RULES=off              don't give the short rules on spending fewer tokens
  NOREPEAT_SHRINK=off             leave large command output whole. Or change the limits, for
                                  example lines=200,chars=15000,head=60,tail=60,trouble=40
                                  (`scan` uses the same limits, to try them on past chats)
  NOREPEAT_QUIET=1                no note when a chat grows by another 200K tokens (100K in Codex)

For Blender files there is the second program of this plugin: blendpeek --help";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("hook") => match args.get(1).map(String::as_str) {
            None => run_hook(Host::Claude),
            Some("--codex") => run_hook(Host::Codex),
            Some(a) => {
                eprintln!("norepeat: unknown option '{a}' for hook");
                return ExitCode::from(2);
            }
        },
        Some("start") => match start::run(args.get(1).is_some_and(|a| a == "--show")) {
            Some(text) => println!("{text}"),
            None => return ExitCode::from(1),
        },
        Some("scan") => return scan(&args[1..]),
        Some("saved") => {
            let all = hook::data_dirs();
            let (n, chars) = all
                .iter()
                .map(|d| hook::saved(d))
                .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            println!(
                "{n} results made shorter, about {} tokens (characters / 4)",
                chars / 4
            );
            println!("Each would also have been read again on every later turn.");
        }
        Some("-V" | "--version") => println!("norepeat {}", env!("CARGO_PKG_VERSION")),
        None | Some("-h" | "--help") => println!("{HELP}"),
        Some(a) => {
            eprintln!("norepeat: unknown command '{a}'\n\n{HELP}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

/// Never fails and never complains: the worst case is that nothing gets shorter.
fn run_hook(host: Host) {
    if std::env::var_os("NOREPEAT_OFF").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    std::panic::set_hook(Box::new(|_| std::process::exit(0)));
    let answer = || {
        let mut s = Vec::new();
        std::io::stdin().read_to_end(&mut s).ok()?;
        hook::run(
            &mut serde_json::from_slice(&s).ok()?,
            &hook::data_dir(host)?,
            host,
        )
    };
    if let Some(v) = answer() {
        println!("{v}");
    }
}

fn scan(args: &[String]) -> ExitCode {
    let (mut dir, mut top, mut short, mut host) = (None, 8, false, Host::Claude);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--codex" {
            host = Host::Codex;
        } else if a == "--short" {
            short = true;
        } else if a == "-h" || a == "--help" {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        } else if a == "--top" {
            let Some(n) = it.next().and_then(|n| n.parse().ok()) else {
                eprintln!("norepeat: --top needs a number");
                return ExitCode::from(2);
            };
            top = n;
        } else if a.starts_with('-') {
            eprintln!("norepeat: unknown option '{a}' for scan");
            return ExitCode::from(2);
        } else {
            dir = Some(PathBuf::from(a));
        }
    }
    let dir = dir.or_else(|| match host {
        Host::Claude => Some(hook::claude_dir()?.join("projects")),
        Host::Codex => Some(hook::codex_dir()?.join("sessions")),
    });
    let Some(dir) = dir.filter(|d| d.is_dir()) else {
        eprintln!("norepeat: no folder of session logs there");
        return ExitCode::from(2);
    };
    let r = Report::of(&dir, host);
    if r.logs == 0 {
        eprintln!("norepeat: no session logs in {}", dir.display());
        return ExitCode::from(1);
    }
    print!("{}", if short { r.short() } else { r.text(top) });
    ExitCode::SUCCESS
}
