# The concept-ban gate: fails if a banned term (nix/concept-ban.toml) appears anywhere in the
# tracked tree outside the allowlist there. A self-test first proves the patterns still match
# (nix/concept-ban-samples.txt) and still pass clean text.
#
#   nix build .#checks.x86_64-linux.concept-ban
{ pkgs, src }:
pkgs.runCommand "controlroom-concept-ban" { nativeBuildInputs = [ pkgs.python3 ]; } ''
  scan() { python3 ${./concept-ban.py} "$1" ${./concept-ban.toml}; }

  while IFS= read -r sample; do
    case $sample in '#'* | "") continue ;; esac
    rm -rf banned && mkdir banned && printf '%s\n' "$sample" > banned/sample.txt
    if scan banned > out.txt || ! grep -q '^sample.txt:1:' out.txt; then
      echo "concept-ban self-test: '$sample' did not fail the gate"; cat out.txt; exit 1
    fi
  done < ${./concept-ban-samples.txt}

  mkdir clean
  echo 'A contact grant (contact_grant, ContactGrant, contactGrant), invalid_grant, hostPlatform.' > clean/sample.txt
  scan clean || { echo "concept-ban self-test: clean text failed the gate"; exit 1; }

  scan ${src}
  touch $out
''
