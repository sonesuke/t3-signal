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
```

## Documentation

- [docs/rules/repository-governance.md](docs/rules/repository-governance.md) — the repository governance rule.
- [AGENTS.md](AGENTS.md) — the repository instructions for agents (language and development conventions, trusted authors).

## License

MIT, see [LICENSE](LICENSE).
