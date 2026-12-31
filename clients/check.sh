#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
node --test javascript/geocode.test.mjs spreadsheets/sheets.test.mjs
(cd python && PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests)
