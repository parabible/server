#!/usr/bin/env bash
# Benchmark search API performance across common, broad, empty, and pathological cases.

API_BASE="${API_BASE:-http://localhost:3000}"
ITERATIONS="${ITERATIONS:-5}"
WARMUPS="${WARMUPS:-1}"
PAGE="${PAGE:-0}"
PAGE_SIZE="${PAGE_SIZE:-100}"
REQUEST_TIMEOUT="${REQUEST_TIMEOUT:-30}"
REQUEST_RETRIES="${REQUEST_RETRIES:-1}"
TEST_FILTER="${TEST_FILTER:-}"
EXPECTED_FILE="${EXPECTED_FILE:-$(dirname "$0")/benchmark_search_expected.tsv}"
STRICT_EXPECTED="${STRICT_EXPECTED:-1}"
UPDATE_EXPECTED="${UPDATE_EXPECTED:-0}"
PYTHON_BIN="${PYTHON_BIN:-python3}"

if [ "$UPDATE_EXPECTED" = "1" ] && [ -n "$TEST_FILTER" ]; then
    echo "UPDATE_EXPECTED=1 must run without TEST_FILTER so the expected-results fixture stays complete." >&2
    exit 2
fi

# Useful known-valid edition groups. Keep these as explicit slugs so the
# benchmark does not accidentally measure invalid-edition errors.
BIBLE_WIDE_EDITIONS="bible.bhsa,bible.jps,bible.rahlfs_lxx,bible.brenton,bible.sblgnt,bible.net,bible.bsb,bible.ult,bible.ust"
GREEK_WIDE_EDITIONS="bible.sblgnt,bible.net,bible.rahlfs_lxx,bible.brenton,bible.bsb,bible.ult"
HEBREW_WIDE_EDITIONS="bible.bhsa,bible.jps"
LXX_EDITIONS="bible.rahlfs_lxx,bible.brenton"

