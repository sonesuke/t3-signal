# t3-signal

t3-signal — daemon that watches GitHub, AWS SNS, and Microsoft Teams and notifies T3 Code threads in a fixed format when a change occurs

## Development

Enter the development environment with `direnv allow` (`.envrc` contains `use flake`) or `nix develop`.

CI (`.github/workflows/ci.yml`) runs the exact checks below inside `nix develop .#ci`; run them before opening a Pull Request:

```sh
nixfmt --check flake.nix
statix check
deadnix --fail
actionlint
tofu fmt -check -recursive bootstrap
tflint --chdir=bootstrap
okfq validate --bundle docs
okfq deadlinks --bundle docs
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
```

`okfq` comes from the `sonesuke/okfq` flake input and is fetched from its release binary cache, which `flake.nix` declares under `nixConfig`. Allow the two settings that `nix develop` asks about (or pass `--accept-flake-config`) so `okfq` is downloaded instead of built from source.

## Documentation

- [docs/index.md](docs/index.md) — the OKF v0.3 bundle root of the `docs/` specification.
- [docs/rules/repository-governance.md](docs/rules/repository-governance.md) — the repository governance rule.
- [AGENTS.md](AGENTS.md) — the repository instructions for agents (language and development conventions, trusted authors).

## License

MIT, see [LICENSE](LICENSE).
