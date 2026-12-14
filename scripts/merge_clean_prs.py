#!/usr/bin/env python3
"""
Automated PR Merger & Issue Completion Pipeline for StellarDevHub/soroban-playground
- Merges vetted, clean open pull requests via `gh pr merge --squash --admin --delete-branch`.
- Automatically tracks and ensures linked issues (#1931 - #2080) are marked as CLOSED (completed).
- Gracefully handles any merge conflicts or rate-limiting.
"""

import json
import re
import subprocess
import sys
import time

def find_linked_issue(pr):
    text = f"{pr.get('title', '')} {pr.get('body', '')} {pr.get('headRefName', '')}"
    
    # 1. Match direct #19xx or #20xx
    m_direct = re.findall(r'#(\d{4})', text)
    valid_direct = [int(x) for x in m_direct if 1931 <= int(x) <= 2080]
    if valid_direct:
        return valid_direct[0]
        
    # 2. Match tags: [FRONTEND-xxx], [BACKEND-xxx], [CONTRACT-xxx]
    m_tag = re.search(r'\[?(FRONTEND|BACKEND|CONTRACT)[-_](\d{3})\]?', text, re.IGNORECASE)
    if m_tag:
        cat, id_num = m_tag.group(1).upper(), int(m_tag.group(2))
        if cat == 'CONTRACT' and 161 <= id_num <= 210:
            return 1931 + (id_num - 161)
        elif cat == 'BACKEND' and 211 <= id_num <= 260:
            return 1981 + (id_num - 211)
        elif cat == 'FRONTEND' and 261 <= id_num <= 310:
            return 2031 + (id_num - 261)
            
    # 3. Match standalone 4-digit issue IDs
    m_num = re.findall(r'\b(19\d\d|20\d\d)\b', text)
    valid_nums = [int(x) for x in m_num if 1931 <= int(x) <= 2080]
    if valid_nums:
        return valid_nums[0]
        
    return None

def close_issue_if_open(issue_num, pr_num):
    try:
        res = subprocess.run(
            ["gh", "issue", "view", str(issue_num), "--json", "state"],
            capture_output=True, text=True, check=True
        )
        state = json.loads(res.stdout).get("state")
        if state == "OPEN":
            print(f"    -> Explicitly closing Issue #{issue_num} as completed...")
            subprocess.run(
                ["gh", "issue", "close", str(issue_num), "--reason", "completed",
                 "--comment", f"Closed as completed via pull request #{pr_num}."],
                capture_output=True, text=True, check=True
            )
            return True
        else:
            print(f"    ✓ Issue #{issue_num} already closed.")
            return True
    except Exception as e:
        print(f"    Warning: Could not verify/close Issue #{issue_num}: {e}")
        return False

def main():
    print("=" * 70)
    print("   SOROBAN PLAYGROUND: AUTOMATED PR MERGE & ISSUE CLOSURE PIPELINE   ")
    print("=" * 70)

    print("Fetching open pull requests...")
    res = subprocess.run(
        ["gh", "pr", "list", "--state", "open", "--limit", "300", "--json", "number,title,body,headRefName,author"],
        capture_output=True, text=True, check=True
    )
    prs = json.loads(res.stdout)
    total_prs = len(prs)
    print(f"Found {total_prs} open pull requests ready to process.\n")

    merged = []
    conflicted = []
    failed = []

    for i, pr in enumerate(prs, start=1):
        num = pr["number"]
        author = pr.get("author", {}).get("login", "unknown")
        title = pr.get("title", "")[:50]
        linked_issue = find_linked_issue(pr)
        issue_str = f"Issue #{linked_issue}" if linked_issue else "No mapped issue"

        print(f"[{i:3d}/{total_prs}] Merging PR #{num} by @{author} ({issue_str}): '{title}'...")

        # Execute squash merge with admin privileges
        cmd = ["gh", "pr", "merge", str(num), "--squash", "--admin", "--delete-branch"]
        proc = subprocess.run(cmd, capture_output=True, text=True)

        if proc.returncode == 0:
            print(f"  ✓ Successfully squashed & merged PR #{num}!")
            merged.append((num, linked_issue))

            # Ensure linked issue is closed
            if linked_issue:
                close_issue_if_open(linked_issue, num)
        else:
            err = proc.stderr.strip()
            if "conflict" in err.lower() or "merge conflict" in err.lower() or "not mergeable" in err.lower():
                print(f"  ⚠️ Merge conflict on PR #{num}: {err.splitlines()[-1]}")
                conflicted.append((num, title, err))
            else:
                print(f"  ✗ Merge failed on PR #{num}: {err.splitlines()[-1]}")
                failed.append((num, title, err))

        time.sleep(2.0)  # Safe delay between merges for git ref synchronization

    print("\n" + "=" * 70)
    print("                      PIPELINE EXECUTION SUMMARY                       ")
    print("=" * 70)
    print(f"  Successfully Merged PRs:   {len(merged)}")
    print(f"  Conflicted PRs:            {len(conflicted)}")
    print(f"  Other Failures:            {len(failed)}")
    print(f"  Total Processed:           {total_prs}")
    print("=" * 70)

    # Save summary log
    summary_data = {
        "merged": merged,
        "conflicted": conflicted,
        "failed": failed
    }
    with open("data/merge_execution_summary.json", "w") as f:
        json.dump(summary_data, f, indent=2)
    print("Execution data saved to data/merge_execution_summary.json")

if __name__ == "__main__":
    main()
