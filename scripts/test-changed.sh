#!/usr/bin/env bash
# Run the tests only for what changed. Meant as a project's `test` toolchain command (the dev-loop runs it every
# round) next to a `test_full` command that runs the complete suite once at the end. See docs/projects-api.md
# ("Toolchain") and AGENTS.md ("Testing").
#
#   scripts/test-changed.sh [--dry-run] [-- <extra args for cargo test>]
#
# What counts as changed: every file that differs from the merge-base of HEAD with the base branch (default `main`,
# or $FORGE_BASE; `origin/<base>` is tried when the local branch is missing), committed or not, plus untracked files.
#
# What it runs:
#   * Cargo workspace (Cargo.toml at the repository root): `cargo test -p <crate> ...` for every crate with a changed
#     file and every workspace crate that depends on one (directly or not; `cargo metadata` gives the graph). The whole
#     workspace (`cargo test --workspace`) when a Cargo.toml, Cargo.lock, rust-toolchain or .cargo/ file changed, when a
#     Rust file lies outside every crate, or when the detection fails (no cargo, no perl, no base branch ...).
#   * ui/ (a package.json there): `npm test` in ui/ when a file under ui/ changed; skipped otherwise.
#   * Nothing else is selected: changes to docs and scripts alone run nothing ("nothing to test").
#
# --dry-run (or FORGE_TEST_CHANGED_DRY=1) prints the choice and runs nothing. Needs bash and git; cargo and perl
# (with JSON::PP, part of Git for Windows) for the crate selection. Exit code: 0 when everything run passed or
# nothing was selected, the failing command's code otherwise, 2 for a repository it can't select tests for.
set -u

dry="${FORGE_TEST_CHANGED_DRY:-}"
extra=()
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1 ;;
    --) shift; extra=("$@"); break ;;
    -h|--help) sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "test-changed: unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

root="$(git rev-parse --show-toplevel 2>/dev/null)" || { echo "test-changed: not inside a git repository" >&2; exit 2; }
cd "$root" || exit 2

base="${FORGE_BASE:-main}"
mb=""
for b in "$base" "origin/$base"; do
  if mb="$(git merge-base HEAD "$b" 2>/dev/null)" && [ -n "$mb" ]; then break; fi
  mb=""
done

full_reason=""
changed=""
if [ -z "$mb" ]; then
  full_reason="no merge-base with \`$base\`"
else
  # Tracked files that differ from the merge-base (committed and uncommitted), plus untracked ones.
  changed="$( { git -c core.quotepath=off diff --name-only "$mb" -- 2>/dev/null; git -c core.quotepath=off ls-files --others --exclude-standard 2>/dev/null; } | tr -d '\r' | sort -u )"
fi

has_cargo=0; [ -f Cargo.toml ] && has_cargo=1
has_ui=0; [ -f ui/package.json ] && has_ui=1
if [ $has_cargo = 0 ] && [ $has_ui = 0 ]; then
  echo "test-changed: no Cargo.toml at the repository root and no ui/package.json: nothing to select tests for" >&2
  exit 2
fi

