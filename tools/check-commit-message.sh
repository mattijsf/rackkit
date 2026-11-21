#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
#
# Checks that a commit message's first line follows Conventional Commits:
#   type(optional scope)!: description
# Usage: check-commit-message.sh <file with the message>
#        check-commit-message.sh --subject "<first line>"
set -euo pipefail

types='feat|change|fix|docs|style|refactor|perf|test|build|ci|chore|revert'

if [ "${1:-}" = "--subject" ]; then
    subject=${2:-}
else
    subject=$(grep -v '^#' "$1" | head -n 1)
fi

# commits git writes itself
case "$subject" in
    "Merge "* | "Revert \""* | "fixup! "* | "squash! "*) exit 0 ;;
esac

if ! grep -Eq "^($types)(\([a-z0-9._/-]+\))?!?: [^ ].*[^.]$" <<<"$subject"; then
    {
        echo "Commit message does not follow Conventional Commits:"
        echo "  $subject"
        echo
        echo "Expected: <type>(<scope>): <description>"
        echo "  types: ${types//|/, }"
        echo "  example: fix(studio): phase-lock scrolling level history"
        echo "  no full stop at the end"
    } >&2
    exit 1
fi
