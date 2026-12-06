#!/usr/bin/env bash
# Refresh the bundled models.dev catalog snapshot used by headless hosts and as
# the desktop's offline build fallback. Run with network access (e.g. before a
# release), then commit the updated
# crates/wisp-model-catalog/model_catalog.snapshot.json.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo run --quiet -p wisp-model-catalog --features fetch --bin refresh-model-catalog -- \
    crates/wisp-model-catalog/model_catalog.snapshot.json
