#!/bin/sh
# docs/install.sh against a fake release on disk: it installs a checked build, under each shell and
# piped as the README shows, takes a pinned version, and refuses a tampered download.
# Then the Homebrew formula the release workflow would publish for that release.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail() {
    echo "tests/install.sh: $*" >&2
    exit 1
}

# A stand-in build for every target, laid out like GitHub's release download URLs.
rel=$tmp/rel/download/v9.9.9
mkdir -p "$tmp/build" "$rel" "$tmp/rel/latest"
printf '#!/bin/sh\necho "spots 9.9.9"\n' >"$tmp/build/spots"
chmod +x "$tmp/build/spots"
for t in aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    tar -czf "$rel/spots-$t.tar.gz" -C "$tmp/build" spots
done
(
    cd "$rel"
    if command -v sha256sum >/dev/null 2>&1; then sha256sum spots-*; else shasum -a 256 spots-*; fi >SHA256SUMS
)
cp -R "$rel" "$tmp/rel/latest/download"
export SPOTS_RELEASES="file://$tmp/rel"

for shell in sh dash bash; do
    command -v "$shell" >/dev/null 2>&1 || continue
    SPOTS_INSTALL_DIR="$tmp/$shell" "$shell" "$repo/docs/install.sh" >/dev/null
    [ "$("$tmp/$shell/spots" --version)" = "spots 9.9.9" ] || fail "nothing installed under $shell"
done
SPOTS_VERSION=9.9.9 SPOTS_INSTALL_DIR="$tmp/piped" sh <"$repo/docs/install.sh" >/dev/null
[ -x "$tmp/piped/spots" ] || fail "nothing installed when piped into sh with a pinned version"

for f in "$tmp"/rel/latest/download/spots-*.tar.gz; do printf x >>"$f"; done
if SPOTS_INSTALL_DIR="$tmp/tampered" sh "$repo/docs/install.sh" >/dev/null 2>"$tmp/err"; then
    fail "installed a tampered build"
fi
grep -q "doesn't match its checksum" "$tmp/err" || fail "unexpected error: $(cat "$tmp/err")"
[ ! -e "$tmp/tampered/spots" ] || fail "a tampered build was left behind"

sh "$repo/.github/formula.sh" 9.9.9 "$rel/SHA256SUMS" >"$tmp/spots.rb"
for t in aarch64-apple-darwin x86_64-apple-darwin; do
    grep -q "url \"https://github.com/ReddragonLR/spots/releases/download/v9.9.9/spots-$t.tar.gz\"" "$tmp/spots.rb" ||
        fail "the formula has no url for $t"
    grep -q "sha256 \"$(grep " spots-$t.tar.gz\$" "$rel/SHA256SUMS" | cut -d' ' -f1)\"" "$tmp/spots.rb" ||
        fail "the formula's checksum for $t is wrong"
done
if command -v ruby >/dev/null 2>&1; then ruby -wc "$tmp/spots.rb" >/dev/null || fail "the formula isn't valid Ruby"; fi

echo "install.sh and the Homebrew formula: ok"
