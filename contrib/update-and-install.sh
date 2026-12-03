#!/usr/bin/env bash
# Fork helper: bring the current branch up to date with upstream mitos, push it
# to the fork, then build and install it as the `ms` on PATH.
#
#   contrib/update-and-install.sh [--profile NAME] [--no-push]
#
# --profile  Cargo profile to build (default: opt, the one release builds use).
# --no-push  Merge and install locally without pushing to origin.
#
# The build is installed to $XDG_DATA_HOME/mitos/<branch>/bin (slashes in the
# branch name become dashes) and ~/.local/bin/ms is pointed at it.
set -euo pipefail

upstream_url=https://github.com/mitos-editor/mitos.git
profile=opt
push=1

while [[ $# -gt 0 ]]; do
  case $1 in
    --profile) profile=${2:?--profile requires a profile name}; shift 2 ;;
    --no-push) push=0; shift ;;
    -h|--help) sed -n '2,12s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

branch=$(git symbolic-ref --quiet --short HEAD) || { echo "not on a branch" >&2; exit 1; }
if [[ -n $(git status --porcelain --untracked-files=no) ]]; then
  echo "working tree has uncommitted changes; commit or stash them first" >&2
  exit 1
fi

git remote get-url upstream >/dev/null 2>&1 || git remote add upstream "$upstream_url"
git fetch upstream
git fetch origin

# Pick up anything pushed from another machine before merging upstream.
if git rev-parse --verify --quiet "origin/$branch" >/dev/null; then
  git merge --ff-only "origin/$branch"
fi
git merge --no-edit upstream/main

if (( push )); then
  git push origin "$branch"
  # Keep the fork's main identical to upstream; skip quietly if it has diverged.
  git push origin upstream/main:main || echo "note: origin/main has diverged from upstream; left as is" >&2
fi

root="${XDG_DATA_HOME:-$HOME/.local/share}/mitos/${branch//\//-}"
cargo xtask install --root "$root" --profile "$profile"

mkdir -p "$HOME/.local/bin"
ln -sfn "$root/bin/ms" "$HOME/.local/bin/ms"
echo "$HOME/.local/bin/ms -> $root/bin/ms"
"$HOME/.local/bin/ms" --version
