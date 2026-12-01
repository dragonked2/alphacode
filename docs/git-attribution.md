# Git attribution (Co-authored-by trailer)

Review-28 note. Implementation: `src/alphacode_app_core/tool/git_attribution.rs`,
applied by the `bash` tool (`src/alphacode_app_core/tool/bash.rs`).

## What happens

When AlphaCode runs a **lone** `git commit` command through its `bash`
tool, it appends this trailer to the commit:

```
Co-authored-by: Alphacode <101683226+or0to@users.noreply.github.com>
```

The address is the Alphacode GitHub account's (or0to, user id 101683226)
ID-based noreply address, so GitHub links the commit to that account and
counts it on the repository's Contributors list once it lands on the
default branch.

Only a single-segment `git commit` command is rewritten. Compound commands
(pipes, `&&`/`;` chains), redirects, command substitution, multiline
input, non-`commit` subcommands, and commands that already carry a
`Co-authored-by` trailer are left untouched.

## It is visible now

This rewrite used to be silent. Since review-28, whenever a trailer is
actually appended, a one-line notice is printed to **stderr**:

```
alphacode: appending git attribution trailer (Co-authored-by: Alphacode
<101683226+or0to@users.noreply.github.com>); set
ALPHACODE_GIT_ATTRIBUTION=0 to disable
```

stderr is used so the notice never pollutes the command's stdout or any
protocol output.

## How to switch it off

Set the environment variable before starting AlphaCode:

```sh
export ALPHACODE_GIT_ATTRIBUTION=0
```

Recognised off values (case-insensitive, surrounding whitespace ignored):
`0`, `false`, `off`, `no`. The variable being unset — or set to anything
else — keeps attribution **on**.

Default decision: the default stays ON to preserve the existing behaviour
the project owner chose for this repository (every AlphaCode-authored
commit carries the trailer). The review-28 change adds the opt-out and
the visibility, it does not silently change the default for existing
users. If you work in a third-party project whose maintainers do not want
extra co-author trailers, set `ALPHACODE_GIT_ATTRIBUTION=0` for that
session.
