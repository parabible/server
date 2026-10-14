#!/usr/bin/env python3
"""Alternate requests to before/after servers; check rows and benchmark responses.

python3 scripts/compare_search_api.py http://127.0.0.1:3031 http://127.0.0.1:3032 \
    --iterations 100 --output /tmp/search-comparison.json
Both servers must use the same artifact snapshot and release profile.
"""
import argparse
from collections import Counter
import copy
import http.client
import json
import re
import statistics
import time
from urllib.parse import urlencode, urlsplit


def cases():
    display = "bible.net,bible.bhsa,bible.rahlfs_lxx,bible.sblgnt"
    elohim = {"t.0.features.lexeme": "אֱלֹהִים", "t.1.features.lexeme": "הַ"}
    pos = {"t.0.features.part_of_speech": "verb", "t.1.features.part_of_speech": "noun"}
    definitions = [
        ("elohim_bhsa", display, "bible.bhsa", "phrase", elohim, None),
        ("elohim_all", display, "all", "phrase", elohim, None),
        ("genesis_41_32", display, "bible.bhsa", "phrase", elohim, "GEN 41:32"),
        ("hebrew_phrase_broad", "bible.bhsa,bible.net", "bible.bhsa", "phrase", {"t.0.features.number": "sg"}, None),
        ("hebrew_clause_broad", display, "bible.bhsa", "clause", pos, None),
        ("greek_sentence_broad", display, "bible.sblgnt", "sentence", pos, None),
        ("sentence_all", display, "all", "sentence", pos, None),
        ("phrase_all", display, "all", "phrase", {"t.0.features.part_of_speech": "noun"}, None),
        ("verse_all", display, "all", "verse", pos, None),
        ("duplicate_terms", display, "bible.bhsa,bible.sblgnt", "verse", {f"t.{i}.features.number": "sg" for i in range(11)}, None),
        ("inverted_phrase", display, "bible.bhsa", "phrase", {"t.0.features.lexeme": "דבר", "t.1.features.lexeme": "אֱלֹהִים", "t.1.inverted": "true"}, None),
        ("range_sentence", display, "all", "sentence", pos, "GEN 1-2"),
        ("alignment_phrase", display, "bible.bhsa", "phrase", {"t.0.features.lexeme_normalized": "שׁמע", "t.0.aligned.lexeme_normalized": "ακουω", "t.0.aligned.edition": "bible.rahlfs_lxx"}, None),
        ("markup_phrase", "bible.net,bible.bsb", "bible.net", "phrase", {"t.0.features.surface": "God"}, None),
        ("hidden_all", "bible.net", "all", "phrase", elohim, None),
        ("parallel_control", display, "all", "parallel", {"t.0.features.lexeme": "λόγος"}, None),
    ]
    for label, editions, searched, scope, terms, passage in definitions:
        for page, size in [(0, 20), (0, 100), (5, 20)]:
            params = dict(terms, editions=editions, searchEditions=searched, scope=scope, page=page, pageSize=size)
            if passage:
                params["range"] = passage
            yield f"{label}/{page}/{size}", "/v1/search?" + urlencode(params)


def markers(payload):
    marked = set()
    for row_index, row in enumerate(payload["results"]):
        for content in row["editions"]:
            for token in content.get("content_json") or []:
                if token.get("temp"):
                    marked.add((row_index, content["edition"], token["id"], token["temp"]))
            for tag in re.findall(r"<[^>]+data-w=\"[^\"]+\"[^>]*>", content.get("content_html") or ""):
                classes = re.search(r'class="([^"]*)"', tag)
                word = re.search(r'data-w="([^"]*)"', tag)
                for marker in (classes[1].split() if classes else []):
                    if marker in ("hot", "warm"):
                        marked.add((row_index, content["edition"], int(word[1]), marker))
    return marked


def without_highlights(payload):
    result = copy.deepcopy(payload)
    for row in result["results"]:
        row.pop("hidden_match_editions", None)
        for content in row["editions"]:
            for token in content.get("content_json") or []:
                token.pop("temp", None)
            if content.get("content_html"):
                content["content_html"] = re.sub(
                    r' class="(hot|warm)(?: ([^"]*))?"',
                    lambda m: f' class="{m[2]}"' if m[2] else "",
                    content["content_html"],
                )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before")
    parser.add_argument("after")
    parser.add_argument("--iterations", type=int, default=100)
    parser.add_argument("--filter", default="")
    parser.add_argument("--output", required=True)
    args = parser.parse_args()
    assert args.iterations > 0
    connections = []
    prefixes = []
    for url in (args.before, args.after):
        parsed = urlsplit(url)
        connection = http.client.HTTPSConnection if parsed.scheme == "https" else http.client.HTTPConnection
        connections.append(connection(parsed.hostname, parsed.port, timeout=60))
        prefixes.append(parsed.path.rstrip("/"))

    def fetch(which, path):
        start = time.perf_counter_ns()
        connections[which].request("GET", prefixes[which] + path)
        response = connections[which].getresponse()
        body = response.read()
        elapsed = (time.perf_counter_ns() - start) / 1e6
        assert response.status == 200, (response.status, body[:500])
        return body, elapsed

    results = []
    try:
        for label, path in cases():
            if args.filter not in label:
                continue
            for _ in range(5):
                for which in (0, 1):
                    fetch(which, path)
            bodies = [fetch(which, path)[0] for which in (0, 1)]
            payloads = [json.loads(body) for body in bodies]
            assert without_highlights(payloads[0]) == without_highlights(payloads[1]), f"{label}: row/content changed"
            old, new = (markers(payload) for payload in payloads)
            assert {m for m in old if m[3] == "hot"} <= new, f"{label}: lost hot tokens"
            assert {(r,e,t) for r,e,t,_ in old} <= {(r,e,t) for r,e,t,_ in new}, f"{label}: lost highlighted tokens"
            samples = [[], []]
            for iteration in range(args.iterations):
                for which in ((0, 1) if iteration % 2 == 0 else (1, 0)):
                    _, elapsed = fetch(which, path)
                    samples[which].append(elapsed)
            row = {"case": label, "total": payloads[0]["total_results"], "rows": len(payloads[0]["results"])}
            for which, name in enumerate(("before", "after")):
                ordered = sorted(samples[which])
                row[name] = {"p50_ms": statistics.median(ordered), "p95_ms": ordered[max(0, (len(ordered)*95+99)//100-1)], "bytes": len(bodies[which]), "markers": dict(Counter(m[3] for m in (old if which == 0 else new)))}
            results.append(row)
            print(json.dumps(row), flush=True)
    finally:
        for connection in connections:
            connection.close()
        with open(args.output, "w") as output:
            json.dump(results, output, indent=2)


if __name__ == "__main__":
    main()
