<p align="center">
  <img src="assets/logo/henosis-banner.svg" alt="Henosis — the standard library is the language" width="100%">
</p>

<p align="center">
  <a href="https://github.com/Dynesshely/Henosis/actions/workflows/ci.yml"><img src="https://github.com/Dynesshely/Henosis/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-3B6EA5?style=flat-square&logo=gnu&logoColor=white" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/rust-1.85%2B-D96539?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.85+">
  <img src="https://img.shields.io/badge/status-prototype-E5A33C?style=flat-square" alt="Status: prototype">
  <a href="https://github.com/Dynesshely/Henosis/stargazers"><img src="https://img.shields.io/github/stars/Dynesshely/Henosis?style=flat-square&logo=github&color=16161A" alt="Stars"></a>
</p>

# Henosis

## Introduction

Henosis (Greek *ἕνωσις*, "union") is a programming language built on a single bet: **the standard library is not an ecosystem attached to the language — it is part of the language.**

Most languages stay small and leave general-purpose work to third-party packages. Henosis ships it: text, collections, iterators, time, regular expressions, JSON, HTTP, files, processes, logging and testing all arrive with the compiler, share one naming scheme, and move with the language version — **15 modules documented so far (11 `core` + 4 `std`); the `std` layer, especially `fs` / `net` / `process` / `test`, is still partial.**

The project is a **working prototype with three execution paths**. Lexer, parser, formatter, language server, tree-walking interpreter and most of the standard library work today; the C and LLVM backends are generated from a shared MIR, and the language itself is not yet stable.

| Path | What it is | Coverage |
|---|---|---|
| Interpreter | the semantic definition | all 66 runnable examples (the `.out` files) |
| C backend | proves the semantics are portable | see `crates/henosis/tests/ir_path_parity.rs` |
| LLVM backend | the optimisation route | see `crates/henosis/tests/ir_to_llvm_coverage.rs` |

"Byte-identical" is enforced by tests, not promised by documentation: every backend's compiled output must match the interpreter exactly.

## Why a new language

- **One way to do a thing.** A closed library surface is cheaper to learn than five competing idioms for the same job.
- **Declarative direction.** `record`, chains and the `|>` pipeline (ADR 0041) are implemented today. `view` is still **reserved syntax**: parsed, but not implemented yet (see `docs/roadmap.md` known gaps and issue #9).
- **Failure is a value.** `Result` and `T?`, with no `unwrap` and no exceptions — the compiler will not let you skip handling it.
- **Machine-checkable by construction.** The examples are the specification and formatting is enforced, so tooling can reason about source code instead of guessing.

## How to install

Henosis builds from source and needs **Rust 1.85 or newer** (edition 2024). A C compiler (`clang` or `cc`, or `HENOSIS_CC` to override) is required for both native backends — the LLVM backend emits IR and then links it with the shared runtime using the same toolchain.

```bash
git clone https://github.com/Dynesshely/Henosis.git
cd Henosis
cargo build --release
./target/release/henosis --version
```

On Windows, use the wrapper script — it picks a complete MSVC toolset when the default one is missing:

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 build --release
```

Editor support ships separately: a VS Code extension with syntax highlighting, completion and LSP integration lives in `editors/vscode`.

## Platforms

**Windows, Ubuntu, and macOS are all officially supported.** Required CI runs the build, tests, formatting, lint and DCO checks on all three platforms; native backend bugs on any of them get normal bug-fix priority.

## Packages

Packages today cover the P1 manifest/directory-build layer and the local-only package stage (Option A): `henosis.toml` manifests, `@std` modules, `henosis build|run|test <dir>`, and `henosis new <dir>` for a minimal package scaffold.

Local `path` dependencies are resolved offline from the manifest:

```toml
[dependencies.util]
owner = "me"
path = "../util"
```

The dependency package must declare `[project].name = "util"`; import its entry with `@me/util`, or a module under its source root with `@me/util/<module>`. Only local `path` sources are loaded. `version` / `git` sources are rejected as later P2 work; registry downloads, version solving, and lockfiles also remain out of scope. See [0032 §9](docs/decisions/0032-package-and-build.md).

## Your first Henosis

Write `hello.henosis`:

```henosis
print("hello, world")
```

Run it:

```bash
henosis run hello.henosis
```

Chains are the everyday surface — collections, lazy iterators and closed option sets:

```henosis
let xs = [1, 2, 3, 4, 5, 6]
print(xs.iter().map(x => x * x).filter(x => x % 2 == 0).to(.list))
```

Errors are values too:

```henosis
switch Integer.parse("42") {
    Ok(v) => print("parsed {v}")
    Err(e) => print("failed: {e}")
}
```

## How to contribute

- **Read the decisions first.** Every syntax rule has an ADR in `docs/decisions/` explaining why it exists; proposals without that context are hard to evaluate.
- **Executable examples are the specification.** A syntax change is accepted only when the 66 runnable programs still pass. `examples/` also contains syntax, scenario, and benchmark samples that are not all executed:

```bash
cargo test
cargo run --quiet -- format --check examples
cargo run --quiet -- lint examples/runnable
```

- **Open questions go to `docs/open-questions.md`** before they become pull requests.
- Issues and pull requests are welcome; small, focused changes with a test are the easiest to merge. Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, review expectations, and the DCO sign-off requirement. 中文入口见 [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md).

See [docs/roadmap.md](docs/roadmap.md) for what works today, what is left, and what comes next.

## Structure

```text
crates/henosis/   lexer, parser, formatter, semantic checks, interpreter, MIR (HIR + MIR)
                  and the C + LLVM generators built on it
                  (37 files, ~75.1k lines of Rust; 962 unit + 299 integration tests)
examples/         executable specification — syntax samples, runnable programs, real scenarios
docs/             architecture, ADRs, standard library reference
editors/vscode/   language server client and editor integration
assets/           brand assets (banner, logo, icons)
scripts/          build helpers
```

## Stars History

<p align="center">
  <a href="https://star-history.com/#Dynesshely/Henosis&Date">
    <img alt="Star history" src="https://api.star-history.com/svg?repos=Dynesshely/Henosis&type=Date&theme=dark" width="92%">
  </a>
</p>

## Contributors

<p align="center">
  <a href="https://github.com/Dynesshely/Henosis/graphs/contributors">
    <img alt="Contributors" src="https://contrib.rocks/image?repo=Dynesshely/Henosis">
  </a>
</p>

## LICENSE

Henosis is released under the **GNU Affero General Public License v3.0**. The full text is in [LICENSE](LICENSE).

AGPL-3.0 keeps modified versions open — including versions offered to users over a network.

**Additional licensing.** If AGPL-3.0 does not fit your case — for example, embedding Henosis in a closed-source product, or operating a modified version as a service without publishing your changes — a separate license can be granted. Open an issue, reach out to [@Dynesshely](https://github.com/Dynesshely), or write to dynesshely@gmail.com.

Copyright © 2026 Dynesshely.
