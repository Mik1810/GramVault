"""Copies the file icons GramVault uses into the desktop frontend.

Base set: Atom Material Icons 2.0.1 as installed in VS Code (its theme JSON
maps extensions and language ids to SVGs). Python and Kotlin come from
Material Icon Theme; Java is the Atom cup with a red steam and a blue cup.
Writes frontend/file-icons/*.svg (license headers removed, the licenses are
in DEPENDENCIES.md) and frontend/fileIcons.ts with the extension map.
"""
import json
import re
import sys
from pathlib import Path

atom, material, frontend = (Path(arg) for arg in sys.argv[1:4])
theme = json.loads((atom / "dist" / "a-file-icon-vscode-icon-theme.json").read_text(encoding="utf-8"))
definitions = theme["iconDefinitions"]

EXTENSIONS = """
ts mts cts tsx js mjs cjs jsx json jsonc md markdown html htm css scss sass less vue svelte
py pyw pyi ipynb rs java class jar kt kts c h cpp cc cxx hpp cs fs go php rb swift lua r dart scala
sql sh bash zsh ps1 psm1 bat cmd xml xsd yaml yml toml ini cfg conf env log txt
pdf doc docx odt rtf xls xlsx ods csv tsv ppt pptx odp epub mobi tex
png jpg jpeg gif webp bmp tif tiff heic avif svg ico psd ai eps raw cr2 nef
mp4 mkv avi mov wmv webm m4v mp3 wav flac ogg m4a aac wma opus
zip rar 7z tar gz tgz bz2 xz zst iso img dmg
exe msi dll so dylib apk ipa deb rpm appimage bin
ttf otf woff woff2 eml msg ics vcf torrent db sqlite sqlite3 mdb
key pem crt cer p12 pfx gpg asc
blend obj fbx stl gltf glb dwg
""".split()
LANGUAGE = {"ts": "typescript", "js": "javascript", "py": "python", "md": "markdown", "html": "html",
            "css": "css", "json": "json", "c": "c", "cpp": "cpp", "cs": "csharp", "go": "go", "rs": "rust",
            "php": "php", "xml": "xml", "yaml": "yaml", "yml": "yaml", "sh": "shellscript", "bat": "bat",
            "ps1": "powershell", "sql": "sql", "txt": "plaintext", "jsx": "javascriptreact",
            "tsx": "typescriptreact", "rb": "ruby", "swift": "swift", "lua": "lua", "java": "java"}
OVERRIDES = {"py": "python", "pyw": "python", "pyi": "python", "kt": "kotlin", "kts": "kotlin", "php": "php"}

out = frontend / "file-icons"
out.mkdir(parents=True, exist_ok=True)


def clean(text: str) -> str:
    """Drops the license comment and the XML prologue; keeps the drawing."""
    end = text.find("-->")
    if end >= 0:
        text = text[end + 3:]
    return re.sub(r"\s+", " ", text).strip()


def atom_icon(ext: str) -> str | None:
    name = theme["fileExtensions"].get(ext) or theme.get("languageIds", {}).get(LANGUAGE.get(ext, ""))
    if not name or name not in definitions:
        return None
    source = (atom / "dist" / definitions[name]["iconPath"]).resolve()
    if not source.is_file():
        return None
    (out / source.name).write_text(clean(source.read_text(encoding="utf-8")) + "\n", encoding="utf-8")
    return source.stem


mapping: dict[str, str] = {}
for ext in EXTENSIONS:
    if ext in OVERRIDES:
        name = f"material-{OVERRIDES[ext]}"
        (out / f"{name}.svg").write_text(
            clean((material / f"{OVERRIDES[ext]}.svg").read_text(encoding="utf-8")) + "\n", encoding="utf-8")
        mapping[ext] = name
        continue
    icon = atom_icon(ext)
    if icon:
        mapping[ext] = icon

# Java: the Atom cup with the colours of the Java logo (red steam, blue cup).
java = (atom / "dist" / "files" / "java.svg").read_text(encoding="utf-8")
d = re.search(r'\bd="([^"]+)"', java).group(1)
parts = [p for p in re.split(r"(?=M)", d) if p.strip()]
start_y = [float(re.match(r"M\s*-?[\d.]+[,\s]*(-?[\d.]+)", p).group(1)) for p in parts]
steam = "".join(p for p, y in zip(parts, start_y) if y < 200)
cup = "".join(p for p, y in zip(parts, start_y) if y >= 200)
(out / "java-logo.svg").write_text(
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 369 512">'
    f'<path fill="#1565c0" d="{cup}"/><path fill="#f44336" d="{steam}"/></svg>\n', encoding="utf-8")
for ext in ("java", "class", "jar"):
    mapping[ext] = "java-logo"

# The generic file, used for every other extension.
generic = definitions[theme["file"]]
default = (atom / "dist" / generic["iconPath"]).resolve()
(out / "file.svg").write_text(clean(default.read_text(encoding="utf-8")) + "\n", encoding="utf-8")

used = set(mapping.values()) | {"file"}
for svg in out.glob("*.svg"):
    if svg.stem not in used:
        svg.unlink()

entries = ",\n".join(f"  {json.dumps(ext)}: {json.dumps(name)}" for ext, name in sorted(mapping.items()))
(frontend / "fileIcons.ts").write_text(
    "// Generated from Atom Material Icons 2.0.1 (MIT) with Python and Kotlin from\n"
    "// Material Icon Theme (MIT) and a recoloured Java cup; see docs/DEPENDENCIES.md.\n"
    "const urls = import.meta.glob<string>('./file-icons/*.svg', { eager: true, query: '?url', import: 'default' });\n\n"
    "/** File extension (lower case, without the dot) to icon name. */\n"
    f"const byExtension: Record<string, string> = {{\n{entries},\n}};\n\n"
    "/** The icon of a file name, by its extension; the generic file otherwise. */\n"
    "export function fileIcon(name: string): string {\n"
    "  const dot = name.lastIndexOf('.');\n"
    "  const ext = dot > 0 ? name.slice(dot + 1).toLowerCase() : '';\n"
    "  const icon = byExtension[ext] ?? 'file';\n"
    "  return urls[`./file-icons/${icon}.svg`] ?? urls['./file-icons/file.svg'];\n"
    "}\n",
    encoding="utf-8",
)
missing = [ext for ext in EXTENSIONS if ext not in mapping]
print(len(mapping), "extensions,", len(used), "icons; generic for:", " ".join(missing))
