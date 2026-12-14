#!/usr/bin/env python3
"""
Comment on all open pull requests in StellarDevHub/soroban-playground:
"Pr under review, I will get back to you if i find any wrong implementations."
"""

import json
import subprocess
import sys
import time

COMMENT_TEXT = "Pr under review, I will get back to you if i find any wrong implementations."

def main():
    print("Fetching list of all open pull requests...")
    res = subprocess.run(
        ["gh", "pr", "list", "--state", "open", "--limit", "300", "--json", "number,title,author"],
        capture_output=True, text=True, check=True
    )
    prs = json.loads(res.stdout)
    total = len(prs)
    print(f"Found {total} open pull requests.")

    success_count = 0
    skipped_count = 0

    for i, pr in enumerate(prs, start=1):
        num = pr["number"]
        author = pr.get("author", {}).get("login", "unknown")
        title = pr.get("title", "")[:40]

        # Check if already commented on this PR
        try:
            view_res = subprocess.run(
                ["gh", "pr", "view", str(num), "--json", "comments"],
                capture_output=True, text=True, check=True
            )
            comments_data = json.loads(view_res.stdout).get("comments", [])
            already_commented = any(
                COMMENT_TEXT in c.get("body", "") and c.get("author", {}).get("login") == "ayomideadeniran"
                for c in comments_data
            )
            if already_commented:
                print(f"[{i:3d}/{total}] ℹ PR #{num} by @{author}: Already commented. Skipping.")
                skipped_count += 1
                continue
        except Exception as e:
            # If check fails, proceed to comment
            pass

        print(f"[{i:3d}/{total}] Commenting on PR #{num} by @{author} ({title})...")
        try:
            cmd = ["gh", "pr", "comment", str(num), "--body", COMMENT_TEXT]
            subprocess.run(cmd, capture_output=True, text=True, check=True)
            success_count += 1
            print(f"  ✓ Comment posted on PR #{num}")
        except subprocess.CalledProcessError as e:
            print(f"  ✗ Failed to comment on PR #{num}: {e.stderr.strip()}")

        time.sleep(1.0)  # Rate limit protection

    print("\n" + "=" * 60)
    print(f"Done! Posted: {success_count}, Skipped (already commented): {skipped_count}, Total: {total}")
    print("=" * 60)

if __name__ == "__main__":
    main()
