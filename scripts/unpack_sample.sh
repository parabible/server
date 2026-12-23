#!/usr/bin/env bash
# Run from the checkout. Optionally supply an already downloaded archive.
set -euo pipefail

release=sample-v1
name=parabible-sample-artifacts.tar.zst
sha256=e5d77b3f2a18f4d86d9c73d976e97a52e2ede7496c66852604cf3102c53ed771
if [[ -e artifacts-sample || -L artifacts-sample ]]; then
    echo "Move artifacts-sample aside first. Running servers may still have its files mapped." >&2
    exit 1
fi
work=$(mktemp -d ./.sample.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
archive=${1:-"$work/$name"}
if [[ $# == 0 ]]; then
    curl --fail --location --show-error --silent --retry 3 --output "$archive" \
        "https://github.com/parabible/artifacts/releases/download/$release/$name"
fi
actual=$(sha256sum < "$archive")
if [[ ${actual%% *} != "$sha256" ]]; then
    echo "Sample checksum mismatch. Expected $sha256" >&2
    exit 1
fi
tar --zstd -xf "$archive" -C "$work"
sample=$work/artifacts-sample
test -s "$sample/MANIFEST.json"
test -s "$sample/NOTICE.md"
for slug in bible.bhsa bible.bsb bible.sblgnt lexicon.bdb lexicon.sdbh lexicon.sdbg; do
    grep -Fxq "$slug" "$sample/editions.txt" || { echo "Missing $slug" >&2; exit 1; }
done
mv -T "$sample" artifacts-sample
