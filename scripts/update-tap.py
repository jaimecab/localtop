"""Update the existing formula using checksums from a stable release."""
import re
import sys
from pathlib import Path

formula, sums, tag = sys.argv[1:]
if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
    raise SystemExit("Expected a stable tag")
path = Path(formula)
text = path.read_text()
old = re.search(r'^  version "([0-9.]+)"', text, re.M)[1]
if tuple(map(int, tag[1:].split("."))) < tuple(map(int, old.split("."))):
    raise SystemExit("Refusing to downgrade the formula")
text = text.replace(f'"{old}"', f'"{tag[1:]}"').replace(f"v{old}", tag)
checksums = dict(line.split()[::-1] for line in Path(sums).read_text().splitlines())
for arch in ("aarch64", "x86_64"):
    name = f"localtop-{tag}-{arch}-apple-darwin.tar.gz"
    digest = checksums[name]
    if not re.fullmatch(r"[a-f0-9]{64}", digest):
        raise SystemExit("Invalid SHA-256")
    text, count = re.subn(r'(' + re.escape(name) + r'"\s+sha256 ")[a-f0-9]{64}', r'\g<1>' + digest, text)
    if count != 1:
        raise SystemExit("Unexpected formula layout")
path.write_text(text)
