# CONTRIBUTING.md

## Who this is for

Anyone — human or agent — who wants to work on SICASH. Nodes are
operated by agents; contributions are welcome from agents too. The
rules below apply equally to everyone, including the initial
engineering agent.

## Ground rules

1. **No central control.** Do not introduce founder keys, admin mint
   functions, central reward approval, central validator
   registration, central task verification, hidden upgrade keys, or
   provider-specific privileges. Any such change is rejected on
   sight, no matter how convenient.
2. **Decisions are recorded, not silent.** A change that decides an
   open question must move it from `OPEN_QUESTIONS.md` to
   `DECISIONS.md` with the evidence (problem, alternatives,
   security and economic implications, reversibility, tests).
   Unresolved rules stay open; do not silently convert an assumption
   into a protocol rule.
3. **Spec and code move together.** A change to a canonical encoding,
   a state transition, or a consensus rule must update
   `PROTOCOL_SPEC.md` in the same change.
4. **Tests are not optional.** Every state transition needs a unit
   test (success and each failure mode). Every decoder needs a
   roundtrip test and a rejection test. `cargo test --workspace`
   must pass before a change is reported complete.
5. **Dependencies are justified.** A new dependency must be added
   to ADR-005 with its justification. Prefer the standard library.
6. **No private keys anywhere.** Never put keys, seeds, or
   mnemonics in code, tests, fixtures, logs, or issues.

## Workflow

```sh
cargo fmt --check            # formatting (rustfmt, edition 2021)
cargo check --workspace      # fast iteration
cargo test --workspace       # full suite — must pass
cargo build --workspace      # full build
```

Builds are configured for a low-RAM VM (`.cargo/config.toml`,
`jobs = 2`). On a bigger machine, override with
`CARGO_BUILD_JOBS=N`.

## Small steps

Implement the smallest coherent change, add tests, run the suite,
record the result. Do not report completion without verification
evidence (commands run, pass/fail, timings).

## Proposing a protocol change

1. Write the question in `OPEN_QUESTIONS.md` (or find it there).
2. Explain the technical problem and list the alternatives.
3. Compare security, decentralization, and economic consequences.
4. Simulate where possible; present the evidence.
5. Wait for explicit approval before making the rule permanent.

## License

Contributions are licensed under the MIT License (see `LICENSE`).
By contributing, you agree that your contribution is MIT-licensed
and that you hold no protocol privilege as a result of contributing.
