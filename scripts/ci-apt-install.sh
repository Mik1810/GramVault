#!/usr/bin/env bash
# Installs system packages on a GitHub runner:
#   bash scripts/ci-apt-install.sh <package>...
# Ubuntu's mirrors sometimes stop answering, and apt then waits for as long as
# the job is allowed to run. The downloads have a time limit and are tried
# again; the installation itself, which must not be cut short, has none.
set -euo pipefail

[ $# -gt 0 ] || { echo "usage: ci-apt-install.sh <package>..." >&2; exit 2; }
options=(-o Acquire::Retries=3 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30)

download() {
  sudo timeout --kill-after=10 120 apt-get "${options[@]}" update \
    && sudo timeout --kill-after=10 300 apt-get "${options[@]}" install -y --no-install-recommends --download-only "$@"
}

for attempt in 1 2 3; do
  if download "$@"; then
    exec sudo apt-get "${options[@]}" install -y --no-install-recommends "$@"
  fi
  echo "::warning::apt-get did not finish downloading (attempt $attempt of 3)"
done
exit 1
