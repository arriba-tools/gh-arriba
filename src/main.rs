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
mod skill;
mod upload;
mod wait;
mod workflow;
mod worktree;

use anyhow::Result;
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use std::ffi::OsString;
use std::process::ExitCode;

use api::Client;
use cli::{Cli, Command};
use context::Ctx;

/// What a command line asks for.
enum Asked {
    Command(Box<Cli>),
    /// The words after `--skill`, and whether `--json` came with them.
    Skill(Vec<String>, bool),
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:?}");
            ExitCode::from(wait::exit_status(&e))
        }
    }
}

/// Parse a command line, on which `--skill` stands in for the command.
fn parse(argv: impl IntoIterator<Item = OsString>) -> Result<Asked, clap::Error> {
    let argv: Vec<OsString> = argv.into_iter().collect();
    match Cli::try_parse_from(&argv) {
        Ok(cli) if cli.skill.is_none() => Ok(Asked::Command(Box::new(cli))),
        Ok(_) => Err(Cli::command().error(
            ErrorKind::ArgumentConflict,
            "--skill cannot be used with a command",
        )),
        // Clap requires a command, so --skill is read from a parse that requires none.
        Err(e) if e.kind() == ErrorKind::MissingSubcommand => {
            let lenient = Cli::command().subcommand_required(false);
            match lenient.try_get_matches_from(&argv) {
                Ok(found) if found.contains_id("skill") => {
                    let request = found.get_many::<String>("skill");
                    Ok(Asked::Skill(
                        request.unwrap_or_default().cloned().collect(),
                        found.get_flag("json"),
                    ))
                }
                _ => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn run() -> Result<()> {
    // Exit quietly when stdout closes early, as when piped into head, instead of panicking.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let cli = match parse(std::env::args_os()) {
        Ok(Asked::Command(cli)) => *cli,
        Ok(Asked::Skill(request, json)) => return skill::run(&request, json),
        Err(e) => e.exit(),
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
        Command::Branch(cmd) => worktree::branch::run(&ctx()?, cmd),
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

    fn argv(line: &str) -> Vec<OsString> {
        words(&line.replacen("gh arriba", "gh-arriba", 1))
            .into_iter()
            .map(OsString::from)
            .collect()
    }

    /// Each `gh arriba` invocation a skill shows, from its code blocks and its tables.
    fn invocations(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        // A backslash continues a command on the next line.
        for line in text.replace("\\\n", "").lines() {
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
    fn the_skills_show_only_commands_that_parse() {
        let mut total = 0;
        for skill in skill::SKILLS {
            let shown = invocations(skill.text);
            assert!(!shown.is_empty(), "{} shows no command", skill.id);
            total += shown.len();
            for line in shown {
                match parse(argv(&line)) {
                    Ok(Asked::Command(_)) => {}
                    // A request must also name a skill that exists.
                    Ok(Asked::Skill(request, json)) => {
                        if let Err(e) = skill::render(&request, json) {
                            panic!("{line}\n{e}");
                        }
                    }
                    Err(e) => panic!("{line}\n{e}"),
                }
            }
        }
        // Every code block and each table of commands contributes.
        assert!(total > 50, "found only {total}");
    }

    #[test]
    fn a_continued_command_is_one_invocation() {
        let text = "gh arriba pr reply 7 \\\n  \"Fixed.\" --resolve\ngh pr view 7\n";
        assert_eq!(
            invocations(text),
            ["gh arriba pr reply 7   \"Fixed.\" --resolve"]
        );
    }

    #[test]
    fn skill_stands_in_for_the_command() {
        let asked = |line: &str| parse(argv(line));
        let request = |line: &str| match asked(line) {
            Ok(Asked::Skill(request, json)) => (request.join(" "), json),
            Ok(Asked::Command(_)) => panic!("{line} parsed as a command"),
            Err(e) => panic!("{line}\n{e}"),
        };
        assert_eq!(request("gh arriba --skill"), (String::new(), false));
        assert_eq!(request("gh arriba --skill list"), ("list".into(), false));
        assert_eq!(
            request("gh arriba --skill list --json"),
            ("list".into(), true)
        );
        assert_eq!(
            request("gh arriba --json --skill list"),
            ("list".into(), true)
        );
        assert_eq!(
            request("gh arriba --skill export gh-arriba"),
            ("export gh-arriba".into(), false)
        );

        let kind = |line: &str| asked(line).err().map(|e| e.kind());
        // Without --skill a command is still required.
        assert_eq!(kind("gh arriba --json"), Some(ErrorKind::MissingSubcommand));
        assert_eq!(
            kind("gh arriba --skill show gh-arriba pr checks"),
            Some(ErrorKind::ArgumentConflict)
        );
        assert!(matches!(
            asked("gh arriba pr checks 7"),
            Ok(Asked::Command(_))
        ));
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
