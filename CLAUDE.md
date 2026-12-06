# iphonectl

A small MCP server for driving an iOS 27+ iPhone over USB or Wi-Fi, written to be read and maintained by people.

## How to work here

- Load the `rust-engineer` skill (`.claude/skills/rust-engineer`) before writing Rust. The rules below take
  precedence over it.
- The iphone-control project (github.com/Derrors/iphone-control) is a reference for protocol details only.
  Never copy code from it. If its logic looks wrong, work out the behavior yourself.
- Build and unit tests run on any Unix machine. Device tests need the Mac the phone is plugged into.

## Style

- Rust 2024 edition, stable toolchain, no `unsafe`.
- Prefer plain functions and structs. Add a trait or a generic only when two real callers need it.
- Each module has one job. If a file grows past about 300 lines, look for the seam.
- Errors: use `anyhow` with `.context()` that says what was being attempted. Add a typed error only where a
  caller branches on it. Every message a person sees says what happened and, where possible, what to do.
- Never use `unwrap()` outside tests. Use `expect("why this can't fail")` only for real invariants.
- Code explains itself through clear names and plain structure. A comment is for a constraint or reason the
  code can't show, in plain US English. Never restate the code, use marketing words, or leave a TODO
  without a reason.
- Names are short and concrete. No `utils`, `helpers`, `manager` or `handler`.
- Tests check behavior that could break: protocol framing, coordinate math, parsing. Don't add tests that
  restate the code, or doctests used only as padding.

## Before calling a milestone done

1. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass on Linux and the
   Mac.
2. The milestone's device checklist passes on the real phone.
3. A review pass for correctness, then a taste pass for dead code, needless abstraction and filler.
4. The README matches what the code does.
