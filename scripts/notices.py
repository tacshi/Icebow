#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES.txt: the licence of every library in Icebow's programs.

  scripts/notices.py           writes the file again; run it after a change of Cargo.lock or go.sum
  scripts/notices.py --check   says whether a library is missing from it, and writes nothing

It reads what Cargo and Go resolve for the platforms Icebow is built for, and the licence files in
each library's own source, so both must have fetched their libraries. It stops at a licence that is not
in ALLOWED: read that one before adding it.
"""

import json
import os
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD-PARTY-NOTICES.txt"
TARGETS = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "aarch64-apple-ios",
    "aarch64-linux-android",
    "x86_64-unknown-linux-musl",
    "wasm32-unknown-unknown",
]
# What is built for a target, where that is not every program.
ONLY = {"wasm32-unknown-unknown": {"icebow"}}
GO_TARGETS = [("darwin", "arm64"), ("windows", "amd64"), ("android", "arm64")]
ALLOWED = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0",
    "CC0-1.0", "CDLA-Permissive-2.0", "IJG", "ISC", "MIT", "MIT-0", "MPL-2.0", "NCSA", "OFL-1.1", "Unicode-3.0",
    "Unlicense", "WTFPL", "Zlib", "bzip2-1.0.6",
}
# What the prebuilt library that sherpa-onnx-sys links holds besides sherpa-onnx, at the versions its
# cmake folder names. Their licences are in patches/sherpa-onnx-sys/notices.
SPEECH = [
    ("onnxruntime", "1.28.2", "MIT", "https://github.com/microsoft/onnxruntime"),
    ("onnxruntime-third-party", "1.28.2", "see the text", "https://github.com/microsoft/onnxruntime"),
    ("openfst", "1.8.5", "Apache-2.0", "https://github.com/csukuangfj/openfst"),
    ("kaldifst", "1.9.2", "Apache-2.0", "https://github.com/k2-fsa/kaldifst"),
    ("kaldi-decoder", "0.6.5", "Apache-2.0", "https://github.com/k2-fsa/kaldi-decoder"),
    ("kaldi-hmm-gmm", "1.4.0", "Apache-2.0", "https://github.com/csukuangfj/kaldi-hmm-gmm"),
    ("kaldi-native-fbank", "1.23.3", "Apache-2.0", "https://github.com/csukuangfj/kaldi-native-fbank"),
    ("kaldi-native-io", "1.23.2", "Apache-2.0", "https://github.com/csukuangfj/kaldi_native_io"),
    ("simple-sentencepiece", "0.7", "Apache-2.0", "https://github.com/pkufool/simple-sentencepiece"),
    ("utf8proc", "2.12.0", "MIT AND Unicode-3.0", "https://github.com/JuliaStrings/utf8proc"),
    ("kissfft", "febd4cae", "BSD-3-Clause", "https://github.com/mborgerding/kissfft"),
    ("eigen", "5.0.1", "MPL-2.0", "https://gitlab.com/libeigen/eigen"),
    ("json", "3.12.0", "MIT", "https://github.com/nlohmann/json"),
    ("hclust-cpp", "2026-02-25", "BSD-2-Clause", "https://github.com/csukuangfj/hclust-cpp"),
]
FILES = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense|ofl)", re.I)


def run(*args, cwd=ROOT, env=None):
    done = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, encoding="utf-8")
    if done.returncode:
        sys.exit(f"{' '.join(args[:4])}… failed:\n{done.stderr.strip()}")
    return done.stdout


def allowed(expression):
    """Whether some choice an SPDX expression leaves is made only of licences in ALLOWED."""
    expression = expression.replace("/", " OR ")
    tokens = re.findall(r"\(|\)|[^\s()]+(?:\s+WITH\s+[^\s()]+)?", expression)
    words = [t if t in ("(", ")") else {"AND": "and", "OR": "or"}.get(t, str(t in ALLOWED)) for t in tokens]
    return eval(" ".join(words), {"__builtins__": {}})  # only True, False, and, or and brackets


def texts(folder):
    found = []
    if folder and Path(folder).is_dir():
        for path in sorted(Path(folder).iterdir()):
            if path.is_file() and FILES.match(path.name) and path.suffix not in (".rs", ".go", ".json", ".toml"):
                text = path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip("\n")
                if text.strip():
                    found.append("\n".join(line.rstrip() for line in text.split("\n")))
    return found


def crates():
    seen = {}
    for target in TARGETS:
        meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target))
        packages = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        waiting = [at for at in meta["workspace_members"] if packages[at]["name"] in ONLY.get(target, {packages[at]["name"]})]
        reached = set()
        while waiting:
            at = waiting.pop()
            if at in reached:
                continue
            reached.add(at)
            for dep in nodes[at]["deps"]:
                if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                    waiting.append(dep["pkg"])
        for at in reached - set(meta["workspace_members"]):
            package = packages[at]
            folder = Path(package["manifest_path"]).parent
            licence = package["license"] or "see the text"
            seen[(package["name"], package["version"])] = (licence, texts(folder), package["repository"] or "")
    return seen


def go_modules():
    folder = ROOT / "tailscale-bridge"
    seen = {}
    for system, arch in GO_TARGETS:
        env = {**os.environ, "GOOS": system, "GOARCH": arch, "CGO_ENABLED": "0"}
        listed = run("go", "list", "-deps", "-f", "{{with .Module}}{{.Path}}\t{{.Version}}\t{{.Dir}}{{end}}", "./...",
                     cwd=folder, env=env)
        for line in set(filter(str.strip, listed.splitlines())):
            path, version, where = line.split("\t")
            if version:
                seen[(path, version)] = ("see the text", texts(where), f"https://{path}")
    root = run("go", "env", "GOROOT", cwd=folder).strip()
    version = run("go", "env", "GOVERSION", cwd=folder).strip().removeprefix("go")
    seen[("Go", version)] = ("BSD-3-Clause", texts(root), "https://go.dev")
    return seen


def kept():
    """What is in this repository and is not Icebow's own."""
    seen = {}
    for folder in sorted((ROOT / "assets/fonts").iterdir()):
        if folder.is_dir():
            seen[(f"{folder.name} (font)", "")] = ("OFL-1.1", texts(folder), "")
    ghostty = ROOT / "patches/ghostty-vt-sys/LICENSE-GHOSTTY"
    seen[("Ghostty", "")] = ("MIT", [ghostty.read_text(encoding="utf-8").strip()], "https://ghostty.org")
    for name, version, licence, source in SPEECH:
        text = (ROOT / f"patches/sherpa-onnx-sys/notices/{name}.txt").read_text(encoding="utf-8")
        seen[(name, version)] = (licence, [text.strip()], source)
    return seen


