"""Keep incomplete pairs out of the shared repeated-trial denominator."""

from __future__ import annotations

import unittest

from tau2_lunima.report import matched_repeat_metrics


class ReportTest(unittest.TestCase):
    def test_matched_metrics_require_each_trial_on_both_arms(self):
        upstream = {
            ("a", 0): True,
            ("a", 1): False,
            ("b", 0): False,
            ("b", 1): False,
            ("incomplete", 0): True,
            ("incomplete", 1): True,
        }
        lunima = {
            ("a", 0): True,
            ("a", 1): True,
            ("b", 0): False,
            ("b", 1): True,
            ("incomplete", 0): True,
        }
        metrics = matched_repeat_metrics(
            ["a", "b", "incomplete", "unstarted"], 2, {"upstream": upstream, "lunima": lunima}
        )
        self.assertEqual(
            metrics,
            {
                "eligible_task_count": 2,
                "planned_task_count": 4,
                "eligible_task_ids": ["a", "b"],
                "trials_per_task": 2,
                "metrics_by_arm": {
                    "upstream": {"pass_hat_1": 0.25, "pass_hat_2": 0.0},
                    "lunima": {"pass_hat_1": 0.75, "pass_hat_2": 0.5},
                },
            },
        )
