#!/bin/bash
# Script to create GitHub issues from advanced issues batches
# Usage: ./create_issues.sh [max_issues]

MAX_ISSUES=${1:-100}  # Default: create 100 issues
COUNTER=0

# Process each batch file
for batch_num in 1 2 3 4 5 6 7 8 9 10; do
    batch_file="ADVANCED_ISSUES_BATCH_${batch_num}.md"
    if [ ! -f "$batch_file" ]; then
        echo "Batch file $batch_file not found, skipping..."
        continue
    fi
    
    echo "Processing $batch_file..."
    
    # Read the file and extract issues
    # Each issue format: ## Issue #161: [CONTRACT] Title
    # Labels: `contract, testing, soroban-sdk, production-critical, launch-gate`
    # Description, Location, Impact, Required Fix, Reference sections
    
    in_issue=0
    issue_count=0
    issue_title=""
    issue_labels=""
    issue_body=""
    section=""
    
    while IFS= read -r line || [ -n "$line" ]; do
        # Check for issue start: ## Issue #XXX:
        if echo "$line" | grep -qE '^## Issue #[0-9]+:'; then
            # If we have an existing issue and haven't hit the limit, create it
            if [ "$COUNTER" -lt "$MAX_ISSUES" ] && [ -n "$issue_title" ]; then
                # Format labels
                IFS=',' read -ra labels_array <<< "$issue_labels"
                gh_labels=""
                for label in "${labels_array[@]}"; do
                    # Trim whitespace
                    label=$(echo "$label" | xargs)
                    gh_labels="$gh_labels --label \"$label\""
                done
                
                # Create the issue
                body_file=$(mktemp)
                printf '%s' "$issue_body" > "$body_file"
                
                result=$(gh issue create --repo StellarDevHub/soroban-playground \
                    --title "$issue_title" \
                    $gh_labels \
                    --body-file "$body_file" 2>&1)
                
                issue_url=$(echo "$result" | grep -o 'https://github.com/[^ ]*' || true)
                echo "Created issue $((COUNTER+1)): $issue_title -> $issue_url"
                
                COUNTER=$((COUNTER+1))
                issue_count=$((issue_count+1))
                
                # Stop if we've hit the limit
                if [ "$COUNTER" -ge "$MAX_ISSUES" ]; then
                    rm -f "$body_file"
                    break 2
                fi
            fi
            
            # Reset for new issue
            in_issue=1
            issue_count=0
            issue_title=""
            issue_labels=""
            issue_body=""
            section=""
            
            # Extract title (after "## Issue #XXX: ")
            issue_title=$(echo "$line" | sed -E 's/^## Issue #[0-9]+: //')
        elif [ "$in_issue" -eq 1 ]; then
            # Check for Labels line
            if echo "$line" | grep -qE '^\*\*Labels:\*\*'; then
                # Extract labels
                issue_labels=$(echo "$line" | sed -E 's/\*\*Labels:\*\*\s*\`(.*)\`/\1/')
                continue
            fi
            
            # Check for section headers
            if echo "$line" | grep -qE '^### Description|^### Location|^### Impact|^### Required Fix|^### Reference'; then
                section=$(echo "$line" | sed -E 's/### //')
                continue
            fi
            
            # Add content to body based on section
            if [ -n "$section" ]; then
                # Add line to body, but skip the section header line itself
                body_line=$(echo "$line" | sed 's/^### //')
                if [ -n "$body_line" ]; then
                    issue_body="${issue_body}${body_line}"$'\n'
                fi
            fi
        fi
    done < "$batch_file"
    
    # Create the last issue in the batch if we haven't hit the limit
    if [ "$in_issue" -eq 1 ] && [ "$COUNTER" -lt "$MAX_ISSUES" ] && [ -n "$issue_title" ]; then
        IFS=',' read -ra labels_array <<< "$issue_labels"
        gh_labels=""
        for label in "${labels_array[@]}"; do
            label=$(echo "$label" | xargs)
            gh_labels="$gh_labels --label \"$label\""
        done
        
        body_file=$(mktemp)
        printf '%s' "$issue_body" > "$body_file"
        
        result=$(gh issue create --repo StellarDevHub/soroban-playground \
            --title "$issue_title" \
            $gh_labels \
            --body-file "$body_file" 2>&1)
        
        issue_url=$(echo "$result" | grep -o 'https://github.com/[^ ]*' || true)
        echo "Created issue $((COUNTER+1)): $issue_title -> $issue_url"
        
        COUNTER=$((COUNTER+1))
        issue_count=$((issue_count+1))
        rm -f "$body_file"
    fi
    
    echo "Processed batch $batch_num: $issue_count issues extracted"
    
    if [ "$COUNTER" -ge "$MAX_ISSUES" ]; then
        echo "Reached maximum issue count of $MAX_ISSUES"
        break
    fi
done

echo ""
echo "========================================="
echo "Successfully created $COUNTER issues out of requested $MAX_ISSUES"
echo "========================================="
