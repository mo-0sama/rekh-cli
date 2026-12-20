# Contributing

```bash
cargo test                                   # full suite
cargo clippy --all-targets -- -D warnings    # lints (CI enforces)
cargo fmt --check                            # formatting (CI enforces)
cargo test -p rekh-code --features cpp,kotlin,lsp   # opt-in features
```

- Keep changes deterministic: no network or paid-LLM calls in tests.
- Files under `eval/` are evaluation sets. The `routing_blind*` and `routing_arabic*` sets are
  frozen: never tune recipes against them or copy their queries into exemplars.
- Windows is not supported yet (the daemon uses Unix sockets).
