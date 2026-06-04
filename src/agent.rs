use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use regex::Regex;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::{
    config::Config,
    env::{ExecOutput, LocalEnvironment},
    error::{RecineError, Result},
    message::{Message, Role},
    model::{OpenAiModel, StreamEvent},
    template,
};

/// One-way events from the agent to the UI.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// A new finalized message was appended to history. The UI uses this to
    /// render any non-assistant message (system/user/tool/exit) and to mark
    /// the start of a new assistant message.
    MessageAppended(Message),
    /// A token chunk was streamed for the *current* assistant message.
    AssistantToken(String),
    /// The streaming assistant message just finalized.
    AssistantDone { content: String, cost: f64, n_calls: u64 },
    /// Status / error notice (transient, not part of history).
    Status(String),
    /// The agent is now waiting for the user's next prompt (after a task is
    /// "done", or after an interruption, or after a commentary-only turn).
    AwaitingUser,
    /// Confirm-mode prompt: please tell me whether to run this command.
    AwaitingConfirmation { command: String },
    /// Streaming has started for the next assistant message.
    StreamingStarted,
    /// Streaming finished (UI can hide the spinner).
    StreamingEnded,
}

/// One-way commands from the UI into the agent.
#[derive(Debug, Clone)]
pub enum UserCommand {
    /// New task / follow-up message from the user.
    Task(String),
    /// User answered a confirmation prompt.
    /// `Some(comment)` → reject, with that comment; `None` → accept.
    Confirm(Option<String>),
    /// Cancel whatever is currently happening (mid-stream or mid-command).
    Interrupt,
    /// Switch to "yolo" mode (no confirmations).
    SetYolo,
    /// Switch to "confirm" mode.
    SetConfirm,
    /// Quit the program.
    Quit,
}

#[derive(Clone)]
pub struct AgentHandle {
    tx: mpsc::Sender<UserCommand>,
}

impl AgentHandle {
    pub async fn send(&self, cmd: UserCommand) {
        let _ = self.tx.send(cmd).await;
    }
}

pub struct Agent {
    pub cfg: Config,
    pub model: OpenAiModel,
    pub env: LocalEnvironment,

    /// Compiled whitelist regexes for confirm mode.
    whitelist: Vec<Regex>,

    /// Linear message history.
    messages: Vec<Message>,

    /// State.
    n_calls: u64,
    cost: f64,
    started_at: Instant,
    mode: Mode,

    /// Cancellation flag for the in-flight LLM stream / command.
    interrupt: Arc<std::sync::atomic::AtomicBool>,

    /// Channel the agent uses to *receive* user commands.
    rx_user: mpsc::Receiver<UserCommand>,
    /// Channel the agent uses to *push* events to the UI.
    tx_ui: mpsc::Sender<AgentEvent>,
}

#[derive(Debug, Clone, Copy)]
enum Mode {
    Confirm,
    Yolo,
}

impl Agent {
    pub fn spawn(
        cfg: Config,
        model: OpenAiModel,
        env: LocalEnvironment,
        tx_ui: mpsc::Sender<AgentEvent>,
    ) -> Result<AgentHandle> {
        let whitelist: std::result::Result<Vec<Regex>, _> = cfg
            .agent
            .whitelist_actions
            .iter()
            .map(|s| Regex::new(s))
            .collect();
        let whitelist = whitelist.map_err(RecineError::from)?;

        let mode = match cfg.agent.mode.as_str() {
            "yolo" => Mode::Yolo,
            _ => Mode::Confirm,
        };

        let (tx_user, rx_user) = mpsc::channel(32);
        let interrupt = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let agent = Agent {
            cfg,
            model,
            env,
            whitelist,
            messages: Vec::new(),
            n_calls: 0,
            cost: 0.0,
            started_at: Instant::now(),
            mode,
            interrupt: interrupt.clone(),
            rx_user,
            tx_ui,
        };

        tokio::spawn(async move {
            if let Err(e) = agent.run().await {
                tracing::error!("agent loop ended: {e}");
            }
        });

        Ok(AgentHandle { tx: tx_user })
    }

