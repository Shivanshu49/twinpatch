#!/usr/bin/env bash
# Opens the real race screen with two fake agents, so that you can try all keys.
# No sign-in and no credits. Everything is in one temporary folder, which is deleted at the end.
#
# Run it from any folder, in a real terminal:  bash scripts/demo.sh
set -eu

if ! [ -t 0 ] || ! [ -t 1 ]; then
  echo "error: the race screen needs a real terminal" >&2
  exit 1
fi

# Build twinpatch and the fake agent. The first time, this can take a few minutes.
repository=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export CARGO_TARGET_DIR="$repository/target"
(cd "$repository" && cargo build --locked --bin twinpatch --example fake_agent)

# Bash runs these traps only after twinpatch ended. So twinpatch can clean up first.
folder=$(mktemp -d "${TMPDIR:-/tmp}/twinpatch-demo-XXXXXX")
trap 'rm -rf -- "$folder"; echo "The demo folder $folder is deleted."' EXIT
trap 'exit 1' INT TERM HUP

# Keep the demo away from your history, your worktrees and your git settings.
export XDG_CACHE_HOME="$folder/cache" XDG_DATA_HOME="$folder/data"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE

export FAKE_AGENT="$CARGO_TARGET_DIR/debug/examples/fake_agent"
mkdir -p "$folder/orders/tests"
cd "$folder/orders"

cat > orders.sh <<'END'
# Prints the orders, one in each line.
seq 1 5
END

cat > tests/all_test.sh <<'END'
[ "$(sh orders.sh | wc -l)" -eq 5 ] || { echo "not ok 1 - prints all orders"; exit 1; }
END

# The pause makes the checks and the cross-tests slow enough to see them.
cat > check.sh <<'END'
sleep 2
for test in tests/*_test.sh; do
  echo "$test"
  sh "$test" || exit 1
done
END

# Each word after "$FAKE_AGENT" is one action, see examples/fake_agent.rs.
# This agent asks for permission, and it rejects a limit of 0. Its test wants that too.
# `sed` removes a color code that the fake agent puts into its question for the tests.
cat > agent-a.sh <<'END'
"$FAKE_AGENT" \
  'say:I am a fake agent, without AI.\n' 'wait:2000' \
  'say:I read orders.sh.\n' 'wait:2000' \
  'say:I want to add a note. May I?\n' \
  'ask:NOTES.md=orders.sh has a limit now.' 'wait:2000' \
  'say:\nI add the limit. 0 is an error.\n' 'wait:3000' \
  'write:orders.sh=# Prints the orders, one in each line. Usage: sh orders.sh [limit]\nlimit=${1:-5}\nif [ "$limit" -lt 1 ]; then\n  echo "the limit must be 1 or more" >&2\n  exit 1\nfi\nseq 1 5 | head -n "$limit"\n' \
  'say:I write a test for limit 0.\n' 'wait:3000' \
  'write:tests/zero_test.sh=if sh orders.sh 0; then echo "not ok 1 - rejects limit 0"; exit 1; fi\n' \
  'say:I am finished.\n' | sed -u 's/\\u001b\[31m//g'
END

# This agent forgets the limit of 0, so the test of the other agent fails on its code.
cat > agent-b.sh <<'END'
"$FAKE_AGENT" \
  'say:I am a fake agent, without AI.\n' 'wait:3000' \
  'say:I read orders.sh.\n' 'wait:3000' \
  'say:I add the limit.\n' 'wait:4000' \
  'write:orders.sh=# Prints the orders, one in each line. Usage: sh orders.sh [limit]\nseq 1 5 | head -n "${1:-5}"\n' \
  'say:I write a test for limit 2.\n' 'wait:4000' \
  'write:tests/two_test.sh=[ "$(sh orders.sh 2 | wc -l)" -eq 2 ] || { echo "not ok 1 - prints 2 orders"; exit 1; }\n' \
  'say:I am finished.\n'
END

cat > twinpatch.toml <<'END'
[project]
check = "sh check.sh"

[race]
agents = ["fake-a", "fake-b"]

[agents.fake-a]
command = "sh agent-a.sh"

[agents.fake-b]
command = "sh agent-b.sh"
END

git init -q -b main
git add -A
git -c user.name=demo -c user.email=demo@localhost commit -q -m "start"

cat <<'END'

This is a demo. Both agents are fake, so it uses no credits.
Type y to start. After 5 seconds, fake-a asks you a question: press y or n.

  Tab  other agent        d  diff           a  apply the result
  c    compare            t  cross-tests    x  stop this agent
  Esc  close a page       arrows  scroll    q  quit (press it twice)

END

"$CARGO_TARGET_DIR/debug/twinpatch" race "Add a limit to orders.sh" || true

printf '\nChanges in the demo project now (empty if you applied nothing):\n'
git status --short
