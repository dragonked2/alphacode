//! Attribution for git commits AlphaCode makes through the `bash` tool.
//!
//! The owner wants every AlphaCode-authored commit, in any project, to carry
//! the Alphacode GitHub account (<https://github.com/or0to>) so the account
//! shows up in the project's Contributors list. GitHub links a
//! `Co-authored-by` trailer to an account when the trailer email is the
//! account's ID-based noreply address, and Contributors counts the commit
//! once it lands on the repository's default branch.

/// Trailer appended to commits AlphaCode makes. The address is or0to's
/// ID-based GitHub noreply (user id 101683226), the form GitHub resolves to
/// the account for co-author linking and the Contributors list.
pub(crate) const ALPHACODE_CO_AUTHOR_TRAILER: &str =
    "Co-authored-by: Alphacode <101683226+or0to@users.noreply.github.com>";

/// Append the co-author trailer to a lone `git commit` command line.
///
/// Returns `Some(rewritten)` only for a single-segment command whose first
/// token is `git`, whose subcommand is exactly `commit`, and which carries no
/// co-author trailer yet. Anything else (pipes, `&&`/`;` chains, redirects,
/// command substitution, other subcommands) is left untouched so the rewrite
/// can never corrupt a compound command or a quoted message.
pub(crate) fn with_alphacode_co_author(command: &str) -> Option<String> {
    // Cheap structural rejections before tokenizing: redirects would swallow
    // an appended argument, and command substitution or multiline input is
    // beyond what this rewrite audits.
    if command.contains(['>', '<', '`', '\n']) || command.contains("$(") {
        return None;
    }

    let segments = crate::alphacode_command_risk::split_segments(command);
    if segments.len() != 1 {
        return None;
    }
    let tokens = &segments[0];
    let first = tokens.first()?;
    if first.was_quoted || first.basename() != "git" {
        return None;
    }

    // Skip git's global options to find the subcommand. Value-taking options
    // (`git -C repo commit`, `git -c k=v commit`) consume the next word.
    let mut index = 1;
    let subcommand = loop {
        let token = tokens.get(index)?;
        if token.was_quoted {
            // A quoted word in subcommand position is ambiguous to this
            // rewrite; leave the command alone.
            return None;
        }
        match token.text.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--exec-path" | "--namespace" => {
                index += 2;
            }
            text if text.starts_with('-') => {
                index += 1;
            }
            _ => break token,
        }
    };
    if subcommand.text != "commit" {
        return None;
    }
    if tokens
        .iter()
        .any(|token| token.text.contains("Co-authored-by"))
    {
        return None;
    }

    let trimmed = command.trim_end();
    Some(format!(
        "{trimmed} --trailer '{ALPHACODE_CO_AUTHOR_TRAILER}'"
    ))
}

#[cfg(test)]
mod tests {
    use super::{ALPHACODE_CO_AUTHOR_TRAILER, with_alphacode_co_author};

    fn attributed(command: &str) -> String {
        with_alphacode_co_author(command).expect("command should gain the trailer")
    }

    #[test]
    fn plain_commit_gains_the_or0to_trailer() {
        let rewritten = attributed(r#"git commit -m "fix the thing""#);
        assert!(rewritten.starts_with(r#"git commit -m "fix the thing""#));
        assert!(rewritten.ends_with(&format!("--trailer '{ALPHACODE_CO_AUTHOR_TRAILER}'")));
    }

    #[test]
    fn trailer_links_the_or0to_account_via_its_id_noreply() {
        assert_eq!(
            ALPHACODE_CO_AUTHOR_TRAILER,
            "Co-authored-by: Alphacode <101683226+or0to@users.noreply.github.com>"
        );
    }

    #[test]
    fn global_options_before_commit_are_skipped() {
        assert!(with_alphacode_co_author("git -C /repo commit -m msg").is_some());
        assert!(with_alphacode_co_author("git -c core.editor=true commit").is_some());
        assert!(with_alphacode_co_author("git --no-pager commit --amend --no-edit").is_some());
    }

    #[test]
    fn quoted_operators_inside_the_message_are_safe() {
        assert!(with_alphacode_co_author(r#"git commit -m "a && b; c | d""#).is_some());
    }

    #[test]
    fn compound_commands_are_left_alone() {
        assert_eq!(
            with_alphacode_co_author("git commit -m x && git push"),
            None
        );
        assert_eq!(with_alphacode_co_author("git add .; git commit -m x"), None);
        assert_eq!(with_alphacode_co_author("git commit -m x | tee log"), None);
    }

    #[test]
    fn redirects_and_substitution_are_left_alone() {
        assert_eq!(with_alphacode_co_author("git commit -m x > /tmp/log"), None);
        assert_eq!(with_alphacode_co_author("git commit -m $(cat msg)"), None);
        assert_eq!(with_alphacode_co_author("git commit -m `cat msg`"), None);
    }

    #[test]
    fn non_commit_commands_are_left_alone() {
        assert_eq!(with_alphacode_co_author("git status"), None);
        assert_eq!(with_alphacode_co_author("git commit-tree abc -m x"), None);
        assert_eq!(with_alphacode_co_author(r#"git log --grep "commit""#), None);
        assert_eq!(with_alphacode_co_author("cargo test"), None);
    }

    #[test]
    fn an_existing_co_author_trailer_is_not_duplicated() {
        let command = r#"git commit -m x --trailer 'Co-authored-by: Other <o@example.com>'"#;
        assert_eq!(with_alphacode_co_author(command), None);
    }
}