    async fn run(mut self) -> Result<()> {
        // Outer loop: wait for a user task, then run the inner agent loop until
        // the task is "done" (commentary-only turn, submit sentinel, limits
        // hit, or user interruption). Then go back to waiting for input.
        loop {
            // Make sure history starts fresh for each top-level user task.
            // We keep the conversation linear across follow-ups, though, so
            // we only seed the system message once.
            if self.messages.is_empty() {
                let sys = self.render_system()?;
                self.append(Message::system(sys)).await;
            }

            self.tx_ui.send(AgentEvent::AwaitingUser).await.ok();

            let task = match self.next_user_command().await {
                Some(UserCommand::Task(t)) => t,
                Some(UserCommand::Quit) | None => return Ok(()),
                Some(_) => continue, // ignore others while idle
            };

            let user_msg = self.render_instance(&task)?;
            self.append(Message::user(user_msg)).await;

            // Inner loop: keep stepping until we want to hand control back.
            loop {
                if self.limits_exceeded() {
                    self.append(Message::exit("Limits exceeded.".to_string())).await;
                    break;
                }
                match self.step().await {
                    Ok(StepOutcome::Continue) => continue,
                    Ok(StepOutcome::HandBack) => break,
                    Ok(StepOutcome::Quit) => return Ok(()),
                    Err(RecineError::Interrupted) => {
                        self.append(Message::user("(user interrupted)".into())).await;
                        break;
                    }
                    Err(e) => {
                        self.tx_ui
                            .send(AgentEvent::Status(format!("error: {e}")))
                            .await
                            .ok();
                        break;
                    }
                }
            }
        }
    }

    async fn step(&mut self) -> Result<StepOutcome> {
        // 1) Stream the assistant turn.
        self.interrupt.store(false, std::sync::atomic::Ordering::SeqCst);
        self.n_calls += 1;
        self.tx_ui.send(AgentEvent::StreamingStarted).await.ok();
        // Tell the UI to start a new (empty) assistant message it can append to.
        self.tx_ui
            .send(AgentEvent::MessageAppended(Message::assistant(String::new())))
            .await
            .ok();

        let (tx_stream, mut rx_stream) = mpsc::channel::<StreamEvent>(64);

        // Spawn the model call so we can race it against user interrupts.
        let model = self.model.clone();
        let history = self.messages.clone();
        let stream_task = tokio::spawn(async move { model.stream(&history, tx_stream).await });

        let mut full_content = String::new();
        let mut last_cost = 0.0;

        loop {
            tokio::select! {
                ev = rx_stream.recv() => match ev {
                    Some(StreamEvent::Token(t)) => {
                        full_content.push_str(&t);
                        self.tx_ui.send(AgentEvent::AssistantToken(t)).await.ok();
                    }
                    Some(StreamEvent::Done { content, cost, .. }) => {
                        full_content = content;
                        last_cost = cost;
                    }
                    Some(StreamEvent::Error(msg)) => {
                        self.tx_ui.send(AgentEvent::Status(format!("model error: {msg}"))).await.ok();
                    }
                    None => break,
                },
                cmd = self.rx_user.recv() => match cmd {
                    Some(UserCommand::Interrupt) => {
                        self.interrupt.store(true, std::sync::atomic::Ordering::SeqCst);
                        stream_task.abort();
                        self.tx_ui.send(AgentEvent::StreamingEnded).await.ok();
                        return Err(RecineError::Interrupted);
                    }
                    Some(UserCommand::Quit) => {
                        stream_task.abort();
                        return Ok(StepOutcome::Quit);
                    }
                    Some(UserCommand::SetYolo) => self.mode = Mode::Yolo,
                    Some(UserCommand::SetConfirm) => self.mode = Mode::Confirm,
                    Some(_) | None => {}
                }
            }
        }
        // Drain anything left on the model task.
        let _ = stream_task.await;
        self.cost += last_cost;

        // Patch the placeholder assistant message with the accumulated content.
        if let Some(last) = self.messages.last_mut() {
            // we never appended the assistant message yet (we only fired the UI event);
            // append it now so history stays in sync.
            let _ = last;
        }
        self.messages.push(Message::assistant(full_content.clone()));

        self.tx_ui
            .send(AgentEvent::AssistantDone {
                content: full_content.clone(),
                cost: self.cost,
                n_calls: self.n_calls,
            })
            .await
            .ok();
        self.tx_ui.send(AgentEvent::StreamingEnded).await.ok();

        // 2) Parse action.
        let action = match self.model.parse_action(&full_content) {
            Ok(a) => a,
            Err(fe) => {
                let body = self.render_format_error(&fe.message, fe.n_actions)?;
                let msg = Message::user(body);
                self.append(msg).await;
                return Ok(StepOutcome::Continue);
            }
        };

        let command = match action {
            Some(c) => c,
            None => {
                // Commentary-only turn → hand control back to the user.
                return Ok(StepOutcome::HandBack);
            }
        };

        // 3) Confirm if needed.
        let needs_confirm = matches!(self.mode, Mode::Confirm)
            && !self.whitelist.iter().any(|r| r.is_match(&command));
        if needs_confirm {
            self.tx_ui
                .send(AgentEvent::AwaitingConfirmation { command: command.clone() })
                .await
                .ok();
            match self.next_user_command().await {
                Some(UserCommand::Confirm(None)) => { /* accepted */ }
                Some(UserCommand::Confirm(Some(comment))) => {
                    let body = format!("Command rejected by user: {comment}");
                    self.append(Message::user(body)).await;
                    return Ok(StepOutcome::Continue);
                }
                Some(UserCommand::Interrupt) => return Err(RecineError::Interrupted),
                Some(UserCommand::Quit) | None => return Ok(StepOutcome::Quit),
                Some(UserCommand::SetYolo) => {
                    self.mode = Mode::Yolo;
                    // accept implicitly when switching to yolo mid-confirm
                }
                Some(UserCommand::SetConfirm) | Some(UserCommand::Task(_)) => {
                    // treat any other input as rejection
                    self.append(Message::user("Command not executed.".into())).await;
                    return Ok(StepOutcome::Continue);
                }
            }
        }

        // 4) Execute.
        let exec = self.env.execute(&command).await;
        let observation = self.render_observation(&exec)?;
        let mut tool_msg = Message::tool(observation, exec.returncode);
        tool_msg.command = Some(command.clone());
        self.append(tool_msg).await;

        // 5) Submit sentinel handling.
        if exec.submitted {
            let body = if exec.submission.trim().is_empty() {
                "Task complete.".to_string()
            } else {
                format!("Task complete:\n\n{}", exec.submission)
            };
            self.append(Message::exit(body)).await;
            return Ok(StepOutcome::HandBack);
        }

        Ok(StepOutcome::Continue)
    }

