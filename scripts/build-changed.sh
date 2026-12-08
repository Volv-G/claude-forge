#!/usr/bin/env bash
# Build everything the tests need, and the UI only when it has to be built. Meant as a project's `build` toolchain
# command (the dev-loop runs it every round) next to scripts/test-changed.sh. See CONTRIBUTING.md ("Faster builds").
#
#   scripts/build-changed.sh [--dry-run] [-- <extra args for cargo build>]
#
# It runs `cargo build --workspace --tests` (when a Cargo.toml is at the repository root) and, in ui/ (when a
# package.json is there), `npm install && npm run build` -- but only when
#   * a file under ui/ (not ui/dist or ui/node_modules) differs from the merge-base of HEAD with the base branch
#     (default `main`, or $FORGE_BASE; `origin/<base>` is tried when the local branch is missing), committed or
#     not, untracked files included; or
#   * ui/dist/index.html is missing (nothing was built there yet); or
#   * the merge-base can't be found (then it builds everything).
# A change to the Rust code never rebuilds the UI.
#
# --dry-run (or FORGE_BUILD_CHANGED_DRY=1) prints the choice and runs nothing. Needs bash and git.
# Exit code: 0 when everything run passed, the failing command's code otherwise, 2 for an unusable repository.
set -u

dry="${FORGE_BUILD_CHANGED_DRY:-}"
extra=()
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1 ;;
    --) shift; extra=("$@"); break ;;
    -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "build-changed: unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

root="$(git rev-parse --show-toplevel 2>/dev/null)" || { echo "build-changed: not inside a git repository" >&2; exit 2; }
cd "$root" || exit 2

has_cargo=0; [ -f Cargo.toml ] && has_cargo=1
has_ui=0; [ -f ui/package.json ] && has_ui=1
if [ $has_cargo = 0 ] && [ $has_ui = 0 ]; then
  echo "build-changed: no Cargo.toml at the repository root and no ui/package.json: nothing to build" >&2
  exit 2
fi

base="${FORGE_BASE:-main}"
mb=""
for b in "$base" "origin/$base"; do
  if mb="$(git merge-base HEAD "$b" 2>/dev/null)" && [ -n "$mb" ]; then break; fi
  mb=""
done

run_ui=0; ui_why=""
if [ $has_ui = 1 ]; then
  if [ -z "$mb" ]; then
    run_ui=1; ui_why="no merge-base with \`$base\`"
  elif [ ! -f ui/dist/index.html ]; then
    run_ui=1; ui_why="ui/dist is missing"
  else
    ui_changed="$( { git -c core.quotepath=off diff --name-only "$mb" -- ui 2>/dev/null; git -c core.quotepath=off ls-files --others --exclude-standard -- ui 2>/dev/null; } | tr -d '\r' | grep -v -e '^ui/dist/' -e '^ui/node_modules/' | sort -u )"
    if [ -n "$ui_changed" ]; then run_ui=1; ui_why="$(printf '%s\n' "$ui_changed" | grep -c .) file(s) under ui/ changed"; fi
  fi
fi

[ $has_cargo = 1 ] && echo "build-changed: cargo: build --workspace --tests"
if [ $run_ui = 1 ]; then echo "build-changed: ui: npm install && npm run build ($ui_why)"; elif [ $has_ui = 1 ]; then echo "build-changed: ui: skipped (nothing under ui/ changed, ui/dist exists)"; fi

if [ -n "$dry" ]; then
  [ $has_cargo = 1 ] && echo "build-changed: would run: cargo build --workspace --tests ${extra[*]:-}"
  [ $run_ui = 1 ] && echo "build-changed: would run (in ui/): npm install && npm run build"
  exit 0
fi

if [ $has_cargo = 1 ]; then
  cargo build --workspace --tests ${extra[@]+"${extra[@]}"} || exit $?
fi
if [ $run_ui = 1 ]; then
  (cd ui && npm install && npm run build) || exit $?
fi
exit 0
