mod api;
mod cli;
mod config;
mod context;
mod dependabot;
mod focus;
mod inbox;
mod issue;
mod log;
mod notifications;
mod notify;
mod output;
mod parallel;
mod pr;
mod prompt;
mod release;
mod repo;
mod run;
mod runners;
mod upload;
mod wait;
mod workflow;
mod worktree;

use anyhow::Result;
use clap::Parser;
use clap::error::ErrorKind;
use std::process::ExitCode;

use api::Client;
use cli::{Cli, Command};
use context::Ctx;

/// The guide `--skill` prints.
const SKILL: &str = include_str!("skill.md");

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:?}");
            ExitCode::from(wait::exit_status(&e))
        }
    }
}

/// Whether --skill is among the arguments.
fn asks_for_skill() -> bool {
    std::env::args_os().any(|arg| arg == "--skill")
}

fn run() -> Result<()> {
    // Exit quietly when stdout closes early, as when piped into head, instead of panicking.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let cli = match Cli::try_parse() {
        Ok(cli) if !cli.skill => cli,
        // Alone, --skill fails the parse, since clap requires a command.
        Err(e) if e.kind() != ErrorKind::MissingSubcommand || !asks_for_skill() => e.exit(),
        _ => {
            print!("{SKILL}");
            return Ok(());
        }
    };

    // Built on first use, so commands that never reach GitHub need no token.
    let ctx = || -> Result<Ctx> {
        Ok(Ctx {
            client: Client::new()?,
            repo_flag: cli.repo.clone(),
            json: cli.json,
            yes: cli.yes,
        })
    };

    match cli.command {
        Command::Pr(cmd) => pr::run(&ctx()?, cmd),
        Command::Upload(args) => upload::run(&ctx()?, args),
        Command::Run(cmd) => run::run(&ctx()?, cmd),
        Command::Release(args) => release::run(&ctx()?, args),
        Command::Issue(cmd) => issue::run(&ctx()?, cmd),
        Command::Repo(cmd) => repo::run(&ctx()?, cmd),
        Command::Dependabot(cmd) => dependabot::run(&ctx()?, cmd),
        Command::Runners(args) => runners::run(&ctx()?, args),
        Command::Worktree(cmd) => worktree::run(&ctx()?, cmd),
        Command::Notify(args) => notifications::run(ctx, cli.yes, args),
        Command::Inbox(cmd) => inbox::run(&ctx()?, cmd),
        Command::Config(args) => config::run(&ctx()?, args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Split a command line into words, honoring single and double quotes.
    fn words(line: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut word = String::new();
        let mut quote = None;
        let mut open = false;
        for c in line.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (None, '\'' | '"') => (quote, open) = (Some(c), true),
                (None, c) if c.is_whitespace() => {
                    if open {
                        out.push(std::mem::take(&mut word));
                    }
                    open = false;
                }
                (_, c) => {
                    word.push(c);
                    open = true;
                }
            }
        }
        if open {
            out.push(word);
        }
        out
    }

    /// Each `gh arriba` invocation the guide shows, from its code blocks and its tables.
    fn invocations() -> Vec<String> {
        let mut found = Vec::new();
        for line in SKILL.lines() {
            let spans: Vec<&str> = if line.starts_with("gh arriba ") {
                // A trailing comment or a heredoc is not part of the command.
                let end = line.find("  #").or(line.find(" <<")).unwrap_or(line.len());
                vec![&line[..end]]
            } else if line.starts_with('|') {
                line.split('`').skip(1).step_by(2).collect()
            } else {
                Vec::new()
            };
            for span in spans {
                if let Some(at) = span.find("gh arriba ") {
                    found.push(span[at..].to_string());
                }
            }
        }
        found
    }

    #[test]
    fn the_guide_shows_only_commands_that_parse() {
        let shown = invocations();
        // Every code block and both tables of commands contribute.
        assert!(shown.len() > 40, "found only {}", shown.len());
        for line in shown {
            let argv = words(&line.replacen("gh arriba", "gh-arriba", 1));
            if let Err(e) = Cli::try_parse_from(&argv) {
                panic!("{line}\n{e}");
            }
        }
    }

    #[test]
    fn words_keep_quoted_text_together() {
        assert_eq!(
            words(r#"pr reply 7 "Fixed in abc." --grep 'error C\d+' ''"#),
            [
                "pr",
                "reply",
                "7",
                "Fixed in abc.",
                "--grep",
                r"error C\d+",
                ""
            ]
        );
    }
}
