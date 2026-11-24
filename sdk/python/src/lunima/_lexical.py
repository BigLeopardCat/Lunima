import re


def terms(text: str) -> list[str]:
    """Split Unicode words and index Han runs as overlapping character pairs."""
    tokens: list[str] = []
    for i, part in enumerate(re.split(r"([\u3400-\u4dbf\u4e00-\u9fff]+)", text.casefold())):
        if i % 2:
            tokens.extend(part[j : j + 2] for j in range(max(1, len(part) - 1)))
        else:
            tokens.extend(re.findall(r"[^\W_]+", part))
    return tokens