# Format:
#   category|label|editions|query string
#
# Query strings should include scope/range/search terms only. The script appends
# page and pageSize. Encode spaces in range values as %20 and commas as %2C.
declare -a TESTS=(
    # Baseline cases that have been useful for regression tracking.
    "baseline|hebrew_parallel_inverted|bible.bhsa,bible.jps|t.0.inverted=true&t.0.features.lexeme=אֱלֹהִים&t.1.features.lexeme=דבר&t.1.features.stem=piel&scope=parallel"
    "baseline|hebrew_clause_lexeme|bible.bhsa|t.0.features.lexeme=דבר&scope=clause"
    "baseline|greek_sentence_pos|bible.sblgnt|t.0.features.part_of_speech=verb&t.1.features.part_of_speech=noun&scope=sentence"
    "baseline|greek_verse_lexeme_nt|bible.sblgnt|t.0.features.lexeme=λόγος&scope=verse&range=nt"
    "baseline|number_sg_multiples_parallel|bible.bhsa,bible.sblgnt|t.0.features.number=sg&t.1.features.number=sg&t.2.features.number=sg&t.3.features.number=sg&t.4.features.number=sg&t.5.features.number=sg&t.6.features.number=sg&t.7.features.number=sg&t.8.features.number=sg&t.9.features.number=sg&t.10.features.number=sg&scope=parallel"
    "baseline|number_sg_multiples_verse|bible.bhsa,bible.sblgnt|t.0.features.number=sg&t.1.features.number=sg&t.2.features.number=sg&t.3.features.number=sg&t.4.features.number=sg&t.5.features.number=sg&t.6.features.number=sg&t.7.features.number=sg&t.8.features.number=sg&t.9.features.number=sg&t.10.features.number=sg&scope=verse"
    "baseline|pathological_parallel|bible.bhsa,bible.sblgnt|t.0.features.number=sg&t.1.features.number=pl&t.2.features.part_of_speech=noun&t.3.features.part_of_speech=verb&t.4.features.part_of_speech=prep&t.5.features.part_of_speech=ptcl&t.6.features.part_of_speech=art&t.7.features.person=1&t.8.features.person=2&t.9.features.person=3&t.10.features.gender=masc&scope=parallel"

    # Scope coverage.
    "scope|phrase_hebrew_lexeme_stem|bible.bhsa|t.0.features.lexeme=דבר&t.0.features.stem=piel&scope=phrase&range=ot"
    "scope|clause_greek_pos_case|bible.sblgnt|t.0.features.part_of_speech=noun&t.0.features.case=nom&scope=clause&range=nt"
    "scope|sentence_hebrew_gender_number|bible.bhsa|t.0.features.gender=masc&t.0.features.number=sg&t.1.features.part_of_speech=verb&scope=sentence&range=ot"
    "scope|verse_greek_case_number|bible.sblgnt|t.0.features.case=nom&t.0.features.number=sg&scope=verse&range=nt"
    "scope|parallel_greek_lexeme_wide|$GREEK_WIDE_EDITIONS|t.0.features.lexeme=λόγος&scope=parallel&range=bible"

    # Corpus and passage/chapter range filters.
    "range|nt_greek_lexeme|bible.sblgnt|t.0.features.lexeme=λόγος&scope=verse&range=nt"
    "range|ot_hebrew_lexeme|$HEBREW_WIDE_EDITIONS|t.0.features.lexeme=דבר&scope=parallel&range=ot"
    "range|matt_5_7_sentence|bible.sblgnt,bible.net|t.0.features.part_of_speech=verb&t.1.features.part_of_speech=noun&scope=sentence&range=Matt%205-7"
    "range|gen_1_2_clause|bible.bhsa,bible.jps|t.0.features.part_of_speech=noun&t.1.features.part_of_speech=verb&scope=clause&range=GEN%201-2"
    "range|psa_51_parallel_wide|$BIBLE_WIDE_EDITIONS|t.0.features.part_of_speech=noun&scope=parallel&range=PSA%2051"
    "range|union_ot_and_matt|$BIBLE_WIDE_EDITIONS|t.0.features.part_of_speech=verb&scope=verse&range=ot%2CMatt%205-7"
    "range|dc_lxx_parallel_lexeme|$LXX_EDITIONS|t.0.features.lexeme=λόγος&scope=parallel&range=dc"
    "range|af_expected_empty_word_data|af.cafe|t.0.features.part_of_speech=noun&scope=verse&range=af"

    # Feature combinations inside single terms and across multiple terms.
    "features|hebrew_lexeme_stem_clause|bible.bhsa|t.0.features.lexeme=דבר&t.0.features.stem=piel&scope=clause&range=ot"
    "features|hebrew_gender_number_person_parallel|bible.bhsa|t.0.features.gender=masc&t.1.features.number=sg&t.2.features.person=3&scope=parallel&range=ot"
    "features|greek_pos_case_number_phrase|bible.sblgnt|t.0.features.part_of_speech=noun&t.0.features.case=nom&t.0.features.number=sg&scope=phrase&range=nt"
    "features|greek_case_mix_sentence|bible.sblgnt|t.0.features.case=nom&t.1.features.case=acc&t.2.features.part_of_speech=verb&scope=sentence&range=nt"
    "features|lxx_greek_lexeme_pos_parallel|$LXX_EDITIONS|t.0.features.lexeme=λόγος&t.1.features.part_of_speech=noun&scope=parallel&range=bible"

    # Inversions, including cases that still return results and cases that narrow hard.
    "inversion|greek_sentence_verb_noun_without_ptcl|bible.sblgnt|t.0.features.part_of_speech=verb&t.1.features.part_of_speech=noun&t.2.inverted=true&t.2.features.part_of_speech=ptcl&scope=sentence&range=nt"
    "inversion|hebrew_verse_davar_without_elohim|bible.bhsa|t.0.features.lexeme=דבר&t.1.inverted=true&t.1.features.lexeme=אֱלֹהִים&scope=verse&range=ot"
    "inversion|parallel_davar_piel_without_elohim|bible.bhsa,bible.jps|t.0.features.lexeme=דבר&t.0.features.stem=piel&t.1.inverted=true&t.1.features.lexeme=אֱלֹהִים&scope=parallel&range=ot"
    "inversion|greek_parallel_logos_without_article|$GREEK_WIDE_EDITIONS|t.0.features.lexeme=λόγος&t.1.inverted=true&t.1.features.part_of_speech=art&scope=parallel&range=nt"

    # Wide display-edition hydration.
    "wide|wide_hebrew_parallel_all_bible_editions|$BIBLE_WIDE_EDITIONS|t.0.features.lexeme=דבר&scope=parallel&range=bible"
    "wide|wide_greek_sentence_all_greek_editions|$GREEK_WIDE_EDITIONS|t.0.features.part_of_speech=verb&t.1.features.part_of_speech=noun&scope=sentence&range=bible"
    "wide|wide_lxx_dc_with_english_display|bible.rahlfs_lxx,bible.brenton,bible.net|t.0.features.lexeme=λόγος&scope=parallel&range=dc"

    # Edition order must not change what a range selects: the range is resolved
    # over every requested edition, and the primary edition only decides ordering
    # and versification. These pairs must report the same total_results.
    "ordering|ot_range_nt_primary_parallel|bible.sblgnt,bible.net,bible.bhsa|t.0.features.lexeme=שָׁמַיִם&scope=parallel&range=ot"
    "ordering|ot_range_ot_primary_parallel|bible.bhsa,bible.net,bible.sblgnt|t.0.features.lexeme=שָׁמַיִם&scope=parallel&range=ot"
    "ordering|nt_range_ot_primary_parallel|bible.bhsa,bible.net,bible.sblgnt|t.0.features.lexeme=λόγος&scope=parallel&range=nt"
    "ordering|nt_range_nt_primary_parallel|bible.sblgnt,bible.net,bible.bhsa|t.0.features.lexeme=λόγος&scope=parallel&range=nt"
    "ordering|bible_range_nt_primary_greek_wide|$GREEK_WIDE_EDITIONS|t.0.features.lexeme=λόγος&scope=parallel&range=bible"
    "ordering|bible_range_lxx_primary_greek_wide|bible.rahlfs_lxx,bible.brenton,bible.sblgnt,bible.net,bible.bsb,bible.ult|t.0.features.lexeme=λόγος&scope=parallel&range=bible"

    # searchEditions widens the search past the display editions. Display
    # editions still order and hydrate; matches from undisplayed editions
    # arrive as rows with no highlights and hidden_match_editions set.
    "search_editions|all_greek_lexeme_english_hebrew_display|bible.net,bible.bhsa|t.0.features.lexeme=λόγος&scope=verse&searchEditions=all"
    "search_editions|all_parallel_hidden_lxx_matches|bible.net,bible.sblgnt|t.0.features.lexeme=λόγος&scope=parallel&searchEditions=all"
    "search_editions|all_dc_rows_no_display_edition_covers|bible.net|t.0.features.lexeme=λόγος&scope=verse&range=dc&searchEditions=all"
    "search_editions|explicit_lxx_only_english_display|bible.net|t.0.features.lexeme=λόγος&scope=verse&searchEditions=bible.rahlfs_lxx"
    # Same total and payload as baseline/greek_verse_lexeme_nt: nothing but
    # bible.sblgnt has NT tokens, so widening changes nothing.
    "search_editions|all_matches_selected_when_nothing_else_covers|bible.sblgnt|t.0.features.lexeme=λόγος&scope=verse&range=nt&searchEditions=all"

    # Valid requests that should usually produce empty result sets.
    "expected_empty|greek_lexeme_in_hebrew_editions|$HEBREW_WIDE_EDITIONS|t.0.features.lexeme=λόγος&scope=verse&range=ot"
    "expected_empty|hebrew_lexeme_in_nt_editions|bible.sblgnt,bible.net|t.0.features.lexeme=דבר&scope=parallel&range=nt"
    "expected_empty|nt_range_with_ot_primary|$HEBREW_WIDE_EDITIONS|t.0.features.lexeme=דבר&scope=parallel&range=nt"
    "expected_empty|dc_range_with_nt_primary|bible.sblgnt|t.0.features.lexeme=λόγος&scope=parallel&range=dc"
)

