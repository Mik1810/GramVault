#!/usr/bin/env bash
# Decides whether a CI or TDLib run would only repeat checks already made on
# the same content (#99), and writes run=true or run=false to $GITHUB_OUTPUT.
#
# Both rules need a merge commit whose tree is the tree of its second parent,
# the head of dev, which the push to dev has already checked:
#
# - A pull request from dev of this repository. Its checks run on GitHub's
#   test merge with main; that has the tree of dev's head only when dev
#   already contains main. A commit on main that dev lacks makes the trees
#   differ, and the pull request checks everything.
# - A push to main of such a merge (dev → main with dev containing main, as
#   in DEVELOPMENT_WORKFLOW.md). MERGE_RULE=false turns this rule off: the
#   TDLib workflow keeps running on main, because its run fills main's cache,
#   which tags and releases read and which cannot come from dev's.
#
# Anything else runs: other branches, forks, schedules, manual runs, and a
# merge whose result differs from the head of dev.
# Needs the checkout with fetch-depth: 2, so that HEAD^2 is there.
set -euo pipefail

same_tree_as_dev() {
  git rev-parse -q --verify 'HEAD^2' >/dev/null \
    && [ "$(git rev-parse 'HEAD^{tree}')" = "$(git rev-parse 'HEAD^2^{tree}')" ]
}

run=true
reason="new content"
if [ "${EVENT:-}" = pull_request ] && [ "${HEAD_REF:-}" = dev ] && [ "${HEAD_REPO:-}" = "${REPOSITORY:-}" ]; then
  if same_tree_as_dev; then
    run=false
    reason="pull request from dev, which contains main: the push to dev checked this content"
  else
    reason="pull request from dev, but main has changes dev lacks: checking the merge"
  fi
elif [ "${EVENT:-}" = push ] && [ "${REF:-}" = refs/heads/main ] && [ "${MERGE_RULE:-true}" = true ] && same_tree_as_dev; then
  run=false
  reason="merge into main with the tree of $(git rev-parse --short 'HEAD^2'), already checked on dev"
fi
echo "run=$run, $reason"
echo "run=$run" >> "$GITHUB_OUTPUT"
