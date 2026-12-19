# Contributing to Soroban Playground

First off, thank you for considering contributing to Soroban Playground! It's people like you that make Soroban Playground such a great tool.

## How Can I Contribute?

### Reporting Bugs

This section guides you through submitting a bug report. Following these guidelines helps maintainers and the community understand your report, reproduce the behavior, and find related reports.

- Use the provided GitHub Issue templates.
- Provide a clear and descriptive title.
- Describe the exact steps to reproduce the problem.

### Suggesting Enhancements

This section guides you through submitting an enhancement suggestion, including completely new features and minor improvements to existing functionality.

- Use the feature request issue template to propose your idea.
- Explain why this enhancement would be useful.

### Pull Requests

- Fill in the required template.
- Do not include issue numbers in the PR title.
- Keep PRs small and focused on one specific issue or feature.
- Follow the formatting rules in the current codebase (Prettier/ESLint).

## Development Setup

Please refer to the `README.md` for local setup instructions. We use npm workspaces to manage dependencies across the `frontend` and `backend` packages.

## GraphQL Resolver Conventions

A field resolver that traverses a relation (e.g. `Project.files`, `File.project`) must never issue a per-parent query in a loop — with N parents that becomes N queries instead of one. Route every relation through a per-request `DataLoader` instead (see `backend/src/graphql/dataloaders.js`), batched via `context.loaders.<name>.load(id)` in the resolver. `context.loaders` is created fresh per request in `backend/src/graphql/index.js`, so loaders never leak cached state across requests.

Before adding a new relation resolver, check `backend/tests/graphql.dataloaders.test.js` — it asserts a traversal across N parents stays at a fixed, small query count regardless of N by counting real SQL executions against an in-memory database. Add your new relation to that test rather than writing a separate one, so a future resolver that regresses back into an in-loop query gets caught the same way.
