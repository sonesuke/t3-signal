# t3-signal

t3-signal — daemon that watches GitHub, AWS SNS, and Microsoft Teams and notifies T3 Code threads in a fixed format when a change occurs

## Usage

Run `nix build` from the repository root. Add the resulting binary to your path in each terminal.

```sh
export PATH="$PWD/result/bin:$PATH"
```

Set the MCP variables and the settings for the sources you want to watch in the daemon's environment. Start the daemon in the foreground.

```sh
t3-signal daemon
```

In another terminal, use the same socket and supply a T3 Code thread ID. Omit the final ID to use `T3CODE_THREAD_ID`.

```sh
t3-signal subscribe github owner/repo "$T3CODE_THREAD_ID"
t3-signal subscribe aws-sns arn:aws:sns:us-east-1:123456789012:alerts "$T3CODE_THREAD_ID"
t3-signal subscribe microsoft-teams 'team-id/channel-id' "$T3CODE_THREAD_ID"
t3-signal list
t3-signal list --format json
t3-signal unsubscribe github owner/repo "$T3CODE_THREAD_ID"
```

| Adapter | Environment | Use |
| --- | --- | --- |
| Commands | `T3CODE_THREAD_ID` | Default thread for `subscribe`, `unsubscribe` and `list`. An explicit ID takes precedence. |
| Commands and daemon | `T3_SIGNAL_SOCKET`, `HOME` | Unix socket path, defaulting to `$HOME/.t3-signal.sock`. Use a private directory. |
| T3 Code | `T3_MCP_URL`, `T3_MCP_BEARER_TOKEN` | MCP endpoint and bearer token for delivery. |
| T3 Code | `T3_MCP_ENVIRONMENT_ID` | Optional linked environment ID. |
| GitHub | Optional `T3_SIGNAL_GITHUB_TOKEN` | Any token GitHub accepts for the repository events and Actions workflow runs endpoints. When unset, the daemon runs `gh auth token` and needs `gh` logged in to the repositories it watches. |
| Microsoft Teams | `T3_SIGNAL_TEAMS_TENANT_ID`, `T3_SIGNAL_TEAMS_CLIENT_ID`, `T3_SIGNAL_TEAMS_CLIENT_SECRET` | Entra application credentials with the Graph application permission `ChannelMessage.Read.All`. |
| AWS SNS | `T3_SIGNAL_SQS_QUEUE_URL`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION` (or `AWS_DEFAULT_REGION`), optional `AWS_SESSION_TOKEN` | Outside `t3-signal`, subscribe one standard SQS queue to the topics with raw delivery off. The daemon long polls the queue over HTTPS and needs no public endpoint. |

Allow the appropriate SNS service principal to send to the queue with `sqs:SendMessage` restricted by `aws:SourceArn` for each topic. Grant the daemon `sqs:ReceiveMessage` and `sqs:DeleteMessage`. Use a dedicated queue because the daemon deletes rejected messages, including those for topics with no local subscription. Register the topic ARN locally before SNS sends a confirmation.

GitHub and Teams use the first successful poll as a baseline. GitHub reports each new repository event, naming and linking the issue or pull request when available, with at most one request per pull request per minute to read its title. It reports each GitHub Actions workflow run when it starts and again when it completes. A run that fails, times out, or needs action names its failed jobs, and the notification links the run. GitHub polls each listing at most once per minute per repository and honors longer server waits. Teams polls each channel daily. Removing the last subscription stops future polling rounds for that target. If you subscribe again, the first successful poll establishes a new baseline, so changes from the gap are skipped.

The daemon reads configuration at startup. Missing source credentials or an unset SQS queue URL silently disable that source. Its subscriptions still appear in `list`. The daemon writes only failed deliveries to standard error. Subscriptions and change history live in memory. After stopping the daemon, remove its socket file before restarting if the file remains.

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
okfq validate --strict --bundle docs
okfq deadlinks --bundle docs
okfq format --check --bundle docs
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
```

`okfq` comes from the `nixpkgs` branch of `sonesuke/okfq` as a prebuilt package.

## Documentation

- [docs/index.md](docs/index.md) — the OKF v0.3 bundle root of the `docs/` specification.
- [docs/rules/repository-governance.md](docs/rules/repository-governance.md) — the repository governance rule.
- [AGENTS.md](AGENTS.md) — the repository instructions for agents (language and development conventions, trusted authors).

## License

MIT, see [LICENSE](LICENSE).
