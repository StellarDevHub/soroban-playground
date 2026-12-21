#!/usr/bin/env python3
"""
Remove 'Stellar Wave' label from all open issues in StellarDevHub/soroban-playground.
"""

import json
import subprocess
import sys
import time

def main():
    print("Fetching open issues with 'Stellar Wave' label...")
    res = subprocess.run(
        ["gh", "issue", "list", "--state", "open", "--label", "Stellar Wave", "--limit", "300", "--json", "number,title"],
        capture_output=True, text=True, check=True
    )
    issues = json.loads(res.stdout)
    total = len(issues)
    print(f"Found {total} open issues with 'Stellar Wave' label.")

    if total == 0:
        print("No open issues have 'Stellar Wave' label. All clean!")
        return

    # Process in batches of 15
    batch_size = 15
    for i in range(0, total, batch_size):
        batch = issues[i:i + batch_size]
        numbers = [str(item["number"]) for item in batch]
        print(f"[{i+1}-{min(i+batch_size, total)}/{total}] Removing 'Stellar Wave' from issues: {', '.join(numbers)}...")
        
        cmd = ["gh", "issue", "edit"] + numbers + ["--remove-label", "Stellar Wave"]
        subprocess.run(cmd, check=True)
        time.sleep(1.0)

    print("Verification: Checking if any open issues still have 'Stellar Wave' label...")
    verify_res = subprocess.run(
        ["gh", "issue", "list", "--state", "open", "--label", "Stellar Wave", "--limit", "10", "--json", "number"],
        capture_output=True, text=True, check=True
    )
    remaining = json.loads(verify_res.stdout)
    if len(remaining) == 0:
        print("Success! All open issues have had 'Stellar Wave' label removed.")
    else:
        print(f"Warning: {len(remaining)} issues still have the label.")

if __name__ == "__main__":
    main()
