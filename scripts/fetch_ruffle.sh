#!/bin/bash

set -euo pipefail

VERSION="0.8.0"
SHA512="ccdde2d471634ab1f4561754973d1ce45776695a98cf8a604385259a6789fc6742708760225e2e58e74fc06f8ba14ff826eb8d0273de723b682db8224934420b"

DESTINATION="$(dirname "$0")/../server/static/ruffle"

TEMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TEMP_DIR"' EXIT

curl -fsSL -o "$TEMP_DIR/ruffle.tgz" "https://registry.npmjs.org/@ruffle-rs/ruffle/-/ruffle-$VERSION.tgz"
echo "$SHA512  $TEMP_DIR/ruffle.tgz" | sha512sum --check --quiet

tar -xzf "$TEMP_DIR/ruffle.tgz" -C "$TEMP_DIR"
cd "$TEMP_DIR/package"
gzip -9 --keep ruffle.js ./*.wasm
cd - > /dev/null

rm -rf "$DESTINATION"
mkdir -p "$DESTINATION"
cp "$TEMP_DIR"/package/{ruffle.js,*.wasm,*.gz,LICENSE*} "$DESTINATION"

echo "Installed Ruffle $VERSION to $(realpath "$DESTINATION")"
