"""把打进程序的 Rust 组件及其许可证全文写成一个文本文件。

用法: python scripts/collect-licenses.py <目标平台> <输出文件>
例如: python scripts/collect-licenses.py x86_64-pc-windows-msvc dist/licenses/rust-crates.txt
"""
import json
import subprocess
import sys
from pathlib import Path


def main() -> None:
    target, out = sys.argv[1], Path(sys.argv[2])
    root = Path(__file__).resolve().parent.parent
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    data = json.loads(subprocess.run(command, cwd=root, check=True, stdout=subprocess.PIPE).stdout)

    # 只算运行时会链接进来的依赖，编译工具不算
    packages = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    seen, queue = set(), list(data["workspace_members"])
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        for dep in nodes[current]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                queue.append(dep["pkg"])

    crates = sorted((packages[i] for i in seen if packages[i]["source"]), key=lambda p: (p["name"], p["version"]))
    texts: dict[str, list[str]] = {}
    lines = ["Rust crates used by Telegram Sticker Maker", "=" * 42, ""]
    for crate in crates:
        label = f'{crate["name"]} {crate["version"]}'
        lines.append(f'{label}  -  {crate["license"] or "see below"}  -  {crate["repository"] or ""}'.rstrip(" -"))
        folder = Path(crate["manifest_path"]).parent
        files = [f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))]
        for file in sorted(files):
            text = file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            if text:
                texts.setdefault(text, []).append(label)
    for text, used_by in texts.items():
        lines += ["", "", "-" * 78, "Used by: " + ", ".join(dict.fromkeys(used_by)), "-" * 78, "", text]
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{len(crates)} crates, {len(texts)} license texts -> {out}")


main()
