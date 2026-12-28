#!/usr/bin/env python3
"""Writes THIRD_PARTY_LICENSES.txt: the licences of all code that ships with the apps and the relay.

Run it after changing dependencies, then rebuild the UI, which shows the file in its settings:

    (cd ui && npm ci) && python3 scripts/third-party-licenses.py && (cd ui && npm run build)

With --check it changes nothing and fails if the file is out of date.
"""

import html
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD_PARTY_LICENSES.txt"
# Texts for packages that are published without them, taken from upstream. For yasna and Rust it
# is the standard MIT text with their copyright holders.
EXTRA = ROOT / "scripts" / "licenses"
SHIPPED = [
    ("rcs-win", "x86_64-pc-windows-msvc"),
    ("rcs-ffi", "aarch64-apple-ios"),
    ("rcs-ffi", "aarch64-apple-darwin"),
    ("rcs-relay", "x86_64-unknown-linux-gnu"),
]
LICENSE_FILE = re.compile(r"(licen[sc]e|copying|copyright|notice|unlicense)", re.I)
# What the standard library contains on our platforms, among much that it does not.
STD = {"cfg-if", "foldhash", "gimli", "hashbrown", "libc", "rustc-demangle", "rustc-literal-escaper", "windows-link", "windows-targets"}


def run(*command):
    return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout


def tidy(text):
    return "\n".join(line.rstrip() for line in text.expandtabs().splitlines()).strip("\n")


def is_apache(text):
    return "Apache License" in text[:300] and "TERMS AND CONDITIONS" in text


def choose(license, texts):
    """Where MIT is offered as an alternative we take it, which makes the Apache text unnecessary."""
    offers_mit = re.search(r"\bMIT\b", license) and re.search(r"\bOR\b|/", license)
    others = [t for t in texts if not is_apache(t)]
    return others if offers_mit and others else texts


def read_licenses(folder):
    files = [
        f
        for f in sorted(folder.rglob("*"))
        if f.is_file()
        and LICENSE_FILE.match(f.name)
        and f.suffix not in (".rs", ".py", ".spdx", ".js", ".map", ".ts")
        and "node_modules" not in f.relative_to(folder).parts
    ]
    return [tidy(f.read_text("utf-8", "replace")) for f in files]


def extra(name):
    for candidate in (name, re.sub(r"(-sys|_.*)$", "", name)):
        file = EXTRA / f"{candidate}.txt"
        if file.exists():
            return [tidy(file.read_text("utf-8"))]
    return []


def rust_crates():
    packages = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked"))["packages"]
    packages = {(p["name"], p["version"]): p for p in packages if p["source"]}
    shipped = set()
    for package, target in SHIPPED:
        tree = run(
            "cargo", "tree", "--locked", "-p", package, "--target", target,
            "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}",
        )
        for line in tree.splitlines():
            name, version = line.split()[:2]
            shipped.add((name, version[1:]))
    for key in sorted(shipped & packages.keys()):
        package = packages[key]
        license = package["license"] or "see below"
        texts = read_licenses(Path(package["manifest_path"]).parent) or extra(key[0])
        if not texts and license == "Apache-2.0":
            texts = extra("Apache-2.0")
        yield *key, license, f"https://crates.io/crates/{key[0]}/{key[1]}", choose(license, texts)


def rust_std():
    version = run("rustc", "--version").split()[1]
    yield "Rust standard library", version, "MIT OR Apache-2.0", "https://www.rust-lang.org", extra("rust")
    page = Path(run("rustc", "--print", "sysroot").strip(), "share/doc/rust/COPYRIGHT-library.html")
    for part in page.read_text("utf-8").split("<h3>")[1:]:
        name, version = re.match(r"\W*(.+?)-(\d[^<]*)</h3>", part).groups()
        if name in STD:
            license = html.unescape(re.search(r"License:</b>\s*([^<]+)", part)[1]).strip()
            texts = [tidy(html.unescape(t)) for t in re.findall(r"<pre>(.*?)</pre>", part, re.S)]
            yield name, version, license, f"https://crates.io/crates/{name}/{version}", choose(license, texts)


def ui_packages():
    """Runtime dependencies of the UI. The build tools do not end up in it."""
    modules = ROOT / "ui" / "node_modules"
    todo = list(json.loads((ROOT / "ui" / "package.json").read_text())["dependencies"])
    seen = set()
    while todo:
        name = todo.pop(0)
        if name in seen:
            continue
        seen.add(name)
        package = json.loads((modules / name / "package.json").read_text())
        todo += package.get("dependencies", {})
        url = f"https://www.npmjs.com/package/{name}/v/{package['version']}"
        yield name, package["version"], package["license"], url, read_licenses(modules / name)


def webview2_loader():
    yield "WebView2 Loader", "", "BSD-3-Clause", "https://www.nuget.org/packages/Microsoft.Web.WebView2", extra("WebView2Loader")


def generate():
    components, users = {}, {}
    for source in (rust_crates, rust_std, ui_packages, webview2_loader):
        for name, version, license, url, texts in source():
            title = f"{name} {version}".strip()
            if not texts:
                sys.exit(f"No licence text for {title} ({license}). Put it into {EXTRA.relative_to(ROOT)}/{name}.txt")
            components[title] = f"{title} - {license}\n  {url}"
            for text in texts:
                # The same licence is often wrapped differently.
                users.setdefault(" ".join(text.split()), (text, []))[1].append(title)
    rule = "=" * 80
    out = [
        "Third-party software in RCS",
        "",
        "RCS contains the components listed first. Their licences follow, each with the",
        "components it applies to. Components under the MPL-2.0 are used unmodified; their",
        "source code is available at the given addresses.",
        "",
        *sorted(components.values(), key=str.lower),
    ]
    for text, titles in sorted(users.values(), key=lambda u: (-len(u[1]), u[1][0].lower())):
        titles = sorted(set(titles), key=str.lower)
        out += ["", rule, *titles, rule, "", text]
    print(f"{len(components)} components, {len(users)} licence texts", file=sys.stderr)
    return "\n".join(out) + "\n"


text = generate()
if "--check" not in sys.argv:
    OUT.write_text(text, "utf-8")
elif not OUT.exists() or OUT.read_text("utf-8") != text:
    sys.exit(f"{OUT.name} is out of date, run scripts/third-party-licenses.py")
