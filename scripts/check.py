#!/usr/bin/env python3
"""CI guards for Pigment's hard rules. Run from the repo root.

  python scripts/check.py ledger [--write]  shipped deps that contain `unsafe` == docs/unsafe-ledger.txt
  python scripts/check.py lint              no shell / network APIs in our sources or deps,
                                            and no codec SIMD feature (it would bring `unsafe` back)
"""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
LEDGER = ROOT / "docs" / "unsafe-ledger.txt"
UNSAFE = re.compile(r"\bunsafe\s*(\{|fn\b|impl\b|extern\b|trait\b)")
# Features that compile `unsafe` SIMD code into codecs that are `forbid(unsafe_code)` without them.
BANNED_FEATURES = {"zune-jpeg": {"x86", "neon", "portable_simd"}, "jpeg-encoder": {"simd"}}
BANNED_CRATES = {"tokio", "hyper", "reqwest", "ureq", "curl", "async-std", "mio", "socket2"}
BANNED_API = re.compile(r"process::Command|Command::new|TcpStream|TcpListener|UdpSocket|std::net\b")


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def shipped_packages():
    """(name, version) of every crate linked into the `pigment` binary (normal deps only)."""
    out = cargo("tree", "--locked", "-e", "normal", "-p", "pigment", "--prefix", "none", "--format", "{p}")
    pkgs = set()
    for line in out.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[1].startswith("v"):
            pkgs.add((parts[0], parts[1][1:]))
    return pkgs


def ledger():
    meta = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    dirs = {(p["name"], p["version"]): pathlib.Path(p["manifest_path"]).parent for p in meta["packages"]}
    rows = []
    for name, version in sorted(shipped_packages()):
        if name.startswith("pigment"):
            continue
        src = dirs[(name, version)] / "src"
        hits = sum(len(UNSAFE.findall(f.read_text(encoding="utf-8", errors="replace"))) for f in src.rglob("*.rs"))
        if hits:
            rows.append(f"{name} {version}")
    return "\n".join(rows) + "\n"


def feature_leaks():
    """Banned features that cargo's resolver turned on, for any crate in the workspace graph."""
    meta = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    names = {p["id"]: p["name"] for p in meta["packages"]}
    errors = []
    for node in meta["resolve"]["nodes"]:
        name = names[node["id"]]
        for feat in sorted(BANNED_FEATURES.get(name, set()) & set(node["features"])):
            errors.append(f"dependency '{name}' has feature '{feat}' enabled; it compiles `unsafe` SIMD code in")
    return errors


def lint():
    errors = feature_leaks()
    for f in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        for i, line in enumerate(f.read_text(encoding="utf-8").splitlines(), 1):
            if BANNED_API.search(line):
                errors.append(f"{f.relative_to(ROOT)}:{i}: shell/network API in shipped code: {line.strip()}")
    for name, _ in shipped_packages():
        if name in BANNED_CRATES:
            errors.append(f"dependency '{name}' pulls networking/async runtime into the binary")
    return errors


def main():
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "ledger":
        now = ledger()
        if "--write" in sys.argv:
            LEDGER.write_text(now, encoding="utf-8", newline="\n")
            print(now, end="")
            return 0
        old = LEDGER.read_text(encoding="utf-8") if LEDGER.exists() else ""
        if now != old:
            print("docs/unsafe-ledger.txt is stale. Shipped deps containing `unsafe` are now:\n" + now)
            print("Review each new entry, justify it in README.md, then run: python scripts/check.py ledger --write")
            return 1
        print("unsafe ledger up to date")
        return 0
    if cmd == "lint":
        errs = lint()
        print("\n".join(errs) if errs else "no shell/network APIs, no codec SIMD features")
        return 1 if errs else 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main())
