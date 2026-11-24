"""Exercise documented retry evidence without calling a provider."""

import unittest
from email.utils import formatdate

from tau2_lunima.rate_limit import classify_limit, cooldown_deadline


class RateLimitTest(unittest.TestCase):
    def test_short_cooldown_needs_recognized_code_and_positive_bounded_retry_after(self):
        now = 1795538091
        for fields, header in (
            ({}, "5"),
            ({"code": "rate_limit_exceeded"}, None),
            ({"code": "rate_limit_exceeded"}, "0"),
            ({"code": "rate_limit_exceeded"}, "61"),
            ({"code": "rate_limit_exceeded"}, "NaN"),
            ({"code": "unknown"}, "5"),
        ):
            with self.subTest(fields=fields, header=header):
                stop = classify_limit(fields, {"Retry-After": header} if header else {}, now)
                self.assertIsNone(cooldown_deadline(stop))
        stop = classify_limit(
            {"code": "rate_limit_exceeded"},
            {"retry-after": formatdate(now + 12, usegmt=True)},
            now,
        )
        self.assertEqual(stop["retry_after_seconds"], 12)
        self.assertEqual(cooldown_deadline(stop), now + 12)

    def test_quota_wins_over_transient_code_and_missing_reset_stays_unknown(self):
        stop = classify_limit(
            {"code": "rate_limit_exceeded"}, {}, 100, exhausted=["weekly", "monthly"]
        )
        self.assertEqual(stop["reason"], "quota")
        self.assertIsNone(stop["retry_not_before"])
        self.assertEqual(stop["exhausted_windows"], ["weekly", "monthly"])
        self.assertIsNone(cooldown_deadline(stop))
