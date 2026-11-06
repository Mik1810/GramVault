"""Sync the existing GramVault label palette without changing issue assignments."""
import json
import os
from pathlib import Path
import re
import sys
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import Request, urlopen


def palette():
    path = Path(__file__).resolve().parents[1] / ".github" / "labels.json"
    labels = json.loads(path.read_text(encoding="utf-8"))
    names = set()
    for label in labels:
        if set(label) != {"name", "color", "description"}:
            raise ValueError("Unexpected label configuration fields")
        if not isinstance(label["name"], str) or not label["name"].startswith(
            ("area: ", "type: ", "milestone: ", "status: ")
        ) or len(label["name"]) > 50 or label["name"] in names:
            raise ValueError("Invalid or duplicate label name")
        if not isinstance(label["color"], str) or not re.fullmatch(r"[0-9a-f]{6}", label["color"]):
            raise ValueError("Invalid label color")
        if not isinstance(label["description"], str) or len(label["description"]) > 100:
            raise ValueError("Invalid label description")
        names.add(label["name"])
    return labels


def main():
    labels = palette()
    if sys.argv[1:] == ["--validate"]:
        print(f"Validated {len(labels)} label definitions")
        return
    if sys.argv[1:]:
        raise ValueError("Unexpected arguments")
    repository = os.environ.get("GITHUB_REPOSITORY")
    if repository != "Mik1810/GramVault":
        raise ValueError("This automation only targets Mik1810/GramVault")
    token = os.environ["GH_TOKEN"]

    def api(method, path, payload=None):
        data = None if payload is None else json.dumps(payload).encode("utf-8")
        request = Request(
            f"https://api.github.com/repos/{repository}/{path}",
            data=data,
            method=method,
            headers={
                "Authorization": f"Bearer {token}",
                "Accept": "application/vnd.github+json",
                "X-GitHub-Api-Version": "2026-03-10",
                "Content-Type": "application/json",
                "User-Agent": "GramVault-label-sync",
            },
        )
        try:
            with urlopen(request, timeout=30) as response:
                return json.load(response)
        except HTTPError as error:
            # Never print requests, headers or token-bearing objects.
            raise RuntimeError(f"GitHub labels API returned HTTP {error.code}") from None

    existing = {}
    page = 1
    while True:
        batch = api("GET", f"labels?per_page=100&page={page}")
        existing.update({label["name"]: label for label in batch})
        if len(batch) < 100:
            break
        page += 1
    missing = [label["name"] for label in labels if label["name"] not in existing]
    if missing:
        raise ValueError(f"Expected labels are missing: {', '.join(missing)}")
    changed = 0
    for label in labels:
        current = existing[label["name"]]
        if all(current.get(field) == label[field] for field in ("color", "description")):
            continue
        updated = api("PATCH", f"labels/{quote(label['name'], safe='')}", {
            "color": label["color"], "description": label["description"]
        })
        if any(updated.get(field) != label[field] for field in ("name", "color", "description")):
            raise RuntimeError("GitHub returned an unexpected label state")
        changed += 1
        print(f"Updated {label['name']}: #{label['color']}")
    print(f"Verified {len(labels)} configured labels; updated {changed}")


if __name__ == "__main__":
    main()
