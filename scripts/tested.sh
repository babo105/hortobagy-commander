#!/bin/sh
# tested.sh owner/repository commit
# Prints tested=true if CI passed on a pull request with exactly the files of this commit, otherwise tested=false.
# Any doubt or error means false: then the release runs the tests itself.
repo=$1
sha=$2
tree=$(gh api "repos/$repo/git/commits/$sha" --jq .tree.sha) || tree=
if [ -n "$tree" ]; then
    for head in $(gh api "repos/$repo/commits/$sha/pulls" --jq '.[] | select(.merged_at != null) | .head.sha'); do
        [ "$(gh api "repos/$repo/git/commits/$head" --jq .tree.sha)" = "$tree" ] || continue
        runs=$(gh api "repos/$repo/actions/workflows/ci.yml/runs?head_sha=$head&status=success" --jq .total_count) || continue
        if [ "${runs:-0}" -gt 0 ]; then
            echo "Tested in a pull request at $head" >&2
            echo "tested=true"
            exit 0
        fi
    done
fi
echo "Not tested as it is, so the release runs the tests" >&2
echo "tested=false"
