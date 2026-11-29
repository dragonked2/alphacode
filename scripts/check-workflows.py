#!/usr/bin/env python3
"""Validate .github/workflows/*.yml without needing actionlint or a runner.

Exists because workflow defects are otherwise discovered by pushing a tag and
waiting for a release build to fail. The checks here cover the mistakes that
have actually happened in this repository or that GitHub rejects at load time:

* YAML that does not parse at all.
* `uses: owner/repo@ref` whose ref does not exist upstream (a typo'd tag makes
  the whole job fail at startup).
* `secrets.*` used in a step-level `if:` -- the `secrets` context is not
  available there, and GitHub rejects the *file* at load time.
* Step `uses:` actions that do not exist.
* A `steps.<id>` referenced before the step that defines it, which silently
  evaluates to an empty string.
* Shell bodies that bash cannot parse (the CI runner would die mid-step).
* Duplicate keys in a mapping. YAML keeps the last one and discards the rest
  silently, so a copy-pasted `env:` entry can shadow a value that another key
  was also meant to set.
* A `run:` body that invokes a file from this repository (`scripts/...`) in a
  job that never runs `actions/checkout`. The job starts in an empty workspace,
  so the script is absent and the step dies with
  `can't open file '.../scripts/...'`, only after the expensive jobs finished.

Usage:
    python scripts/check-workflows.py            # offline checks
    python scripts/check-workflows.py --remote   # also verify action refs exist

Exit codes:
    0  clean
    1  problems found
    2  usage / environment error
"""

from __future__ import annotations

import glob
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request

WORKFLOW_GLOB = os.path.join(".github", "workflows", "*.yml")
USES_RE = re.compile(r"^\s*(?:-\s*)?uses:\s*(\S+)")
STEP_ID_RE = re.compile(r"^\s*(?:-\s*)?id:\s*(\S+)")
STEP_REF_RE = re.compile(r"steps\.([A-Za-z0-9_-]+)\.")
SECRET_IN_IF_RE = re.compile(r"if:.*secrets\.")


def load_yaml():
    try:
        import yaml  # noqa: F401
    except ImportError:
        return None
    return yaml


def check_yaml(yaml, path, problems):
    try:
        with open(path, encoding="utf-8") as handle:
            return yaml.safe_load(handle)
    except Exception as error:  # noqa: BLE001 - report any parse error verbatim
        problems.append(f"{path}: does not parse as YAML: {error}")
        return None


def workflow_steps(document):
    """Yield (job_name, [steps]) for every job that has a step list."""
    jobs = (document or {}).get("jobs") or {}
    if not isinstance(jobs, dict):
        return
    for job_name, job in jobs.items():
        if isinstance(job, dict) and isinstance(job.get("steps"), list):
            yield job_name, job["steps"]


def check_secret_in_if(path, job_name, steps, problems):
    for index, step in enumerate(steps):
        if not isinstance(step, dict):
            continue
        condition = step.get("if")
        if isinstance(condition, str) and "secrets." in condition:
            name = step.get("name") or step.get("uses") or f"steps[{index}]"
            problems.append(
                f"{path}:{job_name}:{name}: `secrets.` is not available in a "
                "step-level `if:`; GitHub rejects the workflow at load time. "
                "Detect it inside a `run:` step and gate later steps on its output."
            )


def check_step_references(path, job_name, steps, problems):
    defined = set()
    for index, step in enumerate(steps):
        if not isinstance(step, dict):
            continue
        # A step can reference an earlier step's output (steps.<id>.outputs...).
        text = json.dumps(step)
        for identifier in STEP_REF_RE.findall(text):
            if identifier not in defined:
                name = step.get("name") or step.get("uses") or f"steps[{index}]"
                problems.append(
                    f"{path}:{job_name}:{name}: references steps.{identifier} "
                    "before any step with that id; the value is silently empty."
                )
        step_id = step.get("id")
        if isinstance(step_id, str):
            defined.add(step_id)


def check_unique_ids(path, job_name, steps, problems):
    seen = {}
    for index, step in enumerate(steps):
        if isinstance(step, dict) and isinstance(step.get("id"), str):
            step_id = step["id"]
            if step_id in seen:
                problems.append(
                    f"{path}:{job_name}: duplicate step id '{step_id}' "
                    f"(steps {seen[step_id]} and {index})."
                )
            seen[step_id] = index


def check_shell_bodies(path, job_name, steps, problems):
    """Run `bash -n` on each multi-line run body.

    GitHub executes `run:` under bash (or the declared shell); a syntax error
    there fails the step after the job has already spent its setup time. An
    unbalanced quote or a stray heredoc shows up here in milliseconds instead.
    """
    for index, step in enumerate(steps):
        if not isinstance(step, dict):
            continue
        body = step.get("run")
        if not isinstance(body, str) or "\n" not in body:
            continue
        shell = step.get("shell", "bash")
        if shell not in ("bash", "sh"):
            # pwsh/python bodies are not checked here; this is a syntax gate for
            # the shell scripts, not a general linter.
            continue
        result = subprocess.run(
            ["bash", "-n"], input=body, capture_output=True, text=True
        )
        if result.returncode != 0:
            name = step.get("name") or f"steps[{index}]"
            detail = (result.stderr or "").strip().splitlines()
            problems.append(
                f"{path}:{job_name}:{name}: bash syntax error: "
                + (detail[-1] if detail else "unknown")
            )


SCRIPT_REF_RE = re.compile(r"(?<![\w./-])((?:\./)?scripts/[A-Za-z0-9_./-]+)")


