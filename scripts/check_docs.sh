#!/bin/bash
# Checks Moodle requirement M4: every Rust function has a `///` doc comment (inputs and outputs).
#
# Input:  none; scans crates/**/*.rs.
# Output: one line per undocumented function (file:line: signature); exit code 1 if any.
#         Attributes (#[...]) between the doc comment and the `fn` are allowed.
set -uo pipefail
cd "$(dirname "$0")/.."

missing=0
while IFS= read -r file; do
	awk -v f="$file" '
		/^[[:space:]]*\/\/\// { doc = 1; next }
		/^[[:space:]]*#\[/    { next }
		/^[[:space:]]*(pub(\([a-z]+\))? )?(async )?(const )?(unsafe )?fn [a-zA-Z_]/ {
			if (!doc) { printf "%s:%d: %s\n", f, NR, $0; bad = 1 }
		}
		{ doc = 0 }
		END { exit bad }
	' "$file" || missing=1
done < <(find crates -name '*.rs' -not -path '*/target/*' | sort)

[ $missing -eq 0 ] && echo "every function is documented"
exit $missing
