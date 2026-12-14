#!/usr/bin/env python3
"""
Close all 30 pre-November 2026 issues so repository focus shifts to the
150 Final Production Gate issues (#1931 - #2080).
"""

import json
import subprocess
import time
import sys

def main():
    print("Fetching open issues created before 2026-11-01...")
    res = subprocess.run(
        ["gh", "issue", "list", "--state", "open", "--limit", "300", "--json", "number,title,createdAt"],
        capture_output=True, text=True, check=True
    )
    all_open = json.loads(res.stdout)
    old_issues = [i for i in all_open if i["createdAt"] < "2026-11-01"]

    print(f"Found {len(old_issues)} old issues to close.")

    closed_count = 0
    comment_text = "Closing pre-November issue to focus exclusively on the 150 Final Production Gate issues (#1931 – #2080)."

    for idx, issue in enumerate(old_issues):
        num = issue["number"]
        title = issue["title"]
        print(f"Closing issue #{num}: {title}...")
        try:
            subprocess.run(
                ["gh", "issue", "close", str(num), "--comment", comment_text],
                capture_output=True, text=True, check=True
            )
            print(f"  ✓ Closed #{num}")
            closed_count += 1
            if idx < len(old_issues) - 1:
                time.sleep(1.0)
        except subprocess.CalledProcessError as e:
            print(f"  ✗ Failed to close #{num}: {e.stderr.strip()}", file=sys.stderr)

    print(f"\nDone! Successfully closed {closed_count}/{len(old_issues)} old issues.")

if __name__ == "__main__":
    main()
