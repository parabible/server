#!/usr/bin/env python3
"""Small reproducible API benchmark runner for local Parabible servers."""

from __future__ import annotations

import argparse
import json
import statistics
import sys
import time
from dataclasses import dataclass
from typing import Iterable
from urllib.parse import parse_qs, urlencode, urljoin, urlparse
from urllib.request import Request, urlopen


@dataclass(frozen=True)
class Case:
    label: str
    path: str
    allow_unknown_editions: bool = False


@dataclass
class Sample:
    status: int
    size: int
    elapsed_ms: float


def encoded_query(path: str, **params: str) -> str:
    return f"{path}?{urlencode(params, doseq=False)}"


CASES = [
    Case("health", "/health"),
    Case("openapi", "/api-doc/openapi.json"),
    Case("editions", "/v1/editions"),
    Case("resources", "/v1/resources"),
    Case("note", "/v1/notes/bible.sblgnt/1"),
    Case("token", "/v1/editions/bible.sblgnt/tokens/2217"),
    Case("token_lexicon", "/v1/editions/bible.sblgnt/tokens/2217?include=lexicon"),
    Case("af_space_ref", encoded_query("/v1/text", ref="Hermas 1 1 1", editions="af.cafe")),
    Case("af_dotted_ref", encoded_query("/v1/text", ref="Hermas 1.1.1", editions="af.cafe")),
    Case("job_2_lxx_bhsa_jps", encoded_query("/v1/text", ref="JOB 2", editions="bible.rahlfs_lxx,bible.bhsa,bible.jps")),
    Case("job_2_9a_lxx_bhsa_jps", encoded_query("/v1/text", ref="JOB 2:9a", editions="bible.rahlfs_lxx,bible.bhsa,bible.jps")),
    Case("exo_lxx_bhsa", encoded_query("/v1/text", ref="EXO 20:13-15", editions="bible.rahlfs_lxx,bible.bhsa")),
    Case("exo_bhsa_lxx", encoded_query("/v1/text", ref="EXO 20:13-15", editions="bible.bhsa,bible.rahlfs_lxx")),
    Case(
        "search_lexeme",
        "/v1/search?"
        + urlencode(
            {
                "editions": "bible.sblgnt",
                "page": "0",
                "pageSize": "10",
                "scope": "verse",
                "range": "nt",
                "t.0.features.lexeme": "λόγος",
            }
        ),
    ),
    Case(
        "search_pos_sentence",
        "/v1/search?"
        + urlencode(
            {
                "editions": "bible.sblgnt",
                "page": "0",
                "pageSize": "10",
                "scope": "sentence",
                "range": "nt",
                "t.0.features.part_of_speech": "verb",
                "t.1.features.part_of_speech": "noun",
            }
        ),
    ),
    Case("invalid_short_slugs", encoded_query("/v1/text", ref="EXO 20:13-15", editions="lxx,bhsa"), allow_unknown_editions=True),
]


def fetch(base_url: str, path: str) -> Sample:
    url = urljoin(base_url.rstrip("/") + "/", path.lstrip("/"))
    request = Request(url, headers={"User-Agent": "parabible-benchmark/1"})
    start = time.perf_counter()
    try:
        with urlopen(request, timeout=30) as response:
            body = response.read()
            status = response.status
    except Exception as exc:
        # urllib raises for 4xx/5xx but exposes response details on HTTPError.
        response = getattr(exc, "fp", None)
        status = getattr(exc, "code", 0)
        body = response.read() if response is not None else str(exc).encode()
    elapsed_ms = (time.perf_counter() - start) * 1000
    return Sample(status=status, size=len(body), elapsed_ms=elapsed_ms)


def get_valid_editions(base_url: str) -> set[str]:
    url = urljoin(base_url.rstrip("/") + "/", "v1/editions")
    with urlopen(Request(url, headers={"User-Agent": "parabible-benchmark/1"}), timeout=30) as response:
        body = json.loads(response.read().decode("utf-8"))
    return {edition["slug"] for edition in body.get("editions", [])}


def editions_in_path(path: str) -> set[str]:
    parsed = urlparse(path)
    found: set[str] = set()
    params = parse_qs(parsed.query)
    for value in params.get("editions", []):
        found.update(part.strip().lower() for part in value.split(",") if part.strip())
    for value in params.get("edition_slug", []):
        if value.strip():
            found.add(value.strip().lower())

    parts = [part for part in parsed.path.split("/") if part]
    if len(parts) >= 4 and parts[:2] == ["v1", "editions"]:
        found.add(parts[2].lower())
    return found


def validate_cases(cases: Iterable[Case], valid_editions: set[str]) -> None:
    errors: list[str] = []
    for case in cases:
        if case.allow_unknown_editions:
            continue
        unknown = sorted(editions_in_path(case.path) - valid_editions)
        if unknown:
            errors.append(f"{case.label}: unknown edition slug(s): {', '.join(unknown)}")
    if errors:
        raise SystemExit("Benchmark cases contain invalid edition slugs:\n" + "\n".join(errors))


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    if len(values) == 1:
        return values[0]
    index = (len(values) - 1) * p
    lower = int(index)
    upper = min(lower + 1, len(values) - 1)
    weight = index - lower
    return values[lower] * (1 - weight) + values[upper] * weight


def run_case(base_url: str, case: Case, warmups: int, runs: int) -> None:
    full_url = urljoin(base_url.rstrip("/") + "/", case.path.lstrip("/"))
    print(f"\n{case.label}")
    print(f"  {full_url}")

    for _ in range(warmups):
        fetch(base_url, case.path)

    samples = [fetch(base_url, case.path) for _ in range(runs)]
    times = sorted(sample.elapsed_ms for sample in samples)
    statuses = sorted({sample.status for sample in samples})
    sizes = [sample.size for sample in samples]
    print(
        "  status={statuses} bytes={min_bytes}-{max_bytes} "
        "min={min_ms:.1f}ms p50={p50:.1f}ms p95={p95:.1f}ms max={max_ms:.1f}ms".format(
            statuses=",".join(str(status) for status in statuses),
            min_bytes=min(sizes),
            max_bytes=max(sizes),
            min_ms=min(times),
            p50=statistics.median(times),
            p95=percentile(times, 0.95),
            max_ms=max(times),
        )
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--base-url", default="http://localhost:3000")
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--runs", type=int, default=10)
    args = parser.parse_args()

    valid_editions = get_valid_editions(args.base_url)
    validate_cases(CASES, valid_editions)
    print(f"Loaded {len(valid_editions)} edition slugs from /v1/editions")

    for case in CASES:
        run_case(args.base_url, case, args.warmups, args.runs)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
