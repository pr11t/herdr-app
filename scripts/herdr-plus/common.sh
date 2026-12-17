# shellcheck shell=bash disable=SC2034
# Shared by scripts/herdr-plus/*: sourced, not run. Plain bash 3 (macOS's
# own bash runs these too). HERDR-PLUS.md says what this fork is; each
# script's header says what it does.
#
# The branch main is upstream's tag v<X>, then our commits, each
# with exactly one `Herdr-Plus: <id>` trailer:
#   tooling   first: HERDR-PLUS.md, scripts/herdr-plus/, the herdr-plus-*
#             workflows, a line in README.md pointing at HERDR-PLUS.md, and
#             upstream's workflows and dependabot.yml deleted. Made again
#             at each move (scripts/herdr-plus/move).
#   <feature> one commit per feature, self-contained.
# Work happens on other branches (update, <id>/<topic>); scripts/herdr-plus/land
# folds a work branch into this shape. Scripts find commits by trailer,
# never by subject or SHA.
set -euo pipefail

UPSTREAM_URL="https://github.com/herdrdev/herdr-app"
UPSTREAM_REMOTE="${HERDR_PLUS_UPSTREAM:-upstream}"
RELEASES="https://releases.herdr.dev"
MAIN="main"
UPDATE="update"
ARTIFACT="herdr-plus-macos-aarch64"

die() { echo "herdr-plus: $*" >&2; exit 1; }
say() { echo "herdr-plus: $*" >&2; }

cd "$(git rev-parse --show-toplevel)"
# In CI, commits the scripts make need a committer.
if [[ -n "${GITHUB_ACTIONS:-}" ]] && ! git config user.email >/dev/null; then
  git config --global user.name "github-actions[bot]"
  git config --global user.email "41898282+github-actions[bot]@users.noreply.github.com"
fi
GIT_DIR_ABS="$(git rev-parse --absolute-git-dir)"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Scripted git: no remembered resolutions, no editor.
G=(git -c rerere.enabled=false -c core.editor=true)

# Herdr's version in a commit: Cargo.toml's, which upstream's release checks
# its tag against.
version_of() { git show "$1:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1; }

# The newest Herdr upstream has published: a tag is only a request, the
# release is what its updater reads.
released() { curl -fsSL "$RELEASES/app/latest.json" | jq -r .version; }

# Whether version $1 is newer than $2.
newer() { [[ "$1" != "$2" && "$(printf '%s\n%s\n' "$1" "$2" | sort -V | tail -1)" == "$1" ]]; }

upstream_remote() {
  git remote get-url "$UPSTREAM_REMOTE" >/dev/null 2>&1 || git remote add "$UPSTREAM_REMOTE" "$UPSTREAM_URL"
  echo "$UPSTREAM_REMOTE"
}

# Upstream's tag $1 here, fetched from upstream if it's missing. Never
# pushed to the fork.
ensure_tag() {
  git rev-parse -q --verify "refs/tags/$1" >/dev/null && return 0
  local depth=()
  [[ "$(git rev-parse --is-shallow-repository)" == true ]] && depth=(--depth=1)
  git fetch -q --no-tags ${depth[@]+"${depth[@]}"} "$(upstream_remote)" "refs/tags/$1:refs/tags/$1" ||
    die "upstream has no tag $1"
}

# A branch: the local one, else the fork's (origin/).
branch_ref() {
  if git rev-parse -q --verify "refs/heads/$1" >/dev/null; then echo "$1"
  elif git rev-parse -q --verify "refs/remotes/origin/$1" >/dev/null; then echo "origin/$1"
  else return 1; fi
}

describe() { git log -1 --format='%h "%s"' "$1"; }

# gh acts on this fork only. In a fork, gh's default repository is the
# parent (Herdr's): every gh call goes through GH_REPO, set from CI's
# repository or origin, never upstream's. fork_repo dies without one.
if [[ -z "${GH_REPO:-}" ]]; then
  if [[ -n "${GITHUB_REPOSITORY:-}" ]]; then
    GH_REPO="$GITHUB_REPOSITORY"
  elif url="$(git remote get-url origin 2>/dev/null)"; then
    GH_REPO="$(sed -E 's#^(ssh://)?(git@github\.com[:/]|https://github\.com/)##; s#\.git$##' <<<"$url")"
  fi
fi
export GH_REPO="${GH_REPO:-}"
fork_repo() {
  [[ -n "$GH_REPO" ]] || die "no fork to act on: set GH_REPO=<owner>/<repo> or an origin remote"
  case "$GH_REPO" in
    herdrdev/* | */herdr-app.git) die "GH_REPO is $GH_REPO: this acts on the fork only, never on Herdr's repository" ;;
  esac
  echo "$GH_REPO"
}

# --- Paths --------------------------------------------------------------

