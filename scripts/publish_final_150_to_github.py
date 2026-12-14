#!/usr/bin/env python3
"""
Final Production Gate: 150 Master Issues Publisher for Soroban Playground
Publishes issues from data/final_production_150_issues.json to GitHub via gh CLI.

Usage:
  # Dry-run test (prints what will be posted without creating issues):
  python3 scripts/publish_final_150_to_github.py --dry-run --count 3

  # Publish 50 Smart Contract issues (#161 - #210):
  python3 scripts/publish_final_150_to_github.py --category CONTRACT

  # Publish 50 Backend issues (#211 - #260):
  python3 scripts/publish_final_150_to_github.py --category BACKEND

  # Publish 50 Frontend issues (#261 - #310):
  python3 scripts/publish_final_150_to_github.py --category FRONTEND

  # Publish all 150 issues with rate-limit protection:
  python3 scripts/publish_final_150_to_github.py --all --delay 2.0
"""

import argparse
import json
import os
import subprocess
import sys
import time

def get_existing_labels():
    try:
        res = subprocess.run(
            ["gh", "label", "list", "--limit", "400", "--json", "name"],
            capture_output=True, text=True, check=True
        )
        data = json.loads(res.stdout)
        return {item["name"].lower(): item["name"] for item in data}
    except Exception as e:
        print(f"Warning: Could not fetch labels: {e}", file=sys.stderr)
        return {}

def ensure_label_exists(label_name, existing_labels, dry_run=False):
    norm = label_name.strip().lower()
    alias_map = {
        "contracts": "contract",
        "ci-cd": "devops",
        "docker": "devops",
        "infrastructure": "backend",
        "state": "architecture: state-management",
        "ui": "module: editor-ui",
        "nextjs": "frontend"
    }
    target_label = alias_map.get(norm, label_name.strip())
    target_norm = target_label.lower()

    if target_norm in existing_labels:
        return existing_labels[target_norm]

    if dry_run:
        return target_label

    print(f"  + Creating missing label '{target_label}' on repository...")
    try:
        subprocess.run(
            ["gh", "label", "create", target_label, "--color", "1D76DB", "--description", "Final Production Gate label"],
            capture_output=True, text=True, check=True
        )
        existing_labels[target_norm] = target_label
        return target_label
    except Exception as e:
        return None

def publish_issue(issue, existing_labels, dry_run=False):
    title = f"[{issue['category']}-{issue['id']}] {issue['title']}"
    
    # Resolve category and topic labels
    raw_labels = list(issue.get("labels", []))

    resolved_labels = []
    for raw in raw_labels:
        ensured = ensure_label_exists(raw, existing_labels, dry_run)
        if ensured:
            resolved_labels.append(ensured)

    labels_str = ",".join(resolved_labels)

    lang = "rust" if issue["category"] == "CONTRACT" else "javascript"
    body = f"""## Description
{issue['description']}

## Location
`{issue['location']}`:
```{lang}
{issue['code']}
```

## Impact
{issue['impact']}

## Required Fix
"""
    for fix in issue["fix"]:
        body += f"- {fix}\n"

    body += f"\n## Reference\n{issue['reference']}\n\n---\n*Part of the Soroban Playground Final Production Readiness Gate.*"

    if dry_run:
        print(f"[DRY-RUN] Would create issue #{issue['id']}: {title}")
        print(f"          Labels: {labels_str}")
        print(f"          Location: {issue['location']}")
        return True

    cmd = [
        "gh", "issue", "create",
        "--title", title,
        "--body", body
    ]
    if labels_str:
        cmd.extend(["--label", labels_str])

    print(f"Creating issue #{issue['id']}: {title}...")
    try:
        res = subprocess.run(cmd, capture_output=True, text=True, check=True)
        print(f"  ✓ Created: {res.stdout.strip()}")
        return True
    except subprocess.CalledProcessError as e:
        print(f"  ✗ Failed to create issue #{issue['id']}: {e.stderr.strip()}", file=sys.stderr)
        return False

def main():
    parser = argparse.ArgumentParser(description="Publish 150 Final Production Issues to GitHub")
    parser.add_argument("--all", action="store_true", help="Publish all 150 issues")
    parser.add_argument("--category", choices=["CONTRACT", "BACKEND", "FRONTEND"], help="Publish issues for specific category (50 issues)")
    parser.add_argument("--start", type=int, default=161, help="Start issue ID (default 161)")
    parser.add_argument("--count", type=int, default=50, help="Number of issues to publish")
    parser.add_argument("--delay", type=float, default=2.0, help="Delay in seconds between creations (default 2.0s to respect rate limits)")
    parser.add_argument("--dry-run", action="store_true", help="Dry run without creating actual GitHub issues")
    args = parser.parse_args()

    json_path = os.path.join(os.getcwd(), "data", "final_production_150_issues.json")
    if not os.path.exists(json_path):
        print(f"Error: {json_path} not found. Run scripts/generate_final_150_issues.py first.", file=sys.stderr)
        sys.exit(1)

    with open(json_path, "r", encoding="utf-8") as f:
        issues = json.load(f)

    if args.category:
        selected = [i for i in issues if i["category"] == args.category]
    elif args.all:
        selected = issues
    else:
        selected = [i for i in issues if args.start <= i["id"] < args.start + args.count]

    print(f"Found {len(selected)} issues matching selection criteria (dry_run={args.dry_run}).")
    existing_labels = get_existing_labels()

    published_count = 0
    for idx, issue in enumerate(selected):
        success = publish_issue(issue, existing_labels, dry_run=args.dry_run)
        if success:
            published_count += 1
            if not args.dry_run and idx < len(selected) - 1:
                time.sleep(args.delay)

    print(f"\nCompleted! {published_count}/{len(selected)} issues processed successfully.")

if __name__ == "__main__":
    main()
