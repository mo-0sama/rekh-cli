# Changelog

## 0.1.2

- Release and CI use `macos-15` / `macos-15-intel` runners (the `macos-latest` pool was out of capacity, so 0.1.1 shipped without macOS binaries).

## 0.1.1

- Re-release of 0.1.0 with the complete set of binaries (the Intel macOS build of 0.1.0 was never produced
  because GitHub could not provide a runner).
- Clippy clean on current stable; CI sets a git identity and allows CI slack on wall-clock test bounds.

## 0.1.0

- Extracted from the AgentForge Orchestrator monorepo into a standalone repository (history preserved).
