# Contributing to Henosis

Thanks for helping. Henosis is a **prototype**: the language, standard library, and ABI are not stable yet. Small, focused contributions with a test are the easiest to review.

## Where to start

- Documentation, examples, diagnostics, and tests are always useful.
- Look for issues labelled `good first issue` or `help wanted`.
- For a language or syntax change, open an issue first and read the relevant ADR in `docs/decisions/`.
- Avoid large refactors or new syntax in a first PR; they need an ADR and coordination.

## Development setup

Requirements: **Rust 1.85+** and a C compiler (`clang` or `cc`; `HENOSIS_CC` overrides the choice). The native backends need the compiler; the interpreter does not.

```bash
cargo build
cargo test
cargo run --quiet -- format --check examples
cargo run --quiet -- lint examples/runnable
```

On Windows, `scripts/cargo.ps1` selects a complete MSVC toolset when the default one is missing:

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 build
pwsh -NoProfile -File .\scripts\cargo.ps1 test
```

The full three-way and sweep checks are Windows PowerShell scripts and are optional for a normal PR:

```powershell
pwsh -NoProfile -File .\scripts\three-way.ps1
pwsh -NoProfile -File .\scripts\sweep.ps1
```

**Windows, Ubuntu, and macOS are all officially supported platforms.** Required CI runs the build, tests, formatting, lint and DCO checks on all three; native backend bugs on any platform get normal bug-fix priority (decision #18).

## Architecture map

```text
crates/henosis/src/lexer.rs / parser.rs / cst.rs   front end and lossless CST
crates/henosis/src/symbols.rs / check.rs           names, arity, member access, `?` propagation, partial typing
crates/henosis/src/lower.rs / ir.rs                AST -> HIR/MIR
crates/henosis/src/eval.rs                         tree-walking interpreter (semantic definition)
crates/henosis/src/ir_to_c.rs / ir_to_llvm.rs      two native code generators
crates/henosis/src/lsp.rs / completion.rs / fmt.rs / lint.rs   editor-facing tools, all in the `henosis` binary
```

A syntax change is not complete until it is reflected in **parser, formatter, LSP, completion, and linter** and covered by the corpus. See `AGENTS.md` for the repository's engineering rules.

## Packages

"Packages" today means the P1 manifest/directory-build layer plus local-only `path` dependencies and `henosis new <dir>` (0032 §9, Option A). A path dependency needs an explicit `owner` and is imported as `@<owner>/<pkg>` from its own `henosis.toml` / source root; the dependency's `[project].name` must match the dependency key. `version` / `git` sources are rejected: there is still no registry, network package manager, version solver, or lockfile. Full P2 remains a later milestone. See [0032 §9](docs/decisions/0032-package-and-build.md).

## Pull request checklist

- [ ] The change is focused and explained in the PR description.
- [ ] `cargo test` passes locally.
- [ ] `cargo run --quiet -- format --check examples` passes.
- [ ] `cargo run --quiet -- lint examples/runnable` has no errors (warnings are allowed).
- [ ] Docs / ADR updated when behaviour or syntax changes.
- [ ] No secrets, private paths, tokens, or customer data in the diff.
- [ ] Commits are signed off (see below).

Commit messages use `type(scope): summary`, for example `feat(ir): ...` or `docs(stdlib): ...`. Chinese and English are both acceptable.

## Licensing and sign-off

Henosis is licensed under **AGPL-3.0-only** (see `LICENSE`). By submitting a contribution you certify the **Developer Certificate of Origin 1.1** (see `DCO`) and license your contribution under AGPL-3.0-only.

Add the sign-off to every commit:

```bash
git commit -s -m "docs: explain ..."
```

The README mentions a separate commercial licensing option. External contributions are **not** automatically included in that option: it applies only to code whose copyright is held by the project owner unless a separate written agreement is made. If that matters for your contribution, contact the maintainer before opening the PR.

We use DCO rather than a CLA to keep the contribution path lightweight. This may be revisited if the project adopts a CLA for commercial relicensing. The contribution-license path is **deferred** (2026-12-19, issue #13): the current AGPL-3.0-only + DCO policy stands, and external contributions are not automatically included in the commercial option.

## AI-assisted contributions

AI-assisted work is welcome. You are responsible for understanding the change, its license provenance, and its tests. Disclose substantial AI generation in the PR description; do not paste generated code you cannot explain or maintain.

## Communication

Design documents and most internal docs are written in Chinese; English issues and PRs are welcome. The maintainer will translate when needed. Response is best-effort: this is currently a single-maintainer project.

Branch protection currently requires the three platform checks plus DCO and one approving review. Admin bypass remains enabled during the single-maintainer stage; commit signatures are not required. These governance choices are **deferred** (2026-12-19, issue #19) until a second regular maintainer/reviewer joins.

Security reports: **do not open a public issue**. See `SECURITY.md`.
