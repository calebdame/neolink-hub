# Changelog

Changes in neolink-hub relative to upstream Neolink
([QuantumEntangledAndy/neolink](https://github.com/QuantumEntangledAndy/neolink)
`master` at `6e05e78`, version 0.6.3-rc.3). Newest entries first; each entry
links to the pull request that made the change.

## Unreleased

### Changed

- Docs: rewrote the README for neolink-hub (installation from the GHCR image
  or from source, credits to the Neolink authors), pointed the guides in
  `docs/` and the Kubernetes example at this repository and its image, and
  removed the inherited funding configuration.
  ([#2](https://github.com/calebdame/neolink-hub/pull/2))
- CI: replaced the upstream Docker Hub workflows with fork CI (fmt, clippy,
  build, test) and image publishing to `ghcr.io/calebdame/neolink-hub`.
  ([#1](https://github.com/calebdame/neolink-hub/pull/1))
