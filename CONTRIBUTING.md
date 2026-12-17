# Contributing to YAZIO Butler

Use English for code, tests, docs and Git history. Check the [milestones](https://github.com/kvnlnk/yazio-butler-mcp/milestones) for planned work. Discuss changes to the public tool contract in an issue before submitting a large patch.

## Development

Use rustup with the checked-in toolchain, a C compiler and CMake. From the repository root, run these checks.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
```

With cargo-deny and cargo-llvm-cov installed, run the dependency and coverage checks locally.

```sh
cargo deny --workspace --all-features --locked check
cargo llvm-cov --package butler-core --all-features --locked
```

## From issue to merge

1. Branch from the latest main. Use a short description like `feat/product-search`, `fix/duplicate-entries` or `docs/hermes-setup`. Omit task numbers.
2. Write a failing test that captures observable behavior. Verify the failure, implement the smallest fix, then refactor while the tests pass.
3. Use synthetic data. Live credentials and real diary exports must stay out of fixtures, logs and PRs.
4. Use English [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) for both commits and PR titles, for example `fix(diary): preserve pending entries after restart`. Link issues in the PR body with `Closes #123`.
5. Explain the behavior change and how you tested it. Update the tool reference and examples when behavior changes.
6. Merge once checks pass and review findings are resolved. Merge commits and rebases are welcome. Squashing is optional.

## Releasing

Check the changelog and live compatibility checklist, then update the workspace version and lockfile together. A matching stable tag on main, such as `v0.1.0`, runs CI and builds the Linux archives. Never create a release to test the workflow.