# The Cargo selection, in perl: reads `cargo metadata --no-deps` on stdin and the changed files in $CHANGED;
# prints `FULL <reason>`, `NONE` or `PKGS <name> <name> ...` (then `# ...` notes).
select_crates() {
  CHANGED="$changed" perl -MJSON::PP -e '
    local $/; my $m = decode_json(<STDIN>);
    my $root = $m->{workspace_root}; $root =~ s{\\}{/}g; $root =~ s{/+$}{};
    my (%dir, %rdeps);
    for my $p (@{ $m->{packages} }) {
      my $d = $p->{manifest_path}; $d =~ s{\\}{/}g; $d =~ s{/[^/]*$}{};
      if (lc(substr($d, 0, length $root)) ne lc $root) { print "FULL crate $p->{name} lies outside the repository\n"; exit }
      $d = substr($d, length $root); $d =~ s{^/}{};
      $dir{ $p->{name} } = $d;
    }
    for my $p (@{ $m->{packages} }) {
      for my $dep (@{ $p->{dependencies} }) {
        next unless defined $dep->{path} && exists $dir{ $dep->{name} };
        push @{ $rdeps{ $dep->{name} } }, $p->{name};
      }
    }
    my (%hit, @notes);
    for my $f (grep { length } split /\n/, ($ENV{CHANGED} // "")) {
      if ($f =~ m{^(Cargo\.lock|rust-toolchain(\.toml)?|\.cargo/)} || $f =~ m{(^|/)Cargo\.toml$}) { print "FULL $f changed\n"; exit }
      my ($best, $len) = (undef, -1);
      for my $n (keys %dir) {
        my $d = $dir{$n};
        my $in = $d eq "" ? ($f =~ m{^(src|tests|benches|examples)/} || $f eq "build.rs") : (index($f, "$d/") == 0);
        if ($in && length($d) > $len) { ($best, $len) = ($n, length $d) }
      }
      if (defined $best) { $hit{$best} = 1; push @notes, "$f -> $best" }
      elsif ($f =~ m{\.rs$} || $f eq "build.rs") { print "FULL $f is a Rust file outside every crate\n"; exit }
    }
    my @todo = keys %hit; my %sel = %hit;
    while (my $n = shift @todo) { for my $r (@{ $rdeps{$n} // [] }) { next if $sel{$r}++; push @todo, $r } }
    print %sel ? "PKGS " . join(" ", sort keys %sel) . "\n" : "NONE\n";
    my %dep = map { $_ => 1 } grep { !$hit{$_} } keys %sel;
    print "# changed crates: ", join(" ", sort keys %hit) || "(none)", "\n";
    print "# depending on them: ", join(" ", sort keys %dep) || "(none)", "\n" if %dep;
    print "# $_\n" for @notes[0 .. ($#notes > 19 ? 19 : $#notes)];
  '
}

cargo_args=()    # empty = nothing to run
cargo_note=""
if [ $has_cargo = 1 ]; then
  if [ -n "$full_reason" ]; then
    cargo_args=(--workspace); cargo_note="whole workspace ($full_reason)"
  else
    sel=""
    if command -v cargo >/dev/null 2>&1 && command -v perl >/dev/null 2>&1; then
      meta="$(cargo metadata --no-deps --format-version 1 --offline 2>/dev/null)" || meta=""
      [ -n "$meta" ] && sel="$(printf '%s' "$meta" | select_crates 2>/dev/null | tr -d '\r')"
    fi
    head_line="$(printf '%s\n' "$sel" | head -n 1)"
    case "$head_line" in
      PKGS\ *)
        for p in ${head_line#PKGS }; do cargo_args+=(-p "$p"); done
        cargo_note="crates: ${head_line#PKGS }" ;;
      NONE)
        cargo_note="no Rust crate affected" ;;
      FULL\ *)
        cargo_args=(--workspace); cargo_note="whole workspace (${head_line#FULL })" ;;
      *)
        cargo_args=(--workspace); cargo_note="whole workspace (detection failed: cargo, perl or cargo metadata unavailable)" ;;
    esac
    notes="$(printf '%s\n' "$sel" | grep '^#' || true)"
  fi
fi

run_ui=0
if [ $has_ui = 1 ]; then
  if [ -n "$full_reason" ] || printf '%s\n' "$changed" | grep -q '^ui/'; then run_ui=1; fi
fi

echo "test-changed: base ${mb:+$(git rev-parse --short "$mb") (}$base${mb:+)}, $(printf '%s\n' "$changed" | grep -c .) changed file(s)"
[ -n "$cargo_note" ] && echo "test-changed: cargo: $cargo_note"
[ -n "${notes:-}" ] && printf '%s\n' "$notes" | sed 's/^# /test-changed:   /'
if [ $run_ui = 1 ]; then echo "test-changed: ui: npm test"; elif [ $has_ui = 1 ]; then echo "test-changed: ui: skipped (no change under ui/)"; fi

if [ ${#cargo_args[@]} = 0 ] && [ $run_ui = 0 ]; then echo "test-changed: nothing to test"; exit 0; fi
if [ -n "$dry" ]; then
  [ ${#cargo_args[@]} -gt 0 ] && echo "test-changed: would run: cargo test ${cargo_args[*]}${extra[*]:+ -- ${extra[*]}}"
  [ $run_ui = 1 ] && echo "test-changed: would run: (cd ui && npm test)"
  exit 0
fi

rc=0
if [ ${#cargo_args[@]} -gt 0 ]; then
  echo "test-changed: running: cargo test ${cargo_args[*]}"
  cargo test "${cargo_args[@]}" "${extra[@]+"${extra[@]}"}" || rc=$?
fi
if [ $run_ui = 1 ]; then
  echo "test-changed: running: npm test (ui/)"
  (cd ui && npm test) || { c=$?; [ $rc = 0 ] && rc=$c; }
fi
exit $rc
