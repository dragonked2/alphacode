"""Tests for scripts/check-workflows.py.

Two workflow defects shipped through CI because this validator did not look for
them, and both fail the *release* job only after every platform build has
already succeeded:

* the `release` job ran `python3 scripts/discord-release-announce.py` without an
  `actions/checkout` step, so the runner's workspace was empty and the step died
  with `can't open file '.../scripts/discord-release-announce.py'`;
* the same step's `env:` block carried `REPO:` twice. YAML keeps the last value
  and silently drops the first, so `git diff` showed no problem at all.

These tests pin the checks that now catch both, plus the negative controls that
must stay quiet (a job that checks out, a `scripts/` path that only appears in
prose, and a duplicate-looking key in a different mapping).
"""

from pathlib import Path
import subprocess
import sys
import tempfile
import textwrap
import unittest

sys.path.insert(0, str(Path(__file__).parents[1]))
import importlib.util

_HERE = Path(__file__).resolve().parent
_SCRIPT = _HERE.parent / "check-workflows.py"


def _load_validator():
    spec = importlib.util.spec_from_file_location("check_workflows", _SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


validator = _load_validator()

try:
    import yaml
except ImportError:  # pragma: no cover - PyYAML is a CI prerequisite
    yaml = None

WORKFLOW_HEADER = "name: test\non: [push]\njobs:\n"


def _write(tmp, body):
    """Write a workflow whose `body` is the *contents of* `jobs:`.

    `body` is dedented to column 0 and then re-indented by two spaces so each
    job key lands under `jobs:`. Getting this wrong makes the fixture parse as
    unrelated top-level keys, `jobs` come back empty, and every "no problems"
    assertion pass for the wrong reason.
    """
    root = Path(tmp)
    workflows = root / ".github" / "workflows"
    workflows.mkdir(parents=True, exist_ok=True)
    path = workflows / "release.yml"
    jobs = textwrap.dedent(body).strip("\n").splitlines()
    indented = "\n".join(("  " + line) if line.strip() else "" for line in jobs)
    path.write_text(WORKFLOW_HEADER + indented + "\n", encoding="utf-8")
    return root, path


@unittest.skipIf(yaml is None, "PyYAML is required")
class DuplicateKeyTests(unittest.TestCase):
    def test_reports_a_shadowed_env_key(self):
        with tempfile.TemporaryDirectory() as tmp:
            _, path = _write(
                tmp,
                """\
                  job:
                    runs-on: ubuntu-24.04
                    steps:
                      - name: announce
                        env:
                          REPO: owner/name
                          REPO: shadowed
                        run: echo hi
                """,
            )
            problems = []
            validator.check_duplicate_keys(yaml, str(path), problems)
            self.assertEqual(len(problems), 1, problems)
            self.assertIn("duplicate key 'REPO'", problems[0])

    def test_silently_accepts_distinct_keys_in_different_mappings(self):
        with tempfile.TemporaryDirectory() as tmp:
            _, path = _write(
                tmp,
                """\
                  first:
                    runs-on: ubuntu-24.04
                    env:
                      REPO: a
                    steps:
                      - run: echo hi
                  second:
                    runs-on: ubuntu-24.04
                    env:
                      REPO: b
                    steps:
                      - run: echo hi
                """,
            )
            problems = []
            validator.check_duplicate_keys(yaml, str(path), problems)
            self.assertEqual(problems, [])


@unittest.skipIf(yaml is None, "PyYAML is required")
class RepoScriptCheckoutTests(unittest.TestCase):
    """A job that runs a repo file must check the repo out first."""

    def _run(self, tmp, body, script_name):
        root, _ = _write(tmp, body)
        (root / "scripts").mkdir(exist_ok=True)
        (root / "scripts" / script_name).write_text("print()\n", encoding="utf-8")
        document = yaml.safe_load((root / ".github/workflows/release.yml").read_text())
        # Guard against a vacuous pass: an empty `jobs:` mapping makes every
        # "no problems" assertion below trivially true.
        self.assertEqual(len(document["jobs"]), 1, document)
        problems = []
        original = validator.__file__
        validator.__file__ = str(root / "scripts" / "check-workflows.py")
        try:
            for job_name, steps in validator.workflow_steps(document):
                validator.check_repo_scripts_have_checkout(
                    "release.yml", job_name, steps, problems
                )
        finally:
            validator.__file__ = original
        return problems

    def test_flags_a_repo_script_without_checkout(self):
        body = """\
          publish:
            runs-on: ubuntu-24.04
            steps:
              - name: announce
                run: python3 scripts/announce.py --tag v1.2.3
        """
        problems = self._run(tempfile.mkdtemp(), body, "announce.py")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("no `actions/checkout`", problems[0])
        self.assertIn("scripts/announce.py", problems[0])

    def test_accepts_a_repo_script_after_checkout(self):
        body = """\
          publish:
            runs-on: ubuntu-24.04
            steps:
              - uses: actions/checkout@v5
              - name: announce
                run: python3 scripts/announce.py --tag v1.2.3
        """
        self.assertEqual(self._run(tempfile.mkdtemp(), body, "announce.py"), [])

    def test_ignores_a_scripts_path_that_is_not_a_file(self):
        body = """\
          publish:
            runs-on: ubuntu-24.04
            steps:
              - name: build
                run: echo "see scripts/for/details.py for why"
        """
        self.assertEqual(self._run(tempfile.mkdtemp(), body, "announce.py"), [])


class RealWorkflowTests(unittest.TestCase):
    """The checked-in workflows must pass the validator as shipped."""

    def test_repository_workflows_validate(self):
        result = subprocess.run(
            [sys.executable, str(_SCRIPT)],
            cwd=str(_SCRIPT.parents[1]),
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("OK:", result.stdout)

    def test_release_job_checks_out_before_the_announcement(self):
        document = yaml.safe_load(
            (_SCRIPT.parents[1] / ".github/workflows/release.yml").read_text(
                encoding="utf-8"
            )
        )
        steps = document["jobs"]["release"]["steps"]
        names = [step.get("name") or step.get("uses") for step in steps]
        announce = names.index("Post release announcement to Discord")
        self.assertTrue(
            any(
                str(step.get("uses", "")).startswith("actions/checkout")
                for step in steps[:announce]
            ),
            "the release job must check out the repo before the Discord step",
        )

    def test_release_stages_every_archive_after_ci_and_before_publication(self):
        document = yaml.safe_load(
            (_SCRIPT.parents[1] / ".github/workflows/release.yml").read_text(encoding="utf-8")
        )
        steps = document["jobs"]["release"]["steps"]
        names = [step.get("name", "") for step in steps]
        stage = names.index("Stage all verified archives and checksums on the draft")
        self.assertLess(names.index("Require green CI for this source revision"), stage)
        self.assertLess(stage, names.index("Publish the verified draft"))
        self.assertIs(steps[stage]["with"]["draft"], True)
        self.assertEqual(set(steps[stage]["with"]["files"].splitlines()), {
            "artifacts/**/*.tar.gz", "artifacts/**/*.zip", "artifacts/**/*.sha256", "SHA256SUMS"
        })

    def test_discord_announcement_on_tags_and_opt_in_dispatch(self):
        document = yaml.safe_load(
            (_SCRIPT.parents[1] / ".github/workflows/release.yml").read_text(
                encoding="utf-8"
            )
        )
        # PyYAML's YAML 1.1 loader treats the GitHub Actions `on` key as True.
        triggers = document.get("on", document.get(True))
        option = triggers["workflow_dispatch"]["inputs"]["announce_discord"]
        self.assertEqual(option["type"], "boolean")
        self.assertIs(option["default"], False)
        announce = next(
            step for step in document["jobs"]["release"]["steps"]
            if step.get("name") == "Post release announcement to Discord"
        )
        self.assertEqual(
            announce["if"],
            "github.event_name == 'push' || inputs.announce_discord",
        )


if __name__ == "__main__":
    unittest.main()
