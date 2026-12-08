#!/usr/bin/env bash
# Acceptance (design §1, §4, spec §6.6, §11): `controlroom-agentd serve` runs real pi through the
# controlroom-pi bundle (with @controlroom/pi from extensions/pi) under the pinned nono at level
# strict, with fake credentials and a local mock model; a fake controller in the test plays the
# workspace's host. See tests/acceptance.rs and tests/self_healing.rs (agents never need a manual
# restart: their HTTPS mock model is reached through nono's TLS interception, with a test CA made
# here). Needs Nix, Landlock and pi:
#
#   crates/agentd/scripts/acceptance-pi-nono.sh               # both test files
#   crates/agentd/scripts/acceptance-pi-nono.sh <test name>   # tests matching a name
#
# HOME and the XDG dirs point into a scratch root under /var/tmp (nono refuses a state dir
# under /tmp, which its system groups grant, and sockets need short paths). Everything is
# removed afterwards; the user's own pi config is never read.
set -euo pipefail

repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
work=$(mktemp -d /var/tmp/cr-acc.XXXXXX)
cleanup() { chmod -R u+w "$work" 2>/dev/null || true; rm -rf "$work"; }
[ -n "${CR_KEEP:-}" ] || trap cleanup EXIT

nix build -o "$work/nono" "$repo#nono"
nix build -o "$work/pi-bundle" "$repo#controlroom-pi"
openssl=$(nix build --no-link --print-out-paths nixpkgs#openssl.bin)/bin/openssl
export CR_TEST_PI_BUNDLE
CR_TEST_PI_BUNDLE=$(readlink -f "$work/pi-bundle")
export CR_TEST_NONO="$work/nono/bin/nono"
export CR_TEST_ROOT="$work"
version=$("$CR_TEST_NONO" --version)
[ "$version" = "nono 0.80.0" ] || { echo "expected nono 0.80.0, got: $version" >&2; exit 1; }

# A test CA and a certificate for localhost, valid two days, for the HTTPS mock model.
export CR_TEST_TLS_DIR="$work/tls"
mkdir -p "$CR_TEST_TLS_DIR"
(
  cd "$CR_TEST_TLS_DIR"

  ec=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes)
  "$openssl" req -x509 "${ec[@]}" -days 2 -subj /CN=controlroom-test-ca \
    -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign \
    -keyout ca.key -out ca.pem 2>/dev/null
  "$openssl" req "${ec[@]}" -subj /CN=localhost -keyout localhost.key -out localhost.csr 2>/dev/null
  printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > ext
  "$openssl" x509 -req -in localhost.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 \
    -extfile ext -out localhost.pem 2>/dev/null
)

cd "$repo"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
cargo test -q -p controlroom-agentd --test acceptance --test self_healing --no-run
cargo build -q -p controlroom-fake-agent
mkdir -p "$work/home" "$work/xdg"/{config,data,state,cache}
HOME="$work/home" XDG_CONFIG_HOME="$work/xdg/config" XDG_DATA_HOME="$work/xdg/data" \
  XDG_STATE_HOME="$work/xdg/state" XDG_CACHE_HOME="$work/xdg/cache" PI_CODING_AGENT_DIR="" \
  cargo test -p controlroom-agentd --test acceptance --test self_healing -- --ignored --nocapture "$@"
