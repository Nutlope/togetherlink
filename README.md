# mad-together (Pure-Rust Together Link + Together AI Skills & MCP)

![Together Link — frontier open models in your favorite agent](assets/togetherlink-cover.png)

A standalone, zero-Bun, pure-Rust CLI, progressive-disclosure Together AI skills engine, skill validator, and stdio JSON-RPC 2.0 MCP server — built on top of [Together Link](https://github.com/Nutlope/togetherlink) and [togethercomputer/skills](https://github.com/togethercomputer/skills), with first-class integration for **Antigravity (`agy`)**, **Cursor**, **Claude Code**, **Codex CLI**, **OpenCode 2**, and **Pi Code**.

- **Zero runtime bloat**: compiles to a single static-friendly Rust binary (`#![forbid(unsafe_code)]`, panic-free lints, no Bun/Node required).
- **Exact TogetherLink contract**: strict credential precedence (`--api-key` > `~/.togetherlink/config.json` > `TOGETHER_API_KEY`; project `.env` never loaded), `--main` strictly before the tool name, Claude `--model` rejection, ephemeral per-launch terminal configs cleaned up on exit, automatic `< /dev/null` on headless Claude Code (`-p`/`--print`), and verified gateway spend via `/api/cli/usage`.
- **Progressive-disclosure Together AI skills engine**: embeds all 15 Together AI domains (94+ files) from the `vendor/together-skills` Git submodule at compile time (or loads live from `MAD_TOGETHER_SKILLS_DIR`), calibrated to pass all 62 upstream routing evals (`quality/routing-evals/together-ai.json`).
- **Built-in stdio MCP server (`mad-together mcp`)**: exposes 7 tools directly to **Antigravity (`agy`)** and **Cursor** with zero external MCP runtime.
- **Idempotent SHA-256 installer**: installs skills, Cursor plugins (`.cursor-plugin/plugin.json`), and MCP server entries for `agy`, `cursor`, `claude`, `codex`, and `~/.agents/skills`, backing up locally edited files as `<file>.user-<unix_secs>`.

## Quick Start

```bash
git clone --recurse-submodules https://github.com/awops/mad-together.git
cd mad-together
make check      # fmt, clippy (-D warnings), unit + 62 routing eval tests, skills validation
make install    # installs ~/.local/bin/mad-together + symlinks + stages agy/cursor/claude/codex skills & MCP
```

`make install` creates symlinks in `~/.local/bin`:

| Binary / Alias | Behavior |
| --- | --- |
| `mad-together` | Full CLI (harnesses, models, usage, configure, image, skills, mcp, doctor, update, plan) |
| `togetherlink`, `tlink` | TogetherLink-compatible entrypoints |
| `tclaude`, `tcodex`, `topencode`, `tpi` | Shortcut launchers (Auto model; cannot take `--main`) |

## Credentials

Save a Together API key (mode `0600` at `~/.togetherlink/config.json`):

```bash
togetherlink configure --together-api-key "$TOGETHER_API_KEY" --verify
```

Or export it for the current shell:

```bash
export TOGETHER_API_KEY="your_together_api_key"
```

Key precedence matches TogetherLink verbatim:
1. `--api-key <KEY>` passed **before** the tool name
2. `~/.togetherlink/config.json` (`togetherApiKey` or legacy `apiKey`)
3. Exported `TOGETHER_API_KEY` environment variable

Project `.env` files are never loaded. `configure` also accepts `--anthropic-api-key` (enabling Claude Code Auto Router escalation) and `--openai-api-key`, plus `--clear-anthropic` / `--clear-openai`.

## Harnesses

Global flags (`--main`, `--api-key`, `--gateway-url`) **must** come before the tool name. Arguments after the tool name pass straight through to the agent.

| Command | Shortcut | Launches |
| --- | --- | --- |
| `togetherlink claude` | `tclaude` | Claude Code (rejects `--model`; auto-closes stdin on `-p`/`--print`) |
| `togetherlink codex` | `tcodex` | Codex CLI |
| `togetherlink opencode` | `topencode` | OpenCode 2 |
| `togetherlink pi` | `tpi` | Pi Code (`togetherlink picode` alias) |
| `togetherlink codex-security` | | Codex Security scanner (defaults to `zai-org/GLM-5.3`) |
| `togetherlink claude-desktop` | `tclaude-desktop` | Claude Desktop (persistent desktop profile) |
| `togetherlink chatgpt` | | ChatGPT Desktop (`chatgpt-desktop` alias) |

Examples:

```bash
togetherlink models
togetherlink --main zai-org/GLM-5.3 claude -p "Audit src/" --output-format json
togetherlink --main MiniMaxAI/MiniMax-M3 opencode run "Explain this repository"
togetherlink codex exec "Run the test suite and fix failures"
togetherlink usage --last 7d
togetherlink image generate --prompt "a minimal geometric emblem" --aspect 1:1 --quality standard --out logo.png
togetherlink image edit --image logo.png --prompt "change accent color to cobalt" --out logo-v2.png
togetherlink plan claude --task "Summarize repository architecture"
```

## Progressive-Disclosure Skills Engine & Validator

Powered by the `vendor/together-skills` submodule (`https://github.com/togethercomputer/skills`):

```bash
mad-together skills list
mad-together skills route "Launch Claude Code with TogetherLink pinned to GLM 5.3"
mad-together skills read togetherlink
mad-together skills ref togetherlink/cli-reference.md
mad-together skills script images/generate_image.py
mad-together skills validate
```

## Antigravity (`agy`) & Cursor Integration

Install everything in one command (idempotent, SHA-256 tracked):

```bash
mad-together skills install --target all
# Or target individually:
mad-together skills install --target agy
mad-together skills install --target cursor
```

What gets wired:
- **Antigravity (`agy`)**:
  - Full skill tree at `~/.gemini/config/skills/together-ai/**`
  - Stdio MCP server `mad-together` in `~/.gemini/antigravity-cli/mcp_config.json` (preserves all existing MCP servers)
- **Cursor**:
  - Full Cursor plugin at `~/.cursor/plugins/together-ai/` (`.cursor-plugin/plugin.json`, `plugin.json`, `skills/together-ai/**`) + symlink `~/.cursor/plugins/local/together-ai`
  - Skill tree at `~/.cursor/skills/together-ai/**`
  - Stdio MCP server `mad-together` in `~/.cursor/mcp.json` (preserves all existing MCP servers)
- **Claude Code / Codex / Open Agents**:
  - `~/.claude/skills/together-ai/**`, `~/.codex/skills/together-ai/**`, `~/.agents/skills/together-ai/**`

### Stdio MCP Tools (`mad-together mcp`)

| Tool | Purpose |
| --- | --- |
| `together_skills_route` | Route any Together AI / TogetherLink query to the right domain(s) and `open_next` files |
| `together_skills_read` | Read `SKILL.md` or any of the 15 `domains/<area>.md` guides |
| `together_skills_reference` | Read Level 4 `references/<area>/*.md` or `scripts/<area>/*` (path-traversal safe) |
| `togetherlink_models` | List live `/v1/models` (or verified reference snapshot when unauthenticated) |
| `togetherlink_usage` | Query canonical spend/tokens from `/api/cli/usage` |
| `togetherlink_doctor` | Diagnose gateway reachability, masked key source, harnesses, skills, and MCP wiring |
| `togetherlink_launch_plan` | Generate a rule-compliant launch command for any supported harness |

## Diagnostics & Upstream Updates

```bash
mad-together doctor                  # live /healthz + /latest.json + local integration check
mad-together doctor --offline --json # offline JSON diagnostics
mad-together update --verify-sha256  # inspect /latest.json and verify upstream bundle SHA-256

# Keep upstream submodules current:
make skills-update                   # fast-forward vendor/together-skills
make upstream-sync                   # fetch Nutlope/togetherlink main
make check                           # re-verify fmt, clippy, tests, 62 routing evals, validators
```

## License & Credits

MIT License — see [LICENSE](LICENSE).

- Upstream Together Link by [Riccardo Giorato](https://github.com/riccardogiorato) and [Hassan El Mghari](https://github.com/Nutlope) (`Nutlope/togetherlink`).
- Upstream Together AI skills corpus by [Together AI](https://github.com/togethercomputer/skills) (`togethercomputer/skills`).
