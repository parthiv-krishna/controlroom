"""The deployment guide shows the example files verbatim, and no other Nix.

Usage: docs-examples.py <docs/deployment.md> <nix/examples>

Every ```nix block of the guide must be one of the example files, whole, and every example
file must be in the guide: the files are what module-eval evaluates.
"""

import pathlib
import re
import sys

guide, examples = map(pathlib.Path, sys.argv[1:])
blocks = re.findall(r"^```nix\n(.*?)^```$", guide.read_text(), re.S | re.M)
files = {
    str(path.relative_to(examples)): path.read_text()
    for path in sorted(examples.rglob("*.nix"))
}

failed = False
for name, text in files.items():
    if text not in blocks:
        print(f"docs/deployment.md doesn't show nix/examples/{name} verbatim", file=sys.stderr)
        failed = True
for block in blocks:
    if block not in files.values():
        first = block.splitlines()[0] if block else ""
        print(
            f"docs/deployment.md has a Nix block that isn't an example file: {first}",
            file=sys.stderr,
        )
        failed = True
sys.exit(1 if failed else 0)
