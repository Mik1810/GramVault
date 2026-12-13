#!/usr/bin/env bash
# Decides whether a CI or TDLib run would only repeat checks already made on
# the same content (#99), and writes run=true or run=false to $GITHUB_OUTPUT.
#
# - A pull request from dev of this repository: the push to dev has already
#   checked its head commit, and the pull request shows those checks.
# - A push to main whose commit is a merge with the tree of its second
#   parent: dev already checked that tree (dev → main with dev containing
#   main, as in DEVELOPMENT_WORKFLOW.md).
#
# Anything else runs: other branches, forks, schedules, manual runs, and a
# merge whose result differs from the head of dev.
# Needs the checkout with fetch-depth: 2, so that HEAD^2 is there.
set -euo pipefail

run=true
reason="new content"
if [ "${EVENT:-}" = pull_request ] && [ "${HEAD_REF:-}" = dev ] && [ "${HEAD_REPO:-}" = "${REPOSITORY:-}" ]; then
  run=false
  reason="pull request from dev: the push to dev checked this head"
elif [ "${EVENT:-}" = push ] && [ "${REF:-}" = refs/heads/main ] \
  && git rev-parse -q --verify 'HEAD^2' >/dev/null \
  && [ "$(git rev-parse 'HEAD^{tree}')" = "$(git rev-parse 'HEAD^2^{tree}')" ]; then
  run=false
  reason="merge into main with the tree of $(git rev-parse --short 'HEAD^2'), already checked on dev"
fi
echo "run=$run, $reason"
echo "run=$run" >> "$GITHUB_OUTPUT"