# The tooling commit's own files.
TOOLING_PATHS=(HERDR-PLUS.md scripts/herdr-plus ':(glob).github/workflows/herdr-plus-*.yml')
NOT_TOOLING=(. ':(exclude)HERDR-PLUS.md' ':(exclude)scripts/herdr-plus' ':(exclude,glob).github/workflows/herdr-plus-*.yml')
is_tooling_path() {
  case "$1" in HERDR-PLUS.md | scripts/herdr-plus/* | .github/workflows/herdr-plus-*.yml) return 0 ;; esac
  return 1
}

# --- The stack ----------------------------------------------------------

trailer() { git log -1 --format="%(trailers:key=$2,valueonly,unfold)" "$1" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//' | grep -v '^$' || true; }

# stack <base> <tip>: one line per commit of ours, oldest first: <sha> <id>.
# Dies unless every commit has exactly one Herdr-Plus trailer, ids are
# unique, the first is tooling and there are no merges.
stack() {
  local base="$1" tip="$2" sha ids id n=0 seen=" "
  [[ -z "$(git rev-list --merges "$base..$tip")" ]] || die "merge commits between $base and $tip: our commits go one by one"
  for sha in $(git rev-list --reverse "$base..$tip"); do
    ids="$(trailer "$sha" Herdr-Plus)"
    [[ -n "$ids" && "$(wc -l <<<"$ids" | tr -d ' ')" == 1 ]] ||
      die "$(describe "$sha"): needs exactly one Herdr-Plus trailer (a work commit? land the branch: scripts/herdr-plus/land)"
    id="$ids"
    [[ "$id" =~ ^[a-z0-9]+(-[a-z0-9]+)*$ && "$id" != "$UPDATE" ]] || die "$(describe "$sha"): '$id' isn't an id (lowercase, digits, dashes; not '$UPDATE')"
    [[ "$seen" != *" $id "* ]] || die "$(describe "$sha"): a second commit for $id"
    [[ $n -gt 0 || "$id" == tooling ]] || die "$(describe "$sha"): the first commit must be tooling's"
    [[ $n -eq 0 || "$id" != tooling ]] || die "$(describe "$sha"): tooling's commit comes first"
    seen="$seen$id "
    n=$((n + 1))
    echo "$sha $id"
  done
  [[ $n -gt 0 ]] || die "no commits of ours on $base"
}

# The base of a stack: upstream's tag for the Herdr version it carries.
base_of() {
  local v
  v="$(version_of "$1")"
  ensure_tag "v$v"
  echo "v$v"
}

features() { awk '$2 != "tooling" { print $2 }'; }
owner_of() { awk -v id="$1" '$2 == id { print $1 }'; }

# make_tooling <src> [<moved from>]: in the current directory (a checkout
# of upstream's tag), the tooling commit: our files as <src> has them,
# upstream's automation deleted, README.md's pointer. Made, never rebased:
# upstream editing a workflow or its README would otherwise conflict.
make_tooling() {
  local src="$1" from="${2:-}" files=() f
  while IFS= read -r f; do
    if is_tooling_path "$f"; then files+=("$f"); fi
  done < <(git ls-tree -r --name-only "$src" -- HERDR-PLUS.md scripts/herdr-plus .github/workflows)
  [[ ${#files[@]} -gt 0 ]] || die "$src has none of our files"
  git checkout -q "$src" -- "${files[@]}"
  local gone=()
  while IFS= read -r f; do gone+=("$f"); done < <(git ls-files .github/workflows .github/dependabot.yml .github/dependabot.yaml | while read -r p; do is_tooling_path "$p" || echo "$p"; done)
  if [[ ${#gone[@]} -gt 0 ]]; then git rm -q -- "${gone[@]}"; fi
  if [[ -f README.md ]] && ! grep -q 'HERDR-PLUS.md' README.md; then
    awk -v note="> **herdr-plus:** Herdr with a few additions, unofficial. What they are: [HERDR-PLUS.md](HERDR-PLUS.md)." '
      NR == 1 && /^# / { print; print ""; print note; next }
      NR == 1 { print note; print "" }
      { print }' README.md >README.md.new
    mv README.md.new README.md
    git add README.md
  fi
  {
    echo "chore: herdr-plus tooling and readme"
    echo
    echo "HERDR-PLUS.md (what this fork adds, linked from README.md),"
    echo "scripts/herdr-plus/ and the herdr-plus-* workflows. Upstream's"
    echo "workflows and dependabot are deleted, so only ours run here. Made"
    echo "again at each move to a new Herdr (scripts/herdr-plus/move)."
    if [[ ${#gone[@]} -gt 0 ]]; then echo; echo "Deleted: ${gone[*]}"; fi
    echo
    echo "Herdr-Plus: tooling"
    if [[ -n "$from" ]]; then echo "Moved-From: $from"; fi
  } | "${G[@]}" commit -q -F -
}

# scratch: a new detached worktree at $1; prints its path. Removed by
# drop_scratch.
scratch() {
  local wt
  wt="$(mktemp -d "${TMPDIR:-/tmp}/herdr-plus.XXXXXX")"
  git worktree add -q --detach "$wt" "$1"
  echo "$wt"
}
drop_scratch() { git worktree remove --force "$1" 2>/dev/null || true; }
