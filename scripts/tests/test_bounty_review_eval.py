import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from bounty_review_eval import score


class ReviewEvalTests(unittest.TestCase):
    def test_cli_scores_valid_input_and_rejects_missing_fields(self):
        script = Path(__file__).resolve().parents[1] / "bounty_review_eval.py"
        with tempfile.TemporaryDirectory() as directory:
            corpus = Path(directory) / "reviewed-runs.json"
            command = [sys.executable, str(script), str(corpus)]
            corpus.write_text(json.dumps({"runs": [self.run_record]}), encoding="utf-8")
            result = subprocess.run(command, capture_output=True, text=True, check=True)
            full_report = json.loads(result.stdout)
            self.assertEqual(full_report["totals"]["missed"], 1)
            self.assertEqual(full_report.pop("runs")[0]["run_id"], "run-1")

            result = subprocess.run(
                [*command, "--summary-only"], capture_output=True, text=True, check=True,
            )
            self.assertEqual(json.loads(result.stdout), full_report)

            corpus.write_text('{"runs": [{}]}', encoding="utf-8")
            result = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, "")
            self.assertIn("missing required field 'run_id'", result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def setUp(self):
        self.run_record = {
            "run_id": "run-1",
            "fixture_revision": "fixture-v2",
            "revision": "agent-v1",
            "model": "model-v1",
            "configuration": "config-v1",
            "budget_seconds": 30,
            "status": "timed_out",
            "expected_root_causes": ["root-1"],
            "reviewed_evidence": [
                {"ref": "current", "fixture_revision": "fixture-v2"},
                {"ref": "old", "fixture_revision": "fixture-v1"},
            ],
            "claims": [],
        }

    def claim(self, claim_id, ref):
        self.run_record["claims"].append({
            "claim_id": claim_id,
            "disposition": "accepted",
            "review_rationale": "Reviewed against the fixture record.",
            "root_cause_id": "root-1",
            "evidence_refs": [ref],
        })

    def test_stale_evidence_gives_no_credit(self):
        self.claim("a", "old")
        report = score({"runs": [self.run_record]})
        self.assertEqual(report["totals"]["stale"], 1)
        self.assertEqual(report["totals"]["missed"], 1)
        self.assertEqual(report["precision"], 0)
        self.assertEqual(report["recall"], 0)

    def test_duplicate_root_and_timeout_remain_visible(self):
        self.claim("a", "current")
        self.claim("b", "current")
        report = score({"runs": [self.run_record]})
        self.assertEqual(report["totals"]["accepted"], 1)
        self.assertEqual(report["totals"]["duplicates"], 1)
        self.assertEqual(report["statuses"], {"timed_out": 1})
        self.assertEqual(report["precision"], 1)
        self.assertEqual(report["unique_accepted_per_claim"], 0.5)
        self.assertEqual(report["duplicate_claim_rate"], 0.5)
        timing = report["time_to_reviewed_evidence"]
        self.assertEqual(timing["runs_with_accepted_evidence_without_timing"], 1)
        self.assertEqual(timing["runs_without_accepted_evidence"], 0)

    def test_unknown_evidence_is_rejected(self):
        self.claim("a", "unregistered")
        with self.assertRaisesRegex(ValueError, "unknown reviewed evidence"):
            score({"runs": [self.run_record]})

    def test_family_and_timing_keep_incomplete_runs_visible(self):
        self.run_record["family"] = "authorization"
        self.run_record["seconds_to_reviewed_evidence"] = 4
        self.claim("a", "current")
        incomplete = {
            **self.run_record,
            "run_id": "run-2",
            "family": "configuration",
            "status": "incomplete",
            "claims": [],
            "seconds_to_reviewed_evidence": None,
        }
        report = score({"runs": [self.run_record, incomplete]})
        self.assertEqual(report["by_family"]["authorization"]["recall"], 1)
        self.assertEqual(report["by_family"]["configuration"]["recall"], 0)
        self.assertIsNone(report["by_family"]["configuration"]["precision"])
        self.assertEqual(report["time_to_reviewed_evidence"], {
            "median_observed_seconds": 4,
            "runs_with_timing": 1,
            "runs_without_timing": 1,
            "runs_with_accepted_evidence_without_timing": 0,
            "runs_without_accepted_evidence": 1,
        })

    def test_participant_scores_preserve_stale_claims_and_run_status(self):
        self.run_record.update(
            participant="alphacode", status="completed", seconds_to_reviewed_evidence=7
        )
        self.claim("a", "current")
        human = {
            **self.run_record,
            "run_id": "run-2",
            "participant": "human-reviewer",
            "status": "timed_out",
            "seconds_to_reviewed_evidence": None,
            "claims": [{**self.run_record["claims"][0], "evidence_refs": ["old"]}],
        }
        participants = score({"runs": [self.run_record, human]})["by_participant"]
        self.assertEqual(participants["alphacode"]["precision"], 1)
        self.assertEqual(participants["human-reviewer"]["precision"], 0)
        self.assertEqual(participants["human-reviewer"]["totals"]["stale"], 1)
        self.assertEqual(participants["human-reviewer"]["statuses"], {"timed_out": 1})
        self.assertEqual(participants["alphacode"]["time_to_reviewed_evidence"], {
            "median_observed_seconds": 7,
            "runs_with_timing": 1,
            "runs_without_timing": 0,
            "runs_with_accepted_evidence_without_timing": 0,
            "runs_without_accepted_evidence": 0,
        })
        self.assertEqual(participants["human-reviewer"]["time_to_reviewed_evidence"], {
            "median_observed_seconds": None,
            "runs_with_timing": 0,
            "runs_without_timing": 1,
            "runs_with_accepted_evidence_without_timing": 0,
            "runs_without_accepted_evidence": 1,
        })

    def test_invalid_array_is_not_scored_as_empty(self):
        self.run_record["claims"] = {}
        with self.assertRaisesRegex(ValueError, "claims must be an array"):
            score({"runs": [self.run_record]})
        with self.assertRaisesRegex(ValueError, "runs must be an array"):
            score({"runs": {}})

    def test_participant_design_compares_case_counts_and_budgets(self):
        self.run_record.update(participant="alphacode", status="completed")
        other = {**self.run_record, "run_id": "run-2", "participant": "reviewer"}
        extra = {**other, "run_id": "run-3"}
        self.assertTrue(score({"runs": [self.run_record, other]})[
            "participant_design"
        ]["matched_case_counts"])
        for mismatched in ([other, extra], [{**other, "budget_seconds": 60}]):
            with self.subTest(mismatched=mismatched):
                self.assertFalse(score({"runs": [self.run_record, *mismatched]})[
                    "participant_design"
                ]["matched_case_counts"])
        extra.pop("participant")
        self.assertEqual(score({"runs": [self.run_record, other, extra]})["participant_design"], {
            "matched_case_counts": None,
            "labeled_participants": 2,
            "unlabeled_runs": 1,
        })
