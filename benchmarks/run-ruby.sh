#!/usr/bin/env bash
# Unified comparison benchmark for Ruby (see benchmarks/shared/SPEC.md).
#
# Usage: benchmarks/run-ruby.sh [variant]        (variant defaults to "current")
#   BENCH_SMOKE=1  short sanity run; NOT for published numbers
#
# Writes benchmarks/results/ruby-<variant>.json. Only `evaluator` (the magnus
# native binding): there is no published flagd-core for Ruby.
set -euo pipefail

VARIANT="${1:-current}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RESULTS="$ROOT/benchmarks/results"
mkdir -p "$RESULTS"

cd "$ROOT/ruby"
bundle install --quiet
bundle exec rake compile

FLAGD_EVALUATOR_GIT_SHA="$(git -C "$ROOT" rev-parse --short HEAD)"
export FLAGD_EVALUATOR_GIT_SHA
ruby benchmarks/unified.rb "$RESULTS/ruby-$VARIANT.json"
