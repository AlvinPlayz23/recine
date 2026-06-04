# Original plan
Overview
Build  recine , a minimal Rust coding agent in the spirit of mini-swe-agent: linear message history, bash-only tool, every command runs in a fresh subshell. It is a developer tool for iterative coding sessions (not a benchmark runner). The interface is a minimal ratatui TUI with a scrollable transcript, an input box, and a status line. Streaming assistant tokens render live into the transcript.
The Rust crate lives at the repository root ( C:\Users\bijim\recine\ ), entirely separate from the existing  mini-swe-agent/  Python directory, which is read-only reference.
Requirements
Crate / project layout
- A new single-binary Cargo crate named  recine  at the repo root. Edition 2021. Async runtime  tokio .
- Source organized as:  src/main.rs ,  src/lib.rs ,  src/agent.rs ,  src/model.rs ,  src/env.rs ,  src/config.rs ,  src/template.rs ,  src/message.rs ,  src/error.rs ,  src/ui/{mod.rs, app.rs, transcript.rs, input.rs, status.rs, event.rs} .
Agent core ( agent.rs )
-  DefaultAgent  mirroring mini's:  messages: Vec<Message> , a  Model , an  Environment , config (step/cost/wall-time limits), step count, accumulated cost, start time.
- Linear message history; every step appends to  messages .
- Loop: render system + instance templates (first turn only) → query model (streaming) → parse zero-or-one fenced bash command from the assistant text → ask for confirm if needed → execute via env → append observation message → repeat.
- Commentary-only turns are allowed: if the assistant emits zero bash blocks, no command runs; the agent yields control back to the input box and waits for the user's next message instead of erroring.
- Multiple bash blocks in one turn →  FormatError  observation back to the model (mirrors mini's "exactly one action" rule, but only when ≥2 are present).
-  COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT  sentinel is treated as "task done": the submission is shown in the transcript, the agent stops looping, and the user is returned to the input box for a follow-up task.
- Interrupt: Ctrl-C in the TUI cancels the in-flight LLM stream or running command, injects a "user interruption" message, and returns control to the input box.
Tool calling (custom, simple — like mini's  default.yaml )
- No OpenAI tool-calls API. Assistant emits bash inside fenced code blocks. Fence tag configurable; default  mswea_bash_command  to match mini's  default.yaml .
- Parser ports  mini-swe-agent/src/minisweagent/models/utils/actions_text.py : extracts fenced blocks, allows 0 or 1, returns  FormatError  on ≥2.
- Action shape:  { command: String } .
Environment ( env.rs )
- A  LocalEnvironment  that runs each command in a fresh subshell via  tokio::process::Command  (one-shot, not a persistent shell session).
- Cross-platform shell with auto-detection on Windows:
- On Windows, probe  PATH  for  bash.exe  (Git Bash / WSL) and use  bash -c <cmd>  if found; otherwise fall back to  cmd /C <cmd> .
- On Unix, default to  bash -c <cmd> .
- Override via YAML  environment.shell: bash|cmd|powershell|<custom>  and  --shell  CLI flag.
- Per-command timeout (configurable, default 30s); on timeout, kill the process tree and return an exception observation.
- Captures stdout+stderr merged + return code; returns a structured observation consumed by the observation template.
- Injects mini's standard env vars ( PAGER=cat ,  MANPAGER=cat ,  LESS=-R ,  PIP_PROGRESS_BAR=off ,  TQDM_DISABLE=1 ) plus user-configured ones.
- Detects  COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT  as the first stdout line on a successful command and surfaces it as a "task done" signal to the agent.
Model ( model.rs )
-  Model  trait:  async fn stream(&self, messages: &[Message], on_chunk: impl FnMut(Chunk)) -> Result<AssistantMessage> .
- One impl,  OpenAiModel , built on  async-openai  for transport + streaming only.
- Uses Chat Completions streaming ( .create_stream() ).
- No  tools  parameter — the agent uses the custom fenced-bash convention. Pure text in/out.
- Streams deltas through the callback so the UI can render tokens live.
- Reads  OPENAI_API_KEY  and optional  OPENAI_API_BASE  from env so any OpenAI-compatible provider works (OpenAI, Azure, Together, vLLM, Ollama-OAI, etc.).
- Tracks usage from the final  usage  chunk; computes cost via a small static price table loaded from config (no  litellm -style registry). Unknown model → cost 0.0 with a one-time warning.
- Retries on transient errors (rate limit, 5xx) with exponential backoff; aborts on auth / context-window / 4xx-non-retryable.
- Other providers (Anthropic native, etc.) are explicitly out of scope for v1; the trait makes them addable.
Templating ( template.rs )
- Uses  minijinja  to render  system_template  and  instance_template  with:  task ,  system ,  release ,  version ,  machine ,  n_model_calls ,  model_cost ,  elapsed_seconds , plus YAML-provided env vars.
- Renders mini's existing  default.yaml  prompts (the bash-fenced-block style), with minor edits so the examples work on the auto-detected shell (e.g. don't hard-assume GNU  sed -i  on Windows).
Config ( config.rs )
- YAML config loading via  serde_yaml , mirroring mini's structure: top-level keys  agent ,  environment ,  model .
- A built-in default config (compiled in via  include_str! ) used when no  --config  is passed.
- CLI via  clap :  --config <path>  (repeatable, recursively merged),  --model <name> ,  --task <text> ,  --yolo ,  --cost-limit ,  --shell <auto|bash|cmd|powershell|custom> ,  --cwd <path> .
- Whitelist regex list under  agent.whitelist_actions  (compiled with  regex  crate).
Modes
-  confirm  (default): every command from the assistant pops a confirmation in the TUI input area unless its full text matches a whitelist regex. Enter accepts; typing a comment + Enter rejects with that comment as a user message.
-  yolo : commands run immediately.  --yolo  flag or  /y  slash command toggles into it.  /c  switches back.
- No  human  mode in v1.
TUI ( ui/ )
- Built with  ratatui  +  crossterm  backend.
- Layout, top to bottom:
1. Transcript (most of the screen): scrollable styled message log. System (dim), user (green), assistant (red/bold with  step N · $0.12  header), tool-output (gray monospaced,  returncode  badge). Long outputs visually elided with a "(N lines hidden)" hint; full content stays in the buffer.
2. Input (1–3 lines, grows): user prompt area. Enter submits, Shift+Enter newline, Ctrl-C interrupts.
3. Status bar (1 line):  mode · model · step N · $cost · cwd · streaming…/idle .
- Streaming UX: assistant tokens append live to the current assistant message; redraws are coalesced/debounced to ~16ms (60fps cap) so token bursts don't thrash the terminal. Spinner in the status bar while streaming.
- Confirmation prompt for  confirm  mode appears as a highlighted overlay in the input area: "Run this command? [Enter=yes, type to reject]" with the command shown above it.
- Keybindings:  Enter  submit,  Shift+Enter  newline,  Ctrl-C  interrupt current stream/command,  Ctrl-D  /  Ctrl-Q  quit,  PageUp / PageDown  scroll transcript,  /y   /c  slash commands typed in input switch mode.
- No popups, no panes, no inspector.
Concurrency model
- One  tokio  runtime. UI loop on a dedicated task using  crossterm 's async event stream.
- Channels between an agent task and the UI task:
- Agent → UI:  new message ,  token chunk ,  command starting ,  command output ,  status update ,  awaiting confirmation ,  awaiting next task .
- UI → agent:  user input submitted ,  confirmation answered ,  mode changed ,  interrupt ,  quit .
- Streaming chunks arrive via the channel and are coalesced at ~16ms before redraw.
Notes
- Feature parity scope: v1 is intentionally trimmed. No trajectory JSON saving, no docker/singularity envs, no batch runners, no inspector, no multimodal, no thinking blocks, no Anthropic-native, no  litellm  model registry, no  human  mode. These can come later behind feature flags or new modules.
- "Interactive forever" loop: unlike mini's CLI which exits after the submit sentinel,  recine  returns the user to the input box for a follow-up task. Commentary-only assistant turns (no bash block) also return control to the user.
- Windows-first correctness: the default config and shell detection are tested on Windows first. Auto-detect prefers  bash  (Git Bash / WSL) when present on  PATH , falling back to  cmd . Templates avoid POSIX-only quirks in examples; system info from  std::env::consts::OS / FAMILY .
- Cost tracking: minimal static price table for ~5–10 popular models with an  unknown → 0.0  fallback and a config flag to silence the warning. No external registry file.
- Crate dependencies (planned, versions resolved at  cargo add  time):  tokio ,  async-openai ,  ratatui ,  crossterm ,  clap ,  serde ,  serde_yaml ,  serde_json ,  minijinja ,  regex ,  anyhow ,  thiserror ,  tracing ,  tracing-subscriber ,  futures ,  dirs .
- Streaming on the wire:  async-openai  handles SSE parsing internally; we just consume its  ChatCompletionResponseStream . No custom SSE code needed.
- Out of scope for this plan (defer): trajectory persistence format, multi-session history saved between runs, MCP / non-bash tools, Anthropic-native streaming.
Relevant files
Reference (read-only, not modified):
-  mini-swe-agent/src/minisweagent/agents/default.py  — agent loop to mirror.
-  mini-swe-agent/src/minisweagent/agents/interactive.py  — confirm/yolo/interrupt patterns.
-  mini-swe-agent/src/minisweagent/environments/local.py  — subprocess execution + submit sentinel.
-  mini-swe-agent/src/minisweagent/models/litellm_textbased_model.py  — text-based (fenced-bash) model that we mirror more closely than the toolcall one.
-  mini-swe-agent/src/minisweagent/models/utils/actions_text.py  — fenced-block action parser ported to Rust.
-  mini-swe-agent/src/minisweagent/config/default.yaml  — prompts ported (with cross-platform tweaks).
-  mini-swe-agent/src/minisweagent/run/mini.py  — CLI flag inventory.
To be created at the repo root (no edits to  mini-swe-agent/ ):
-  Cargo.toml ,  rust-toolchain.toml ,  .gitignore  (for  target/ )
-  src/main.rs ,  src/lib.rs 
-  src/agent.rs ,  src/model.rs ,  src/env.rs ,  src/config.rs ,  src/template.rs ,  src/message.rs ,  src/error.rs 
-  src/ui/{mod.rs, app.rs, transcript.rs, input.rs, status.rs, event.rs} 
-  configs/default.yaml  (ported prompts, cross-platform tweaks)
-  README.md 


# recine — Project Timeline & Resumption Doc

> **Purpose of this file:** a self-contained snapshot so a future session with **zero conversation context** can pick up exactly where we left off. Read this top-to-bottom before doing anything.

---

## 1. What is `recine`?

A **Rust port of [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent)** with a minimal **ratatui** TUI, intended as an **interactive coding agent for developers** (not a benchmark runner).

Core spirit, copied from mini:
- **Linear message history** (no agentic graphs, no memory tricks).
- **Bash-only tool**, custom-parsed from fenced code blocks (no native OpenAI tool-calls API).
- **Each command runs in a fresh subshell** — no persistent shell state.
- The whole agent loop fits in one screen of code.

Extension over mini for dev workflow:
- Streaming tokens render live in the TUI transcript.
- `COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT` doesn't exit the process — it returns control to the input box for a follow-up task.
- Ctrl-C interrupts the in-flight LLM stream or running command and gives control back to the user.

The Rust crate lives at the **repo root**. The `mini-swe-agent/` directory is the original Python project, kept **read-only as reference**.

---

## 2. Current repo layout

```
recine/                          ← repo root, also the Rust crate root
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── README.md
├── TIMELINE.md                  ← THIS FILE
├── configs/
│   └── default.yaml             ← bundled prompts + defaults (ported from mini's default.yaml)
├── src/
│   ├── main.rs                  ← CLI + tokio bootstrap
│   ├── lib.rs                   ← module wiring
│   ├── agent.rs                 ← DefaultAgent loop (stream → parse → confirm → exec)
│   ├── model.rs                 ← OpenAiModel: async-openai transport, regex-based action parser
│   ├── env.rs                   ← LocalEnvironment with auto shell detection
│   ├── config.rs                ← YAML loader with recursive merge
│   ├── template.rs              ← minijinja prompt rendering
│   ├── message.rs               ← Linear-history Message type
│   ├── error.rs                 ← Error types
│   └── ui/
│       ├── mod.rs               ← run_ui() entry
│       ├── app.rs               ← ratatui app loop, keybindings, redraw coalescing
│       └── transcript.rs        ← styled rendering of messages
└── mini-swe-agent/              ← original Python reference, DO NOT EDIT
```

---

## 3. Phases — done / in-progress / TODO

### ✅ Phase 0 — Planning & decisions (DONE)

Locked-in design choices (do not relitigate without reason):

| Decision | Choice | Rationale |
|---|---|---|
| LLM transport | `async-openai` (streaming chat completions only) | OpenAI-shape covers OpenAI + Azure + most local providers via OpenAI-compat |
| Tool calling | **Custom regex parsing of fenced code blocks** (NOT native OpenAI tool calls) | Matches mini's `default.yaml` text-based mode; trivially portable across models |
| Multi-block policy | Allow **0** blocks (commentary OK), **1** block runs, **≥2** blocks → `FormatError` back to model | User-confirmed |
| UI | Single scrollable transcript + input box + status line | User-confirmed "minimal" |
| Modes | `confirm` (default) + `yolo` | Mirrors mini |
| Crate / binary name | `recine` | Matches dir name |
| Streaming UX | Token-by-token live render, ~16ms debounce | User-confirmed |
| Submit sentinel | `COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT` shows the submission and returns user to input (NOT process exit) | Dev-flow extension |
| Multimodal / Anthropic / MCP / docker / batch runner / trajectory JSON | **Out of scope for v1** | User wants minimal |

### ✅ Phase 1 — Initial Rust scaffolding (DONE)

The full crate exists on disk:
- All modules in `src/` written (`agent.rs`, `model.rs`, `env.rs`, `config.rs`, `template.rs`, `message.rs`, `error.rs`, `ui/*.rs`).
- `configs/default.yaml` ported from mini's `default.yaml`.
- CLI flags wired in `main.rs` (`-c`, `-m`, `-t`, `-y`, `-l`, `--shell`, `--cwd`, `--api-base`).
- README.md written with usage docs and key-bindings table.

### ⏳ Phase 2 — Real-world iteration (NOT STARTED)

The things most likely to need attention once the agent gets exercised:
- TUI keybindings ergonomics (PageUp/PageDown scrolling feel, Enter behavior in confirm mode).
- Streaming chunk debounce (currently ~16ms — may need tuning depending on terminal).
- Action-parser regex edge cases (nested fences, fence-tag variations, leading whitespace).
- Cost tracking (price-per-million tokens config + usage from final stream chunk).
- Whitelist regex behavior in confirm mode.
- Ctrl-C kill-tree behavior for long-running child processes.

### ⏳ Phase 3 — Stretch goals (explicitly OUT for v1)

Not started, not committed to:
- Trajectory JSON save/load (mini compatibility).
- Anthropic native backend via a second `Model` impl.
- MCP support.
- Docker / sandbox environments.
- Multimodal input.

---

## 4. Key files to read first when resuming

In this exact order:

1. **`TIMELINE.md`** — this file.
2. **`Cargo.toml`** + **`rust-toolchain.toml`** — confirm dep + toolchain config.
3. **`src/main.rs`** — entry point, CLI parsing, agent + UI bootstrap.
4. **`src/lib.rs`** — module wiring; confirms public surface.
5. **`src/agent.rs`** — the agent loop; the "heart" of the program.
6. **`src/model.rs`** — OpenAI streaming + custom regex action parsing.
7. **`src/env.rs`** — shell detection + command execution.
8. **`src/ui/app.rs`** — TUI loop; keybindings live here.
9. **`configs/default.yaml`** — system + instance prompts (ported from `mini-swe-agent/src/minisweagent/config/default.yaml`).
10. **`mini-swe-agent/src/minisweagent/agents/default.py`** — original reference for the agent loop.
11. **`mini-swe-agent/src/minisweagent/models/utils/actions_text.py`** — original reference for action parsing.

---

## 5. Locked-in invariants (don't change without explicit user OK)

- Crate stays at repo root, **never edit anything inside `mini-swe-agent/`**.
- Tool calling stays **custom regex** — do **not** switch to OpenAI native tool calls.
- `COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT` does **not** exit the process; it returns to the input box.
- Linear message history only — no agentic graphs, no memory compaction tricks.
- Each shell command runs in a **fresh subshell** — never a persistent shell session.

---

## 6. Quick verification commands

```bash
# Toolchain currently active for this directory
rustup show active-toolchain

# Build
cargo check
cargo clippy --all-targets -- -D warnings
cargo build --release
```

---

## 7. Open questions / decisions deferred

- **Submit sentinel kept or removed?** Currently kept (for prompt-portability with mini). Has not been re-decided.
- **Logging path:** currently writes to `dirs::cache_dir()/recine/recine.log`. Fine, but worth confirming when debugging real sessions.
- **Cost tracking pricing source:** currently hardcoded in YAML (`price_input_per_million`, `price_output_per_million`). Could later auto-fetch from an embedded model price table — out of scope for v1.

---

## 8. One-paragraph TL;DR for a fresh session

> recine is a Rust + ratatui port of mini-swe-agent. The crate is fully scaffolded at the repo root. Tool calling is custom regex parsing of fenced code blocks — no native OpenAI tool calls. The agent is dev-flow oriented: the submit sentinel returns the user to the input box rather than exiting. Next work focuses on TUI ergonomics, action-parser edge cases, and shell-execution behavior.

---

## 9. Resumption prompt (copy/paste into a fresh session)

```
I'm working on `recine`, a Rust port of mini-swe-agent (Python) at the repo
root. It's a minimal interactive coding agent for devs (NOT a benchmark
runner) with a ratatui TUI.

Before doing ANYTHING, read TIMELINE.md at the repo root — it's a
self-contained resumption doc with the project plan, locked-in design
decisions, repo layout, and invariants you must not violate.

After reading TIMELINE.md, also read these in order:
  1. Cargo.toml + rust-toolchain.toml
  2. src/lib.rs (module wiring)
  3. src/main.rs (entry + CLI)
  4. src/agent.rs (the agent loop — the heart of the program)
  5. src/model.rs (async-openai streaming + custom regex action parser)
  6. src/env.rs (shell + command exec)
  7. src/ui/app.rs (TUI loop + keybindings)
  8. configs/default.yaml (system + instance prompts)

The original Python project lives at mini-swe-agent/ in the same repo — it's
read-only reference, NEVER edit anything inside it. The two most useful
Python files to compare against are:
  - mini-swe-agent/src/minisweagent/agents/default.py
  - mini-swe-agent/src/minisweagent/models/utils/actions_text.py

Once you've grokked the codebase, summarize back to me:
  (a) what's implemented,
  (b) what's still rough / likely buggy,
  (c) which item from TIMELINE.md Phase 2 ("Real-world iteration") you'd
      tackle first and why.

Then wait for my go-ahead before making any code changes.

Hard constraints (also in TIMELINE.md §5):
  - Tool calling stays custom regex — no native OpenAI tool calls.
  - The submit sentinel returns the user to the input box, doesn't exit.
  - Linear message history only.
  - Don't edit anything inside mini-swe-agent/.
```
