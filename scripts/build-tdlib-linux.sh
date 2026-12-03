#!/usr/bin/env bash
# Builds libtdjson.so for Linux x86_64 from the TDLib revision pinned in
# native/tdlib.lock.json (the same one as the Windows bundle).
#
#   bash scripts/build-tdlib-linux.sh [--record]
#
# Needs: build-essential cmake gperf zlib1g-dev libssl-dev curl python3.
# Output: .local/tdlib-linux/lib/libtdjson.so, its licenses and a manifest.
# --record also writes the manifest to native/artifacts.linux-x64.json: do it
# only from the release build environment (Ubuntu 22.04, as in CI), because a
# library built on a newer system needs a newer glibc than the package allows.
# OpenSSL and zlib stay shared system libraries (libssl3 and zlib1g, present on
# every supported system); the package depends on them.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
record=false
[[ ${1:-} == --record ]] && record=true
jobs=${JOBS:-3}   # TDLib needs about 4 GB of memory per compiler job.

revision=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["tdlib"]["revision"])' "$root/native/tdlib.lock.json")
[[ $revision =~ ^[0-9a-f]{40}$ ]] || { echo "invalid TDLib revision in the lock" >&2; exit 1; }

sources=${NATIVE_SOURCE_ROOT:-$HOME/.cache/gramvault-native}
td="$sources/td-$revision"
if [[ ! -d $td ]]; then
  mkdir -p "$sources"
  curl -fsSL "https://codeload.github.com/tdlib/td/tar.gz/$revision" | tar -xz -C "$sources"
fi

# The build tree stays on the Linux file system: through /mnt/c it is slower.
build=${TDLIB_BUILD_DIR:-$HOME/.cache/gramvault/tdlib-linux-build}
install="$root/.local/tdlib-linux"
cmake -S "$td" -B "$build" -DCMAKE_BUILD_TYPE=Release \
  -DTD_ENABLE_LTO=OFF -DTD_ENABLE_JNI=OFF -DTD_ENABLE_DOTNET=OFF
cmake --build "$build" --target tdjson --parallel "$jobs"

rm -rf "$install"
mkdir -p "$install/lib" "$install/licenses"
built=$(find "$build" -maxdepth 1 -type f -name 'libtdjson.so.*' | head -n 1)
[[ -n $built ]] || { echo "libtdjson.so was not generated" >&2; exit 1; }
# Loaded by absolute path, so the file keeps the plain name whatever its soname.
install -m 0644 "$built" "$install/lib/libtdjson.so"
strip --strip-unneeded "$install/lib/libtdjson.so"
cp "$td/LICENSE_1_0.txt" "$install/licenses/TDLib.txt"

python3 - "$install" "$revision" "$td" <<'PY'
import hashlib, json, os, re, subprocess, sys
install, revision, td = sys.argv[1:]
lib = os.path.join(install, "lib", "libtdjson.so")
dynamic = subprocess.run(["objdump", "-p", lib], capture_output=True, text=True, check=True).stdout
needed = sorted(re.findall(r"NEEDED\s+(\S+)", dynamic))
symbols = subprocess.run(["objdump", "-T", lib], capture_output=True, text=True, check=True).stdout
glibc = sorted({tuple(map(int, v.split("."))) for v in re.findall(r"GLIBC_([0-9.]+)", symbols)})
release = dict(line.rstrip().split("=", 1) for line in open("/etc/os-release") if "=" in line)
digest = lambda path: hashlib.sha256(open(path, "rb").read()).hexdigest()
manifest = {
    "format_version": 1,
    "tdlib_revision": revision,
    "configuration": "Release",
    "architecture": "x86_64",
    "built_on": release.get("PRETTY_NAME", "").strip('"'),
    "glibc_max": ".".join(map(str, glibc[-1])) if glibc else None,
    "needed": needed,
    "schema_sha256": digest(os.path.join(td, "td", "generate", "scheme", "td_api.tl")),
    "files": [{"name": "libtdjson.so", "sha256": digest(lib), "bytes": os.path.getsize(lib)}],
}
with open(os.path.join(install, "artifacts.linux-x64.json"), "w") as out:
    json.dump(manifest, out, indent=2)
    out.write("\n")
print(json.dumps({k: manifest[k] for k in ("built_on", "glibc_max", "needed")}))
PY

if $record; then
  cp "$install/artifacts.linux-x64.json" "$root/native/artifacts.linux-x64.json"
  echo "recorded native/artifacts.linux-x64.json"
fi
echo "Native artifacts ready: $install"
