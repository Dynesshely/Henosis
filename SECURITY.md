# Security Policy

Henosis is a **prototype**; no version is currently supported for production use. Security reports are still welcome and will be handled as quickly as possible.

## Reporting a vulnerability

**Do not open a public issue.** Use GitHub's private vulnerability reporting:

https://github.com/Dynesshely/Henosis/security/advisories/new

If that is unavailable, email **dynesshely@gmail.com** with:

- the affected version or commit;
- a minimal reproduction;
- impact and suggested fix, if known.

Please avoid including real secrets, customer data, or production logs in the report. Use synthetic examples.

## Scope

Relevant areas include the compiler/interpreter, generated C/LLVM code, the native runtime, the LSP server, and the VS Code extension. Issues in third-party dependencies should be reported upstream as well.

There is no bug bounty at this time.