def main():
    check = "--check" in sys.argv[1:]
    libraries = {**kept(), **crates(), **go_modules()}
    refused = [f"{n} {v}: {l}" for (n, v), (l, _, _) in libraries.items() if l != "see the text" and not allowed(l)]
    if refused:
        sys.exit("A licence that nobody has said yes to:\n  " + "\n  ".join(sorted(refused)))

    names = [f"{name} {version}".strip() for name, version in libraries]
    if check:
        have = set(OUT.read_text(encoding="utf-8").splitlines()) if OUT.exists() else set()
        missing = sorted(n for n in names if not any(line == n or line.startswith(f"{n} — ") for line in have))
        if missing:
            sys.exit(f"{OUT.name} does not have {len(missing)} libraries: run scripts/notices.py\n  " + "\n  ".join(missing[:20]))
        return

    order = sorted(libraries.items(), key=lambda item: (item[0][0].lower(), item[0][1]))
    lines = [
        "Icebow is licensed under the Apache License 2.0 (LICENSE). Its programs include the libraries",
        "below, each under its own licence. scripts/notices.py writes this file.",
        "",
        "",
    ]
    by_text = defaultdict(list)
    for (name, version), (licence, found, source) in order:
        title = f"{name} {version}".strip()
        lines.append(f"{title} — {licence}" + (f" — {source}" if source else ""))
        for text in found:
            by_text[text].append(title)
    for text, holders in by_text.items():
        lines += ["", "", "=" * 80, *holders, "=" * 80, "", text]
    OUT.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    bare = [f"{n} {v}" for (n, v), (_, found, _) in order if not found]
    print(f"Wrote {OUT.name}: {len(libraries)} libraries, {len(by_text)} texts, {OUT.stat().st_size // 1024} KB")
    if bare:
        print(f"{len(bare)} have no licence file in their source; their licence is named: {', '.join(bare)}")


if __name__ == "__main__":
    main()
