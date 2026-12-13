#!/usr/bin/env bash
# Decides whether a CI or TDLib run would only repeat checks already made on
# the same content (#99), and writes run=true or run=false to $GITHUB_OUTPUT.
#
# - A pull request from dev of this repository: the push to dev has already
#   checked its head commit, and the pull request shows those checks.
#
# Anything else runs: other branches, forks, schedules, manual runs.
set -euo pipefail

run=true
reason="new content"
if [ "${EVENT:-}" = pull_request ] && [ "${HEAD_REF:-}" = dev ] && [ "${HEAD_REPO:-}" = "${REPOSITORY:-}" ]; then
  run=false
  reason="pull request from dev: the push to dev checked this head"
fi
echo "run=$run, $reason"
echo "run=$run" >> "$GITHUB_OUTPUT"
