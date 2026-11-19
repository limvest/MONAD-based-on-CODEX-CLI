# MONAD

MONAD is a build of the Codex CLI that ships with our own gateway as its model
provider. This file describes what differs from upstream and how to build it.
Everything else in the repository, including `README.md`, is upstream's.

## What differs from upstream

| Area | Where | What |
|---|---|---|
| Provider | `codex-rs/model-provider-info/src/house_provider.rs` | A built-in provider, `monad`, used when `config.toml` names none. Models and prices come from the gateway's catalog. The product name and the gateway address are defined here. |
| Gateway calls | `codex-rs/house/` | Balance, top-up link, sign-in and sign-out. |
| Sign-in | `codex-rs/cli/src/house_login.rs` | `login`, and the first interactive start, sign in through the gateway's Telegram bot. The key is stored like any API key. `logout` revokes it on the gateway. |
| Account | `codex-rs/tui/src/chatwidget/house_account.rs` | The balance in the status line and on `/status`; `/balance` and `/topup`. |
| Logo | `codex-rs/tui/src/empty_state_animation/mark.rs` | The mark on the start screen. |
| Defaults | several | Analytics, feedback uploads, the update check and announcement tips are off: they talk to OpenAI. Hosted web search and image generation are not offered: OpenAI runs those. |

## Building a release

```bash
export MONAD_DEFAULT_BASE_URL=https://your-gateway.example/v1   # baked into the binary
python3 scripts/brand.py                                        # rename the command, folder and interface text
cd codex-rs && cargo build --release -p codex-cli --bin monad
```

`scripts/brand.py` rewrites the checkout in place: the command becomes `monad`,
the settings folder `~/.monad`, and interface text says MONAD. Run it on a clean
checkout made for the release; do not commit its changes. The repository keeps
upstream's names on purpose, so that merges from upstream stay clean and the
tests inherited from upstream keep passing. If upstream changes one of the few
lines the script edits by exact match, it stops and says which.

`MONAD_BASE_URL` overrides the gateway address at run time (staging, local tests).

## Tests

Tests run with `CODEX_UPSTREAM_DEFAULTS=1`, set in `codex-rs/.cargo/config.toml`.
It restores upstream's defaults (OpenAI as the provider, upstream's product
name), which is what the inherited tests assert. It applies to anything cargo
runs, `cargo run` included; a binary started on its own never has it set.

Run the suite with nextest, as upstream does. With plain `cargo test`, six TUI
snapshot tests fail because they share a helper and the snapshot library
refuses that within one process.

## Merging from upstream

```bash
git fetch upstream && git merge upstream/main
python3 scripts/brand.py --check      # are the exact edits still where the script expects them?
```