    async fn next_user_command(&mut self) -> Option<UserCommand> {
        self.rx_user.recv().await
    }

    async fn append(&mut self, msg: Message) {
        // For assistant messages we already announced a placeholder during
        // streaming, so we just push to history (the UI rendered it live).
        let role = msg.role;
        self.messages.push(msg.clone());
        if role != Role::Assistant {
            self.tx_ui.send(AgentEvent::MessageAppended(msg)).await.ok();
        }
    }

    fn limits_exceeded(&self) -> bool {
        let cfg = &self.cfg.agent;
        if cfg.step_limit > 0 && self.n_calls >= cfg.step_limit {
            return true;
        }
        if cfg.cost_limit > 0.0 && self.cost >= cfg.cost_limit {
            return true;
        }
        if cfg.wall_time_limit_seconds > 0 {
            let elapsed = self.started_at.elapsed();
            if elapsed >= Duration::from_secs(cfg.wall_time_limit_seconds) {
                return true;
            }
        }
        false
    }

    fn render_system(&self) -> Result<String> {
        let vars = self.template_vars("");
        template::render(&self.cfg.agent.system_template, &vars)
    }

    fn render_instance(&self, task: &str) -> Result<String> {
        let vars = self.template_vars(task);
        template::render(&self.cfg.agent.instance_template, &vars)
    }

    fn render_observation(&self, exec: &ExecOutput) -> Result<String> {
        let mut vars = self.template_vars("");
        let output_obj = json!({
            "output": exec.stdout,
            "returncode": exec.returncode,
            "exception_info": exec.exception_info,
        });
        vars.insert("output".into(), output_obj);
        template::render(&self.cfg.model.observation_template, &vars)
    }

    fn render_format_error(&self, error: &str, n_actions: usize) -> Result<String> {
        let mut vars = self.template_vars("");
        vars.insert("error".into(), Value::String(error.to_string()));
        vars.insert("n_actions".into(), Value::from(n_actions));
        template::render(&self.cfg.model.format_error_template, &vars)
    }

    fn template_vars(&self, task: &str) -> BTreeMap<String, Value> {
        template::standard_vars(
            task,
            self.n_calls,
            self.cost,
            self.started_at.elapsed().as_secs(),
            &self.cfg.environment.env,
        )
    }
}

enum StepOutcome {
    Continue,
    HandBack,
    Quit,
}
