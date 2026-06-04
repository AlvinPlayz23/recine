# recine

A minimal Rust coding agent in the spirit of [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent), with a [ratatui](https://ratatui.rs) TUI. Built for **iterative dev workflows**, not benchmark runs.

- **Linear message history.** Every step appends one assistant + one observation.
- **Bash-only tool, custom-parsed.** The assistant emits a fenced code block; we extract it with a regex. No native OpenAI tool-calls API.
- **Each command runs in a fresh subshell.** No persistent shell state — same as mini.
- **Streaming UI.** Tokens render live in the transcript via `async-openai`'s SSE stream.
- **Cross-platform shell auto-detection.** On Windows, uses `bash` if Git Bash / WSL is on PATH, else `cmd`. Override with `--shell`.

## Install

```bash
cargo build --release
./target/release/recine --help
```

## Run

```bash
# Set your key (any OpenAI-compatible endpoint works)
export OPENAI_API_KEY=sk-...

# Use the bundled defaults (model = gpt-4o-mini, confirm mode)
recine

# Or override
recine -m gpt-4o -y -t "find and fix the bug in src/foo.rs"
```

For a local model (vLLM, Ollama with `--api-openai-compat`, LM Studio, etc.):

```bash
recine --api-base http://localhost:8000/v1 -m my-local-model
```

## Keys

| Key | Action |
|---|---|
| `Enter` | Send task / approve confirmation |
| `Ctrl-C` | Interrupt current stream or running command |
| `Ctrl-D` / `Ctrl-Q` | Quit |
| `PageUp` / `PageDown` | Scroll transcript |
| `End` | Jump to bottom (re-enable auto-scroll) |
| `Esc` | Clear the input box |

## Slash commands

Type into the input box:

- `/y` — switch to **yolo** mode (run all commands without confirmation).
- `/c` — switch to **confirm** mode (default).
- `/q` — quit.

In **confirm** mode, when the assistant proposes a command, hit `Enter` to run it or type a comment + `Enter` to reject it (the comment becomes the next user message, telling the model what you want different).

## Config

`recine` ships with a default config compiled in (`configs/default.yaml`). Pass your own with `-c path/to/my.yaml`:

```yaml
agent:
  mode: confirm        # or yolo
  cost_limit: 5.0
  whitelist_actions:   # auto-approved in confirm mode
    - "^ls( |$)"
    - "^git (status|diff|log)"

environment:
  shell: auto          # auto | bash | cmd | powershell | <custom>
  timeout: 60

model:
  model_name: gpt-4o-mini
  temperature: 0.2
  price_input_per_million: 0.15
  price_output_per_million: 0.60
```

Multiple `-c` flags merge recursively.

## Why custom action parsing?

mini-swe-agent's v1 used regex-based fenced-block parsing; v2 added native tool-calls. We use the v1-style approach because:

1. It works with any model that emits text (no provider-specific tool-call schemas).
2. The agent's "tool" is literally one bash command — a fenced block is the simplest possible interface.
3. It keeps the agent loop trivial to read.

## Design

```
src/
  main.rs         CLI + tokio bootstrap
  agent.rs        DefaultAgent loop (stream → parse → confirm → execute)
  model.rs        OpenAiModel: async-openai for transport, regex for actions
  env.rs          LocalEnvironment with shell auto-detection
  config.rs       YAML config + recursive merge
  template.rs     minijinja prompt rendering
  message.rs      Linear-history Message type
  ui/
    app.rs        ratatui app loop, keybindings, redraw coalescing
    transcript.rs Styled rendering of messages
```

## Status

Early v1. **Out of scope for now:** trajectory JSON saving, docker/sandbox environments, batch runners, native Anthropic, multimodal, thinking blocks, MCP. The `Model` trait makes additional backends easy to plug in.
