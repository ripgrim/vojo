#!/usr/bin/env bash
# Wait only for this platform's required jobs in the selected main push.
set -euo pipefail
platform=$1
shift
[[ "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Invalid tag: $TAG"; exit 1; }
while true; do
  run=$(gh run view "$RUN" --json headSha,headBranch,event,status,jobs)
  jq -e --arg sha "$GITHUB_SHA" '.headSha == $sha and .headBranch == "main" and .event == "push"' <<<"$run" >/dev/null
  pending=0
  for name in "$@"; do
    result=$(jq -r --arg name "$name" '[.jobs[] | select(.name == $name)] | .[0].conclusion // ""' <<<"$run")
    case "$result" in
      success) ;;
      "") pending=1 ;;
      *) echo "::error::$name ended with $result"; exit 1 ;;
    esac
  done
  if (( !pending )); then break; fi
  if jq -e '.status == "completed"' <<<"$run" >/dev/null; then
    echo "::error::Missing required jobs in run $RUN"
    exit 1
  fi
  sleep 20
done

file="vojo-${TAG#v}-$platform.zip"
gh run download "$RUN" -n "vojo-$platform" -D package
mkdir dist
cp "package/$file" dist/
(cd dist && sha256sum "$file" > SHA256SUMS)
diff -u <(tr -d '\r' < package/SHA256SUMS) dist/SHA256SUMS
