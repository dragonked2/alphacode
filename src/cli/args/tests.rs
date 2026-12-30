#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use super::super::*;
    use clap::{CommandFactory, Parser, error::ErrorKind};

    #[test]
    fn verify_args_parse() {
        // Verify that the Args struct parses without error.
        let args = Args::try_parse_from(["alphacode"]);
        assert!(args.is_ok(), "default args should parse: {:?}", args.err());
    }

    #[test]
    fn verify_serve_command() {
        let args = Args::try_parse_from(["alphacode", "serve"]).unwrap();
        assert!(matches!(args.command, Some(Command::Serve { .. })));
    }

    #[test]
    fn verify_version_command() {
        let args = Args::try_parse_from(["alphacode", "version"]).unwrap();
        assert!(matches!(args.command, Some(Command::Version { .. })));
    }

    #[test]
    fn verify_run_command() {
        let args = Args::try_parse_from(["alphacode", "run", "hello"]).unwrap();
        assert!(matches!(args.command, Some(Command::Run { .. })));
    }

    #[test]
    fn verify_repl_command() {
        let args = Args::try_parse_from(["alphacode", "repl"]).unwrap();
        assert!(matches!(args.command, Some(Command::Repl)));
    }

    #[test]
    fn verify_bug_bounty_orchestrate_parses() {
        // Regression: Orchestrate once defined a local `resume: bool`
        // whose clap id collided with the global `resume: Option<String>`,
        // panicking clap's downcast on every orchestrate invocation.
        let args = Args::try_parse_from([
            "alphacode",
            "bug-bounty",
            "orchestrate",
            "http://localhost:3000",
            "--dry-run",
            "--resume-run",
        ])
        .unwrap();
        match args.command {
            Some(Command::BugBounty {
                command:
                    BugBountyCommand::Orchestrate {
                        resume_run,
                        dry_run,
                        ..
                    },
                ..
            }) => {
                assert!(resume_run);
                assert!(dry_run);
            }
            other => panic!("unexpected parse: {other:?}"),
        }
    }

    #[test]
    fn verify_bug_bounty_spelling_and_token_aliases() {
        // `bugbounty` was the spelling used in prompts and docs while clap
        // only registered `bug-bounty`, so the documented command failed.
        let args = Args::try_parse_from(["alphacode", "bugbounty", "list"]).unwrap();
        assert!(matches!(args.command, Some(Command::BugBounty { .. })));

        let args =
            Args::try_parse_from(["alphacode", "bug-bounty", "token", "--scope", "example.com"])
                .unwrap();
        match args.command {
            Some(Command::BugBounty {
                command: BugBountyCommand::PrintToken { scope, .. },
            }) => assert_eq!(scope, vec!["example.com".to_string()]),
            other => panic!("unexpected parse: {other:?}"),
        }
    }

    #[test]
    fn verify_update_command() {
        let args = Args::try_parse_from(["alphacode", "update"]).unwrap();
        assert!(matches!(args.command, Some(Command::Update)));
    }

    #[test]
    fn verify_provider_flag() {
        let args = Args::try_parse_from(["alphacode", "--provider", "openai"]).unwrap();
        assert_eq!(args.provider, ProviderChoice::Openai);
    }

    #[test]
    fn verify_model_flag() {
        let args = Args::try_parse_from(["alphacode", "--model", "gpt-4"]).unwrap();
        assert_eq!(args.model.as_deref(), Some("gpt-4"));
    }

    #[test]
    fn verify_resume_flag() {
        let args = Args::try_parse_from(["alphacode", "--resume"]).unwrap();
        assert_eq!(args.resume.as_deref(), Some(""));

        let args = Args::try_parse_from(["alphacode", "--resume", "session-123"]).unwrap();
        assert_eq!(args.resume.as_deref(), Some("session-123"));
    }

    #[test]
    fn every_registered_subcommand_produces_help() {
        fn check_help(command: &clap::Command, path: &mut Vec<String>) -> usize {
            let mut checked = 0;
            for child in command.get_subcommands() {
                path.push(child.get_name().to_owned());
                let error = Args::try_parse_from(path.iter().map(String::as_str).chain(["--help"]))
                    .expect_err("help exits before running a command");
                assert_eq!(
                    error.kind(),
                    ErrorKind::DisplayHelp,
                    "{}: {error}",
                    path.join(" ")
                );
                let help = error.to_string();
                assert!(help.contains("Usage:"), "{}: {help}", path.join(" "));
                checked += 1 + check_help(child, path);
                path.pop();
            }
            checked
        }

        let cli = Args::command();
        let checked = check_help(&cli, &mut vec![cli.get_name().to_owned()]);
        assert!(checked >= cli.get_subcommands().count() && checked > 0);
    }

    #[test]
    fn verify_telemetry_command() {
        let args = Args::try_parse_from(["alphacode", "telemetry", "status"]).unwrap();
        assert!(matches!(args.command, Some(Command::Telemetry(_))));
    }

    #[test]
    fn tool_profile_typo_is_rejected_not_unrestricted() {
        use clap::Parser;
        // Regression: `--tool-profile minmal` silently granted every tool.
        assert!(Args::try_parse_from(["alphacode", "--tool-profile", "minmal"]).is_err());
        for profile in [
            "full", "acp", "minimal", "lite", "small", "none", "off", "disabled", "Minimal",
        ] {
            assert!(
                Args::try_parse_from(["alphacode", "--tool-profile", profile]).is_ok(),
                "{profile} must stay valid"
            );
        }
    }
    #[test]
    fn top_level_help_is_grouped_with_examples_and_hides_internal_sim_flags() {
        let help = Args::command().render_long_help().to_string();
        // Grouped option headings (clap help_heading) replace the flat wall.
        for heading in ["Start:", "Tools:", "Advanced:"] {
            assert!(help.contains(heading), "missing {heading} in:\n{help}");
        }
        // First-run examples name the commands a new user actually needs.
        assert!(help.contains("Examples:"), "{help}");
        for example in [
            "alphacode gui",
            "alphacode run 'fix the tests'",
            "alphacode login",
            "alphacode quickstart",
            "alphacode doctor",
            "alphacode --resume",
        ] {
            assert!(
                help.contains(example),
                "missing example {example} in:\n{help}"
            );
        }
        // Internal simulation flags stay parseable but out of public help.
        assert!(!help.contains("--onboarding-sim"), "{help}");
        assert!(!help.contains("--update-sim"), "{help}");
        // The provider wall is replaced by a pointer to the full list.
        assert!(help.contains("alphacode provider list"), "{help}");
        assert!(!help.contains("alibaba-coding-plan"), "{help}");
    }

    #[test]
    fn hidden_sim_flags_still_parse() {
        let args = Args::try_parse_from(["alphacode", "--onboarding-sim"]).unwrap();
        assert!(args.onboarding_sim);
        let args = Args::try_parse_from(["alphacode", "--update-sim"]).unwrap();
        assert!(args.update_sim);
    }

    #[test]
    fn subcommand_help_keeps_grouped_global_options() {
        let error = Args::try_parse_from(["alphacode", "run", "--help"])
            .expect_err("help exits before running a command");
        let help = error.to_string();
        assert!(help.contains("Start:"), "{help}");
        assert!(help.contains("Tools:"), "{help}");
        assert!(!help.contains("--onboarding-sim"), "{help}");
    }
}
