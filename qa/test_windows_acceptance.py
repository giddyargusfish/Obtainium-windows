"""Report-contract tests. Runs without Cargo, Wine, or Windows tools."""
import importlib.util
from pathlib import Path
from types import SimpleNamespace
import unittest

SPEC = importlib.util.spec_from_file_location("runner", Path(__file__).with_name("windows-acceptance.py"))
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)


class EvidenceTests(unittest.TestCase):
    def test_runtime_rows_start_unrun_in_all_modes(self):
        for build_only, font in ((True, None), (False, None), (False, "fixture.ttf")):
            steps = runner.empty_runtime_steps(SimpleNamespace(build_only=build_only, material_font=font))
            self.assertEqual(len(steps), sum(map(len, (runner.INTEGRATIONS, runner.DESKTOP_CASES,
                                                     runner.MATERIAL_POLICY, runner.MATERIAL_GUI))))
            self.assertTrue(all(row["status"] == "Not run" for row in steps.values()))
            self.assertIn("appearance", steps)
            self.assertIn("material_view", steps)
            self.assertIn("material_library", steps)
            self.assertIn("backup_review", steps)
            self.assertIn("translation", steps)
            self.assertEqual(steps["material_view"].get("reason"), "Build only" if build_only else None)
            self.assertEqual(steps["material-apps-light"].get("reason"), "Build only" if build_only else
                             (None if font else "Material GUI requires --material-font"))

    def test_empty_failed_ambiguous_or_nonzero_cannot_pass(self):
        passed = "test result: ok. 3 passed; 0 failed; 1 ignored;"
        self.assertEqual(runner.command_summary(0, passed, True),
                         {"status": "Pass", "exit_code": 0, "passed": 3, "failed": 0, "ignored": 1})
        for code, result in ((0, ""), (0, passed.replace("3 passed", "0 passed")),
                             (0, passed.replace("ok.", "FAILED.")), (0, passed + "\n" + passed),
                             (101, passed), (0, passed.replace("0 failed", "1 failed"))):
            self.assertEqual(runner.command_summary(code, result, True)["status"], "Fail")
        self.assertEqual(runner.command_summary(0, "", False), {"status": "Pass", "exit_code": 0})


if __name__ == "__main__":
    unittest.main()