declare -A EXPECTED_STATUS=()
declare -A EXPECTED_TOTAL=()
declare -A EXPECTED_RETURNED=()
declare -A EXPECTED_BYTES=()
declare -A EXPECTED_SHA256=()
declare -A EXPECTED_EDITION_COUNTS=()
declare -A EXPECTED_CONTENT_TYPE_COUNTS=()
declare -A EXPECTED_TEMP_COUNTS=()

load_expected_results() {
    local file="$1"
    if [ ! -f "$file" ]; then
        return
    fi

    local case_key expected_status expected_total expected_returned expected_bytes expected_sha256 expected_edition_counts expected_content_type_counts expected_temp_counts _note
    while IFS=$'\t' read -r case_key expected_status expected_total expected_returned expected_bytes expected_sha256 expected_edition_counts expected_content_type_counts expected_temp_counts _note; do
        if [ -z "$case_key" ] || [[ "$case_key" == \#* ]]; then
            continue
        fi
        EXPECTED_STATUS["$case_key"]="$expected_status"
        EXPECTED_TOTAL["$case_key"]="$expected_total"
        EXPECTED_RETURNED["$case_key"]="$expected_returned"
        EXPECTED_BYTES["$case_key"]="$expected_bytes"
        EXPECTED_SHA256["$case_key"]="$expected_sha256"
        EXPECTED_EDITION_COUNTS["$case_key"]="$expected_edition_counts"
        EXPECTED_CONTENT_TYPE_COUNTS["$case_key"]="$expected_content_type_counts"
        EXPECTED_TEMP_COUNTS["$case_key"]="$expected_temp_counts"
    done < "$file"
}

extract_response_fingerprint() {
    local body_file="$1"
    "$PYTHON_BIN" - "$body_file" <<'PY'
from collections import Counter
from pathlib import Path
import hashlib
import json
import sys

raw = Path(sys.argv[1]).read_bytes()
response_bytes = len(raw)

try:
    payload = json.loads(raw)
except Exception:
    print(f"n/a\tn/a\t{response_bytes}\tn/a\t-\t-")
    raise SystemExit(0)

canonical = json.dumps(
    payload,
    ensure_ascii=False,
    separators=(",", ":"),
    sort_keys=True,
).encode("utf-8")
response_sha256 = hashlib.sha256(canonical).hexdigest()

total = payload.get("total_results", "n/a")
results = payload.get("results", [])
returned = len(results) if isinstance(results, list) else "n/a"

edition_counts = Counter()
content_type_counts = Counter()
temp_counts = Counter()
if isinstance(results, list):
    for result in results:
        if not isinstance(result, dict):
            continue
        editions = result.get("editions", [])
        if not isinstance(editions, list):
            continue
        for edition_content in editions:
            if not isinstance(edition_content, dict):
                continue
            edition = edition_content.get("edition")
            content_type = edition_content.get("type")
            if edition is not None:
                edition_counts[str(edition)] += 1
            if content_type is not None:
                content_type_counts[str(content_type)] += 1
            content_json = edition_content.get("content_json")
            if isinstance(content_json, list):
                for item in content_json:
                    if not isinstance(item, dict):
                        continue
                    temp = item.get("temp")
                    if temp is not None:
                        temp_counts[str(temp)] += 1

def format_counts(counter):
    if not counter:
        return "-"
    return ",".join(f"{key}={counter[key]}" for key in sorted(counter))

print(
    "\t".join(
        [
            str(total),
            str(returned),
            str(response_bytes),
            response_sha256,
            format_counts(edition_counts),
            format_counts(content_type_counts),
            format_counts(temp_counts),
        ]
    )
)
PY
}

short_hash() {
    local value="$1"
    if [ "$value" = "n/a" ] || [ -z "$value" ]; then
        printf "%s" "${value:-n/a}"
    else
        printf "%.12s" "$value"
    fi
}

expected_update_file=""
if [ "$UPDATE_EXPECTED" = "1" ]; then
    expected_update_file="$(mktemp)"
    {
        echo "# Expected search benchmark results for scripts/benchmark_search.sh."
        echo "#"
        echo "# Purpose: these values are semantic regression guards, not performance targets."
        echo "# The benchmark still reports timings separately; this fixture catches accidental"
        echo "# changes to result cardinality, returned-page shape, response size/content,"
        echo "# textual-edition hydration, content-type hydration, and hot/warm temp"
        echo "# marker hydration."
        echo "#"
        echo "# response_sha256 is a canonical JSON SHA-256, so it ignores object key order"
        echo "# and whitespace while still catching semantic payload drift."
        echo "#"
        echo "# Columns: case_key<TAB>expected_status<TAB>expected_total_results<TAB>expected_returned_results<TAB>expected_response_bytes<TAB>expected_response_sha256<TAB>expected_edition_counts<TAB>expected_content_type_counts<TAB>expected_temp_counts<TAB>note"
    } > "$expected_update_file"
else
    load_expected_results "$EXPECTED_FILE"
fi

echo "Benchmarking search API at $API_BASE"
echo "Iterations: $ITERATIONS"
echo "Warmups: $WARMUPS"
echo "Requested page: $PAGE"
echo "Requested page size: $PAGE_SIZE"
echo "Request retries on non-200: $REQUEST_RETRIES"
echo "Expected results: $EXPECTED_FILE"
if [ "$UPDATE_EXPECTED" = "1" ]; then
    echo "Expected update mode: on"
fi
if [ -n "$TEST_FILTER" ]; then
    echo "Filter: $TEST_FILTER"
fi
echo "=================================="

declare -a SUMMARY=()
executed_count=0
expectation_failures=0

for row in "${TESTS[@]}"; do
    IFS='|' read -r category label editions test <<< "$row"
    case_key="$category/$label"

    if [ -n "$TEST_FILTER" ] && [[ "$case_key $editions $test" != *"$TEST_FILTER"* ]]; then
        continue
    fi

    executed_count=$((executed_count + 1))
    url="$API_BASE/v1/search?editions=$editions&$test&page=$PAGE&pageSize=$PAGE_SIZE"

    echo ""
    echo "Test: $case_key"
    echo "  Editions: $editions"
    echo "  Query: ${test:0:120}..."

    for warmup in $(seq 1 "$WARMUPS"); do
        curl -sS -o /dev/null --max-time "$REQUEST_TIMEOUT" "$url" || true
    done

    total_time=0
    success_count=0
    min_time=
    max_time=0
    first_status=
    observed_total=
    observed_returned=
    observed_bytes=
    observed_sha256=
    observed_edition_counts=
    observed_content_type_counts=
    observed_temp_counts=
    body_file="$(mktemp)"
    for i in $(seq 1 "$ITERATIONS"); do
        attempt=0
        while :; do
            result=$(curl -sS -o "$body_file" --max-time "$REQUEST_TIMEOUT" -w "%{http_code} %{time_total}" "$url")
            status=${result%% *}
            seconds=${result##* }
            time_ms=$(awk -v seconds="$seconds" 'BEGIN {printf "%.0f", seconds * 1000}')

            if [ "$status" = "200" ] || [ "$attempt" -ge "$REQUEST_RETRIES" ]; then
                break
            fi

            attempt=$((attempt + 1))
            echo "  Run $i retry $attempt: ${time_ms}ms status=$status"
            sleep 0.05
        done
        if [ -z "$first_status" ]; then
            first_status="$status"
        fi

        if [ "$status" = "200" ]; then
            if [ -z "$observed_total" ]; then
                IFS=$'\t' read -r observed_total observed_returned observed_bytes observed_sha256 observed_edition_counts observed_content_type_counts observed_temp_counts < <(extract_response_fingerprint "$body_file")
            fi
            total_time=$((total_time + time_ms))
            success_count=$((success_count + 1))
            if [ -z "$min_time" ] || [ "$time_ms" -lt "$min_time" ]; then
                min_time=$time_ms
            fi
            if [ "$time_ms" -gt "$max_time" ]; then
                max_time=$time_ms
            fi
            echo "  Run $i: ${time_ms}ms status=$status"
        else
            echo "  Run $i: ${time_ms}ms status=$status (excluded from average)"
        fi
    done
    if [ "$success_count" -eq 0 ] && [ -z "$observed_bytes" ]; then
        IFS=$'\t' read -r observed_total observed_returned observed_bytes observed_sha256 observed_edition_counts observed_content_type_counts observed_temp_counts < <(extract_response_fingerprint "$body_file")
    fi
    rm -f "$body_file"

    observed_status="$first_status"
    if [ "$success_count" -gt 0 ]; then
        observed_status="200"
    fi

    if [ "$success_count" -gt 0 ]; then
        avg=$((total_time / success_count))
        echo "  Average: ${avg}ms over $success_count successful run(s) (min=${min_time}ms max=${max_time}ms)"
    else
        echo "  Average: n/a (no successful runs)"
        avg="n/a"
        min_time="n/a"
        max_time="n/a"
    fi

    guard_status="unchecked"
    if [ "$UPDATE_EXPECTED" = "1" ]; then
        {
            printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n" \
                "$case_key" \
                "${observed_status:-n/a}" \
                "${observed_total:-n/a}" \
                "${observed_returned:-n/a}" \
                "${observed_bytes:-n/a}" \
                "${observed_sha256:-n/a}" \
                "${observed_edition_counts:--}" \
                "${observed_content_type_counts:--}" \
                "${observed_temp_counts:--}" \
                "generated from ${API_BASE} page=${PAGE} pageSize=${PAGE_SIZE}"
        } >> "$expected_update_file"
        guard_status="updated"
    elif [ -n "${EXPECTED_STATUS[$case_key]:-}" ]; then
        expected_status="${EXPECTED_STATUS[$case_key]}"
        expected_total="${EXPECTED_TOTAL[$case_key]}"
        expected_returned="${EXPECTED_RETURNED[$case_key]}"
        expected_bytes="${EXPECTED_BYTES[$case_key]}"
        expected_sha256="${EXPECTED_SHA256[$case_key]}"
        expected_edition_counts="${EXPECTED_EDITION_COUNTS[$case_key]}"
        expected_content_type_counts="${EXPECTED_CONTENT_TYPE_COUNTS[$case_key]}"
        expected_temp_counts="${EXPECTED_TEMP_COUNTS[$case_key]}"
        if [ "$observed_status" = "$expected_status" ] \
            && [ "${observed_total:-n/a}" = "$expected_total" ] \
            && [ "${observed_returned:-n/a}" = "$expected_returned" ] \
            && [ "${observed_bytes:-n/a}" = "$expected_bytes" ] \
            && [ "${observed_sha256:-n/a}" = "$expected_sha256" ] \
            && [ "${observed_edition_counts:--}" = "$expected_edition_counts" ] \
            && [ "${observed_content_type_counts:--}" = "$expected_content_type_counts" ] \
            && [ "${observed_temp_counts:--}" = "$expected_temp_counts" ]; then
            guard_status="ok"
        else
            guard_status="FAIL"
            expectation_failures=$((expectation_failures + 1))
            echo "  Expected: status=$expected_status total_results=$expected_total returned=$expected_returned bytes=$expected_bytes sha256=$(short_hash "$expected_sha256")"
            echo "  Observed: status=${observed_status:-n/a} total_results=${observed_total:-n/a} returned=${observed_returned:-n/a} bytes=${observed_bytes:-n/a} sha256=$(short_hash "${observed_sha256:-n/a}")"
            echo "  Expected hydration: editions=$expected_edition_counts content_types=$expected_content_type_counts"
            echo "  Observed hydration: editions=${observed_edition_counts:--} content_types=${observed_content_type_counts:--}"
            echo "  Expected temps: $expected_temp_counts"
            echo "  Observed temps: ${observed_temp_counts:--}"
        fi
    else
        guard_status="missing"
        if [ "$STRICT_EXPECTED" = "1" ]; then
            expectation_failures=$((expectation_failures + 1))
            echo "  Expected: missing fixture row for $case_key"
        fi
    fi

    if [ -n "$observed_total" ]; then
        echo "  Results: total=${observed_total} returned=${observed_returned:-n/a} bytes=${observed_bytes:-n/a} sha256=$(short_hash "${observed_sha256:-n/a}") guard=$guard_status"
        echo "  Hydration: editions=${observed_edition_counts:--} content_types=${observed_content_type_counts:--} temps=${observed_temp_counts:--}"
    else
        echo "  Results: total=n/a returned=n/a guard=$guard_status"
    fi

    SUMMARY+=("$case_key|$avg|$min_time|$max_time|$success_count|$guard_status|${observed_total:-n/a}|${observed_returned:-n/a}|${observed_bytes:-n/a}|$(short_hash "${observed_sha256:-n/a}")")
done

if [ "$UPDATE_EXPECTED" = "1" ]; then
    mv "$expected_update_file" "$EXPECTED_FILE"
    echo ""
    echo "Updated expected-results fixture: $EXPECTED_FILE"
fi

echo ""
echo "=================================="
echo "Summary ($executed_count case(s))"
printf "%-52s %8s %8s %8s %8s %10s %10s %8s %10s %12s\n" "case" "avg" "min" "max" "ok" "guard" "total" "returned" "bytes" "sha256"
for row in "${SUMMARY[@]}"; do
    IFS='|' read -r case_key avg min_time max_time success_count guard_status observed_total observed_returned observed_bytes observed_sha256_short <<< "$row"
    printf "%-52s %8s %8s %8s %8s %10s %10s %8s %10s %12s\n" "$case_key" "$avg" "$min_time" "$max_time" "$success_count" "$guard_status" "$observed_total" "$observed_returned" "$observed_bytes" "$observed_sha256_short"
done

if [ "$expectation_failures" -gt 0 ]; then
    echo ""
    echo "Expected-result guard failures: $expectation_failures" >&2
    exit 1
fi
