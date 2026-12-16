# The concept-ban gate: fails if a banned term appears in the tree outside the allowlist.
#
#   python3 concept-ban.py <tree> <rules.toml>
#
# The rules file (nix/concept-ban.toml) holds the banned patterns and the allowlist. Every
# tracked text file is scanned except the files the rules exclude (README.md, LICENSE, the
# rules file and the self-test samples). A match is allowed when an allowlist entry's `path`
# glob matches the file and its `match` regex matches a span of the same line that covers the
# match.
import fnmatch
import os
import re
import sys
import tomllib


def main() -> int:
    tree, rules_path = sys.argv[1], sys.argv[2]
    with open(rules_path, "rb") as f:
        rules = tomllib.load(f)
    banned = [re.compile(p) for p in rules["banned"]]
    allow = [(a["path"], re.compile(a["match"])) for a in rules["allow"]]
    for a in rules["allow"]:
        assert a.get("reason", "").strip(), f"allowlist entry without a reason: {a}"
    hits = 0
    for root, dirs, files in os.walk(tree):
        dirs[:] = [d for d in dirs if d != ".git"]
        for name in files:
            path = os.path.relpath(os.path.join(root, name), tree)
            if any(fnmatch.fnmatch(path, x) for x in rules["exclude"]):
                continue
            try:
                with open(os.path.join(root, name), encoding="utf-8") as f:
                    lines = f.read().split("\n")
            except (UnicodeDecodeError, OSError):
                continue
            spans = [m for p, m in allow if fnmatch.fnmatch(path, p)]
            for number, line in enumerate(lines, 1):
                allowed = [(s.start(), s.end()) for m in spans for s in m.finditer(line)]
                for pattern in banned:
                    for hit in pattern.finditer(line):
                        if any(a <= hit.start() and hit.end() <= b for a, b in allowed):
                            continue
                        hits += 1
                        print(f"{path}:{number}: {hit.group(0)!r}: {line.strip()[:160]}")
    if hits:
        print(f"{hits} banned term(s); remove them or add a narrow entry to {os.path.basename(rules_path)}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
