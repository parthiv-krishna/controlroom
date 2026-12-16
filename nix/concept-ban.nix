# The concept-ban gate: fails if a banned term (nix/concept-ban.toml) appears anywhere in the
# tracked tree outside the allowlist there.
#
#   nix build .#checks.x86_64-linux.concept-ban
{ pkgs, src }:
pkgs.runCommand "controlroom-concept-ban" { nativeBuildInputs = [ pkgs.python3 ]; } ''
  python3 ${./concept-ban.py} ${src} ${./concept-ban.toml}
  touch $out
''
