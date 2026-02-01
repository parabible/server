#!/bin/bash
# Benchmark search API performance

API_BASE="${API_BASE:-http://localhost:3000}"
EDITIONS="${EDITIONS:-bible.sblgnt}"
ITERATIONS=5

# Test cases matching the old API example
# Format: t.{n}.features.{field}=value, t.{n}.inverted=true
declare -a TESTS=(
    # Inverted term (אֱלֹהִים NOT present) + positive term (דבר piel) - matches old API example
    "t.0.inverted=true&t.0.features.lexeme=אֱלֹהִים&t.1.features.lexeme=דבר&t.1.features.stem=piel&scope=parallel"
    # Simple single term - lexeme search
    "t.0.features.lexeme=דבר&scope=clause"
    # Two positive terms - part of speech
    "t.0.features.part_of_speech=verb&t.1.features.part_of_speech=noun&scope=sentence"
    # Range-limited search
    "t.0.features.lexeme=λόγος&scope=verse&range=nt"
)

echo "Benchmarking search API at $API_BASE"
echo "Editions: $EDITIONS"
echo "=================================="

for test in "${TESTS[@]}"; do
    echo ""
    echo "Test: ${test:0:70}..."

    total_time=0
    for i in $(seq 1 $ITERATIONS); do
        # Use curl with timing (outputs time in seconds, convert to ms)
        time_ms=$(curl -s -o /dev/null -w "%{time_total}" \
            "$API_BASE/v1/search?editions=$EDITIONS&$test&page=0&pageSize=20" | \
            awk '{printf "%.0f", $1 * 1000}')
        total_time=$((total_time + time_ms))
        echo "  Run $i: ${time_ms}ms"
    done

    avg=$((total_time / ITERATIONS))
    echo "  Average: ${avg}ms"
done
