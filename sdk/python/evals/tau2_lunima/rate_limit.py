"""Classify a provider 429 from documented response evidence."""

from __future__ import annotations

import math
from collections.abc import Mapping
from datetime import timezone
from email.utils import parsedate_to_datetime

MAX_COOLDOWN_SECONDS = 60
TRANSIENT_CODES = {"rate_limit_exceeded", "rate_limited", "too_many_requests"}
QUOTA_CODES = {
    "billing_hard_limit_reached",
    "insufficient_quota",
    "quota_exceeded",
    "subscription_limit",
}


def retry_after(value: str | None, at: float) -> float | None:
    if not isinstance(value, str) or not value or len(value) > 80:
        return None
    text = value.strip()
    try:
        if text.isascii() and text.isdecimal():
            return float(int(text))
        date = parsedate_to_datetime(text)
        if date.tzinfo is None:
            date = date.replace(tzinfo=timezone.utc)
        return max(0, date.timestamp() - at)
    except (OverflowError, TypeError, ValueError):
        return None


def classify_limit(
    error: object,
    headers: Mapping[str, str],
    at: float,
    *,
    exhausted: list[str] | None = None,
) -> dict:
    if not isinstance(error, Mapping):
        error = {}
    codes = [error.get(field) for field in ("code", "type")]
    quota_code = next(
        (code for code in codes if isinstance(code, str) and code in QUOTA_CODES), None
    )
    rate_code = next(
        (code for code in codes if isinstance(code, str) and code in TRANSIENT_CODES), None
    )
    seconds = retry_after(
        next((value for name, value in headers.items() if name.lower() == "retry-after"), None),
        at,
    )
    if exhausted or quota_code:
        reason = "quota"
    elif rate_code and seconds is not None and 0 < seconds <= MAX_COOLDOWN_SECONDS:
        reason = "short_rate_limit"
    else:
        reason = "rate_limit"
    return {
        "status": 429,
        "reason": reason,
        "observed_at": at,
        "provider_code": quota_code or rate_code,
        "retry_after_seconds": seconds,
        "retry_not_before": at + seconds if seconds is not None else None,
        "exhausted_windows": exhausted or [],
    }


def cooldown_deadline(stop: dict | None) -> float | None:
    if not stop or stop.get("reason") != "short_rate_limit" or stop.get("status") != 429:
        return None
    at = stop.get("observed_at")
    until = stop.get("retry_not_before")
    if (
        isinstance(at, (int, float))
        and isinstance(until, (int, float))
        and math.isfinite(at)
        and math.isfinite(until)
        and 0 < until - at <= MAX_COOLDOWN_SECONDS
    ):
        return until
    return None
