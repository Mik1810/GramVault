"""Verify a downloaded CI ZIP without extracting or executing its contents."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import stat
import zipfile


class InvalidBundle(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise InvalidBundle(message)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "Duplicate JSON key")
        result[key] = value
    return result


def verify(archive, expected_digest, expected_head, expected_run, lock):
    require(re.fullmatch(r"[a-f0-9]{64}", expected_digest), "Invalid expected ZIP digest")
    require(re.fullmatch(r"[a-f0-9]{40}", expected_head), "Invalid expected commit")
    require(str(expected_run).isdigit() and int(expected_run) > 0, "Invalid expected run")
    with open(archive, "rb") as source:
        archive_hash = hashlib.sha256()
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            archive_hash.update(chunk)
        require(archive_hash.hexdigest() == expected_digest,
                "ZIP digest differs from GitHub artifact metadata")
        source.seek(0)
        with zipfile.ZipFile(source) as bundle:
            members = {}
            directories = set()
            seen = set()
            total = 0
            for entry in bundle.infolist():
                name = entry.filename
                require("\\" not in name and ":" not in name and not name.startswith("/"),
                        "Invalid ZIP path")
                require(all(part not in ("", ".", "..") for part in name.rstrip("/").split("/")),
                        "Invalid ZIP path")
                require(not stat.S_ISLNK(entry.external_attr >> 16), "ZIP symlink rejected")
                canonical = name.rstrip("/").casefold()
                require(canonical not in seen, "Duplicate ZIP path")
                seen.add(canonical)
                if entry.is_dir():
                    directories.add(canonical)
                    continue
                require(entry.file_size <= 256 * 1024 * 1024, "ZIP member exceeds size limit")
                total += entry.file_size
                require(total <= 512 * 1024 * 1024, "ZIP exceeds expanded size limit")
                members[name.casefold()] = entry

            def read(name):
                require(name in members, "Required bundle file missing")
                return bundle.read(members[name])

            def manifest(name):
                raw = read(name)
                require(len(raw) <= 1024 * 1024, "Manifest too large")
                value = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=unique_object)
                require(isinstance(value, dict) and value.get("format_version") == 1,
                        "Unsupported manifest")
                return value

            native_path = "native/artifacts.windows-x64.json"
            tools_path = ".local/tdlib/tools.windows-x64.json"
            native = manifest(native_path)
            tools = manifest(tools_path)
            require(native.get("tdlib_revision") == lock["tdlib"]["revision"]
                    and native.get("vcpkg_revision") == lock["vcpkg"]["revision"]
                    and native.get("architecture") == lock["architecture"]
                    and native.get("configuration") == lock["configuration"],
                    "Native source/build identity differs from lock")
            require(tools.get("head_revision") == expected_head
                    and str(tools.get("workflow_run_id")) == str(expected_run)
                    and re.fullmatch(r"[a-f0-9]{40}", str(tools.get("source_revision"))),
                    "Tool source/run identity mismatch")
            allowed = {native_path, tools_path}

            def binaries(value, suffix):
                files = value.get("files")
                require(isinstance(files, list) and 0 < len(files) <= 64, "Invalid binary manifest")
                names = set()
                for entry in files:
                    require(isinstance(entry, dict), "Invalid binary entry")
                    name = entry.get("name")
                    require(isinstance(name, str) and re.fullmatch(r"[a-zA-Z0-9_.-]+" + suffix, name),
                            "Invalid binary name")
                    name = name.casefold()
                    require(name not in names, "Duplicate binary entry")
                    names.add(name)
                    digest, size = entry.get("sha256"), entry.get("bytes")
                    require(isinstance(digest, str) and re.fullmatch(r"[a-f0-9]{64}", digest)
                            and type(size) is int and size > 0, "Invalid binary hash/size")
                    path = ".local/tdlib/bin/" + name
                    data = read(path)
                    require(len(data) == size and hashlib.sha256(data).hexdigest() == digest,
                            "Binary hash/size mismatch")
                    allowed.add(path)
                return names

            dlls = binaries(native, r"\.dll")
            require("tdjson.dll" in dlls, "TDLib missing")
            require(binaries(tools, r"\.exe") == {"gramvault-cli.exe", "gramvault-tdlib-smoke.exe"},
                    "Unexpected tool set")
            for notice in ("tdlib", "openssl", "zlib", "gperf"):
                path = ".local/tdlib/licenses/" + notice + ".txt"
                require(len(read(path)) > 0, "License notice missing/empty")
                allowed.add(path)
            require(set(members) == allowed, "Unexpected file in bundle")
            parents = {str(parent).replace("\\", "/") for path in allowed
                       for parent in Path(path).parents if str(parent) != "."}
            require(directories <= parents, "Unexpected directory in bundle")
            return {"status": "ok", "head_revision": expected_head,
                    "source_revision": tools["source_revision"], "workflow_run_id": str(expected_run),
                    "dll_count": len(dlls), "tool_count": 2, "files": len(members),
                    "extracted": False, "executed": False}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--expected-digest", required=True, help="SHA-256 from GitHub artifact metadata")
    parser.add_argument("--expected-head", required=True)
    parser.add_argument("--expected-run", required=True)
    args = parser.parse_args()
    lock = json.loads((Path(__file__).resolve().parent.parent / "native/tdlib.lock.json").read_text())
    try:
        result = verify(args.archive, args.expected_digest, args.expected_head, args.expected_run, lock)
    except (ValueError, OSError, KeyError, TypeError, zipfile.BadZipFile, RuntimeError):
        parser.exit(1, "CI bundle verification failed; no files extracted or executed.\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()