def _iter_mapping_keys(node, path, prefix=""):
    """Yield (dotted-key-path, key) for every scalar key in a YAML mapping tree."""
    import yaml

    if isinstance(node, yaml.MappingNode):
        seen = set()
        for key_node, value_node in node.value:
            if isinstance(key_node, yaml.ScalarNode):
                key = key_node.value
                location = f"{prefix}.{key}" if prefix else key
                if key in seen:
                    yield location, key, key_node.start_mark.line + 1
                seen.add(key)
                yield from _iter_mapping_keys(value_node, path, location)
    elif isinstance(node, yaml.SequenceNode):
        for index, item in enumerate(node.value):
            yield from _iter_mapping_keys(item, path, f"{prefix}[{index}]")


def check_duplicate_keys(yaml, path, problems):
    """Fail on duplicate mapping keys.

    PyYAML's `safe_load` silently keeps the last duplicate, so `git diff` looks
    like the key is still there while the value it was meant to set is gone.
    That is exactly how a copy-pasted `env:` block shipped two `REPO:` keys in
    the release job with no error anywhere.
    """
    try:
        with open(path, encoding="utf-8") as handle:
            root = yaml.compose(handle)
    except Exception:  # noqa: BLE001 - check_yaml already reported parse errors
        return
    if root is None:
        return
    reported = set()
    for location, key, line in _iter_mapping_keys(root, path):
        if (location, key) in reported:
            continue
        reported.add((location, key))
        problems.append(
            f"{path}:{line}: duplicate key '{key}' in {location}; YAML keeps "
            "only the last value and discards the others silently."
        )


def check_repo_scripts_have_checkout(path, job_name, steps, problems):
    """A job that runs a repository script must have checked the repo out.

    `actions/checkout` does not run implicitly. A job whose steps start from an
    empty workspace and then run `python3 scripts/....py` fails with
    `can't open file`, and when that job is the release publisher it fails
    *after* every build has succeeded and the release is already public.
    """
    bodies = []
    for index, step in enumerate(steps):
        if not isinstance(step, dict):
            continue
        body = step.get("run")
        if isinstance(body, str):
            name = step.get("name") or f"steps[{index}]"
            bodies.append((name, body))

    if not bodies:
        return

    checkout = any(
        isinstance(step, dict)
        and str(step.get("uses", "")).startswith("actions/checkout")
        for step in steps
    )
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    for name, body in bodies:
        for token in sorted(set(SCRIPT_REF_RE.findall(body))):
            relative = token[2:] if token.startswith("./") else token
            if not os.path.isfile(os.path.join(root, relative)):
                continue  # prose, a generated path, or an artifact
            if checkout:
                continue
            problems.append(
                f"{path}:{job_name}:{name}: runs repository script '{relative}' "
                "but the job has no `actions/checkout` step, so the file is "
                "absent from the runner; add a checkout before it."
            )
            break


def remote_ref_exists(repo, ref):
    url = f"https://api.github.com/repos/{repo}/git/ref/tags/{ref}"
    request = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json"})
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(request, timeout=20) as response:
            return response.status == 200
    except urllib.error.HTTPError as error:
        if error.code != 404:
            raise
        # Not a tag; it may be a branch (e.g. dtolnay/rust-toolchain@stable).
        branch = f"https://api.github.com/repos/{repo}/git/ref/heads/{ref}"
        branch_request = urllib.request.Request(branch)
        if token:
            branch_request.add_header("Authorization", f"Bearer {token}")
        try:
            with urllib.request.urlopen(branch_request, timeout=20) as response:
                return response.status == 200
        except urllib.error.HTTPError as branch_error:
            if branch_error.code == 404:
                return False
            raise


def check_action_refs(paths, problems):
    """Every `uses:` must resolve. A typo fails the job at startup."""
    refs = set()
    for path in paths:
        with open(path, encoding="utf-8") as handle:
            for line in handle:
                match = USES_RE.match(line)
                if not match:
                    continue
                value = match.group(1).strip("'\"")
                if value.startswith("./"):
                    continue  # local composite action
                if "@" not in value:
                    problems.append(f"{path}: `uses: {value}` has no @ref.")
                    continue
                refs.add(value)

    cache = {}
    for value in sorted(refs):
        repo, ref = value.split("@", 1)
        try:
            exists = remote_ref_exists(repo, ref)
        except Exception as error:  # noqa: BLE001 - network errors are not defects
            print(f"skip: {value} (could not query: {error})", file=sys.stderr)
            continue
        cache[value] = exists
        if not exists:
            problems.append(f"uses: {value} does not resolve upstream.")
    return cache


def main(argv: list[str]) -> int:
    remote = "--remote" in argv[1:]
    try:
        os.chdir(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    except OSError as error:
        print(f"error: cannot locate repository root: {error}", file=sys.stderr)
        return 2

    yaml = load_yaml()
    if yaml is None:
        print("error: PyYAML is required (pip install pyyaml)", file=sys.stderr)
        return 2

    paths = sorted(glob.glob(WORKFLOW_GLOB))
    if not paths:
        print(f"error: no workflows matched {WORKFLOW_GLOB}", file=sys.stderr)
        return 2

    problems: list[str] = []
    for path in paths:
        check_duplicate_keys(yaml, path, problems)
        document = check_yaml(yaml, path, problems)
        if document is None:
            continue
        for job_name, steps in workflow_steps(document):
            check_secret_in_if(path, job_name, steps, problems)
            check_step_references(path, job_name, steps, problems)
            check_unique_ids(path, job_name, steps, problems)
            check_shell_bodies(path, job_name, steps, problems)
            check_repo_scripts_have_checkout(path, job_name, steps, problems)

    if remote:
        check_action_refs(paths, problems)

    if problems:
        print(f"FAIL: {len(problems)} problem(s)\n", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1

    suffix = " (including remote action refs)" if remote else ""
    print(f"OK: {len(paths)} workflow file(s) validated{suffix}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))