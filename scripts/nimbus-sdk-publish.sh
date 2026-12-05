#!/bin/bash
#J982_r49_001
# Publish a built NIMBUS SDK at one known place on this Mac, for projects outside kumo (SAGE, ...)
# until the SDK freezes on a release candidate.
#
#   scripts/nimbus-sdk-publish.sh <artifact-dir> [<root>]
#
# <artifact-dir> is what scripts/nimbus-sdk.sh wrote (NIMBUS_SDK_OUT, default build/nimbus-sdk): the
# tarball, its .sha256 and the NIMBUS-SDK.json beside them. <root> defaults to /Volumes/V93/nimbus-sdk.
#
# Layout under <root>:
#   versions/<sdk-name>-g<commit12>[-dirty]/   one extracted SDK per kumo commit, made read-only
#   current -> versions/...                    the one projects use; swapped atomically
#   current.json                               what `current` is (commit, tarball sha256, date)
#   PUBLISHED.tsv                              every publish, appended, never rewritten
#
# Projects point at the link, not a version, so a republish reaches them at their next configure:
#   cmake -DCMAKE_TOOLCHAIN_FILE=/Volumes/V93/nimbus-sdk/current/share/cmake/nimbus.toolchain.cmake ...
#   source /Volumes/V93/nimbus-sdk/current/env.sh        # cargo / nimbus-cc users
# The SDK is relocatable (the toolchain file and env.sh locate the SDK from their own path).
#
# Old versions are never deleted here: a project that pinned one keeps it. Publishing the same
# commit twice is a no-op when the tarball matches and an error when it does not.
set -euo pipefail

fail() { echo "nimbus-sdk-publish: $*" >&2; exit 1; }

[ $# -ge 1 ] && [ $# -le 2 ] || fail "usage: $0 <artifact-dir> [<root>]"
ART="$(cd "$1" && pwd)"
ROOT="${2:-/Volumes/V93/nimbus-sdk}"

shopt -s nullglob
tars=("$ART"/nimbus-sdk-*.tar.xz)
[ ${#tars[@]} -eq 1 ] || fail "expected one nimbus-sdk-*.tar.xz in $ART, found ${#tars[@]}"
TAR="${tars[0]}"
NAME="$(basename "$TAR" .tar.xz)"
MANIFEST="$ART/$NAME.NIMBUS-SDK.json"
[ -f "$TAR.sha256" ] && [ -f "$MANIFEST" ] || fail "$TAR.sha256 or $MANIFEST is missing"

# The tarball must be the one its .sha256 names.
want="$(awk '{print $1}' "$TAR.sha256")"
have="$(shasum -a 256 "$TAR" | awk '{print $1}')"
[ "$want" = "$have" ] || fail "$TAR does not match its .sha256 ($have != $want)"

read -r COMMIT CLEAN VERSION < <(python3 -c '
import json, sys
d = json.load(open(sys.argv[1]))
print(d["source"]["commit"], "clean" if d["source"]["tracked_clean"] else "dirty", d["version"])
' "$MANIFEST")
SLOT="$NAME-g${COMMIT:0:12}"
[ "$CLEAN" = clean ] || SLOT="$SLOT-dirty"

mkdir -p "$ROOT/versions"
DEST="$ROOT/versions/$SLOT"
if [ -e "$DEST" ]; then
    [ "$(cat "$DEST.sha256" 2>/dev/null)" = "$have" ] \
        || fail "$DEST exists from a different tarball; publish a new commit instead"
    echo "nimbus-sdk-publish: $SLOT is already published"
else
    # Extract beside the destination, then rename: a half-extracted SDK is never visible.
    tmp="$(mktemp -d "$ROOT/versions/.incoming.XXXXXX")"
    tar -xJf "$TAR" -C "$tmp"
    [ -f "$tmp/$NAME/share/cmake/nimbus.toolchain.cmake" ] || fail "$TAR has no $NAME/share/cmake/nimbus.toolchain.cmake"
    cp "$MANIFEST" "$tmp/$NAME/PUBLISHED-FROM.NIMBUS-SDK.json"
    mv "$tmp/$NAME" "$DEST"
    rmdir "$tmp"
    echo "$have" > "$DEST.sha256"
    chmod -R a-w "$DEST"
fi

# Swap `current` in one rename (ln -sfn on a directory link is not atomic). Republishing what is
# already current changes nothing but the README.
date="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
if [ "$(readlink "$ROOT/current" 2>/dev/null)" != "versions/$SLOT" ]; then
    ln -s "versions/$SLOT" "$ROOT/.current.new"
    mv -h "$ROOT/.current.new" "$ROOT/current" 2>/dev/null || mv -T "$ROOT/.current.new" "$ROOT/current"
    python3 - "$ROOT/current.json" "$SLOT" "$NAME" "$VERSION" "$COMMIT" "$CLEAN" "$have" "$date" <<'PY'
import json, sys
path, slot, name, version, commit, clean, sha, date = sys.argv[1:]
json.dump({"current": f"versions/{slot}", "name": name, "version": version, "kumo_commit": commit,
           "tracked_clean": clean == "clean", "tarball_sha256": sha, "published": date,
           "toolchain_file": "current/share/cmake/nimbus.toolchain.cmake", "env": "current/env.sh",
           "frozen": False}, open(path + ".new", "w"), indent=2)
open(path + ".new", "a").write("\n")
PY
    mv "$ROOT/current.json.new" "$ROOT/current.json"
    [ -f "$ROOT/PUBLISHED.tsv" ] || printf 'published\tslot\tkumo_commit\ttracked\ttarball_sha256\n' > "$ROOT/PUBLISHED.tsv"
    printf '%s\t%s\t%s\t%s\t%s\n' "$date" "$SLOT" "$COMMIT" "$CLEAN" "$have" >> "$ROOT/PUBLISHED.tsv"
fi
date="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["published"])' "$ROOT/current.json")"

# A README for whoever finds the directory without kumo at hand (rewritten on every publish).
cat > "$ROOT/README.md.new" <<README
# NIMBUS SDK — published builds

The KUMO cross SDK (target \`aarch64-unknown-kumo\`), published here by kumo's
\`scripts/nimbus-sdk-publish.sh\` for projects outside kumo. **Not frozen:** \`current\` moves with
kumo development until the SDK is frozen on a release candidate.

- **Use \`current\`, not a version directory**, unless you need to pin one:
  - CMake: \`-DCMAKE_TOOLCHAIN_FILE=$ROOT/current/share/cmake/nimbus.toolchain.cmake\`
  - cargo / nimbus-cc: \`source $ROOT/current/env.sh\`
  - Re-run your configure after a publish; an existing build keeps the compiler paths it resolved.
- **What \`current\` is:** \`current.json\` (kumo commit, tarball sha256, date). Every publish is in
  \`PUBLISHED.tsv\`.
- **Versions:** \`versions/<sdk>-g<kumo commit>\` are read-only and never removed by the publisher.
  A \`-dirty\` suffix means kumo's tracked tree was not clean when it was built.
- Inside an SDK, \`README.md\` covers the toolchain, and \`NIMBUS-SDK.json\` lists every file and input.

Current: \`$SLOT\` (kumo \`${COMMIT:0:12}\`), published $date.
README
mv "$ROOT/README.md.new" "$ROOT/README.md"

echo "nimbus-sdk-publish: $ROOT/current -> versions/$SLOT"
echo "  cmake -DCMAKE_TOOLCHAIN_FILE=$ROOT/current/share/cmake/nimbus.toolchain.cmake"
echo "  source $ROOT/current/env.sh"
