# Advanced Issues Batch 9: Mixed Issues (#321 - #340)

## Issue #321: [QUALITY] Code Style Enforcement with Prettier and ESLint Configuration

**Labels:** `quality, code-style, production-critical`

### Description
Code style is inconsistent across the codebase. Some files use Prettier, others use ESLint-only formatting. Mixed indentation (tabs vs spaces), trailing newlines, and quote styles cause unnecessary diff noise and review friction.

### Location
`backend/src/` and `frontend/src/`:
```javascript
// Inconsistent: some files Prettier-formatted, others ESLint-only
// Mixed: tabs vs spaces indentation
// Missing: trailing comma enforcement, quote preferences
```
```

### Impact
Pull requests show 20+ formatting diffs unrelated to logic changes. Code review time increased by ~30%. New contributors confused by style inconsistencies.

### Required Fix
- Configure Prettier for both `backend/` and `frontend/` with consistent config: `printWidth: 2, tabWidth: 2, useTabs: false, semi: true, singleQuote: false`.
- Add Prettier config to root `package.json` with `scripts: { format: "prettier --write .", check: "prettier --check ." }`.
- Add ESLint plugin: `eslint-plugin-prettier` with `prettier` rule at `level: "warn"`.
- Add Husky pre-commit hook: `npx prettier --write .` before every commit.
- Add `lint:check` and `lint:fix` scripts in root `package.json`.
- Emit `CodeStyleUnified` event with `files_formatted`, `files_checks_passed`, `ci_status` for dashboard.

### Reference
Prettier Configuration Guidelines.

---

## Issue #303: [QUALITY] Git Commit Message Convention and Enforcement

**Labels:** `quality, git, production-critical`

### Description
Commit messages lack conventional commit format. No standard: `type: scope(description)`. PR titles and changelog generation inconsistent.

### Location
`.github/`:
```bash
# No commit message validation
# PR titles: "fix thing" instead of "fix: authentication flow"
```
```

### Impact
Changelog generation impossible. `git log --graph --oneline` difficult to read. Automated release notes (`standard-version`) fail. Version history unclear.

### Required Fix
- Install `commitizen` and configure `conventional commit` types: `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `chore`.
- Add `commitlint` with `cz-conventional-commit` preset and `extends: ["@commitlint/config-conventional"]`.
- Enforce commit message format in pre-commit hook: `npx commitlint --from=HEAD --edit` (or commit-msg hook).
- Generate `CHANGELOG.md` automatically via `standard-version` or `conventional-changelog`.
- Emit `CommitMessageConvention` event with `commit_hash`, `conventional_type`, `changelog_updated` for CI dashboard.

### Reference
Conventional Commits Specification.

---

## Issue #304: [QUALITY] Dependency Vulnerability Scanning with Snyk and GitHub Dependabot

**Labels:** `quality, security, production-critical`

### Description
No automated dependency vulnerability scanning. New vulnerabilities discovered in `node_modules` or `contracts/` dependencies go undetected until public disclosure.

### Location
`package.json`:
```json
// No "audit" script, no Dependabot configuration
// No snyk integration in CI
```
```

### Impact
Known vulnerabilities (CVEs) remain unpatched for months. Supply chain attack vector. Regulatory compliance failure (SOC 2, ISO 27001).

### Required Fix
- Enable GitHub Dependabot: `.github/dependabot.yml` with weekly schedule, `open-pull-requests: 5`, version updates for `npm` and `docker`.
- Integrate `snyk/actions/node` in CI workflow with `--severity-threshold=high`.
- Add `npm audit --audit-level=high` to CI pipeline `fail-on` errors.
- Add `dependencies` devDependency: `snyk` with `npx snyk test` script.
- Emit `DependencyScanned` event with `vulnerabilities_found`, `severity`, `fix_available` for dashboard.

### Reference
GitHub Dependabot Documentation.

---