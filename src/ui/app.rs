use std::{
    io::{stdout, Stdout},
    time::{Duration, Instant},
};

use anyhow::Result;
use crossterm::{
    event::{
        DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures::StreamExt;
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Terminal,
};
use tokio::sync::mpsc;

use crate::{
    agent::{AgentEvent, AgentHandle, UserCommand},
    message::Message,
    ui::transcript,
};

/// Run the TUI to completion. Returns Ok when the user quits.
pub async fn run_ui(
    handle: AgentHandle,
    mut events: mpsc::Receiver<AgentEvent>,
    model_name: String,
    cwd: String,
    initial_mode: String,
) -> Result<()> {
    enable_raw_mode()?;
    let mut out = stdout();
    execute!(out, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(out);
    let mut terminal: Terminal<CrosstermBackend<Stdout>> = Terminal::new(backend)?;

    let result = run_loop(&mut terminal, handle, &mut events, model_name, cwd, initial_mode).await;

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputMode {
    /// Idle / typing a task or follow-up message.
    Task,
    /// A confirmation prompt is showing; Enter accepts, anything typed rejects.
    Confirm,
    /// Streaming or executing — input is disabled.
    Busy,
}

struct App {
    messages: Vec<Message>,
    streaming_buf: Option<String>,
    streaming: bool,
    input: String,
    mode: InputMode,
    pending_command: Option<String>,
    status: String,
    n_calls: u64,
    cost: f64,
    scroll: u16,
    auto_scroll: bool,
    yolo: bool,
    last_redraw: Instant,
    dirty: bool,
}

impl App {
    fn new(initial_mode: &str) -> Self {
        Self {
            messages: Vec::new(),
            streaming_buf: None,
            streaming: false,
            input: String::new(),
            mode: InputMode::Task,
            pending_command: None,
            status: String::from("ready"),
            n_calls: 0,
            cost: 0.0,
            scroll: 0,
            auto_scroll: true,
            yolo: initial_mode == "yolo",
            last_redraw: Instant::now() - Duration::from_secs(1),
            dirty: true,
        }
    }
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    handle: AgentHandle,
    events: &mut mpsc::Receiver<AgentEvent>,
    model_name: String,
    cwd: String,
    initial_mode: String,
) -> Result<()> {
    let mut app = App::new(&initial_mode);
    let mut keys = EventStream::new();

    // Coalesce streaming redraws to ~60fps.
    let frame_min = Duration::from_millis(16);
    let mut tick = tokio::time::interval(Duration::from_millis(33));

    draw(terminal, &app, &model_name, &cwd)?;

    loop {
        tokio::select! {
            biased;

            // Keyboard
            key = keys.next() => {
                match key {
                    Some(Ok(Event::Key(k))) if k.kind == KeyEventKind::Press => {
                        match handle_key(k, &mut app, &handle).await {
                            KeyOutcome::Quit => break,
                            KeyOutcome::Redraw => app.dirty = true,
                            KeyOutcome::None => {}
                        }
                    }
                    Some(Ok(Event::Resize(_,_))) => app.dirty = true,
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
            }

            // Agent events
            ev = events.recv() => {
                match ev {
                    Some(e) => apply_event(e, &mut app),
                    None => break,
                }
            }

            _ = tick.tick() => {}
        }

        if app.dirty && app.last_redraw.elapsed() >= frame_min {
            draw(terminal, &app, &model_name, &cwd)?;
            app.last_redraw = Instant::now();
            app.dirty = false;
        }
    }
    Ok(())
}

fn apply_event(ev: AgentEvent, app: &mut App) {
    match ev {
        AgentEvent::MessageAppended(msg) => {
            // If this is an assistant placeholder, switch to streaming mode.
            if matches!(msg.role, crate::message::Role::Assistant) && msg.content.is_empty() {
                app.streaming_buf = Some(String::new());
                app.streaming = true;
                app.messages.push(msg);
            } else {
                app.messages.push(msg);
            }
        }
        AgentEvent::AssistantToken(t) => {
            if let Some(buf) = app.streaming_buf.as_mut() {
                buf.push_str(&t);
            }
        }
        AgentEvent::AssistantDone { content, cost, n_calls } => {
            // Patch the last assistant message with the final content.
            if let Some(last) = app.messages.last_mut() {
                if matches!(last.role, crate::message::Role::Assistant) {
                    last.content = content;
                }
            }
            app.streaming_buf = None;
            app.cost = cost;
            app.n_calls = n_calls;
        }
        AgentEvent::Status(s) => {
            app.status = s;
        }
        AgentEvent::AwaitingUser => {
            app.mode = InputMode::Task;
            app.pending_command = None;
            app.status = "awaiting your input".into();
        }
        AgentEvent::AwaitingConfirmation { command } => {
            app.mode = InputMode::Confirm;
            app.pending_command = Some(command);
            app.status = "confirm command".into();
        }
        AgentEvent::StreamingStarted => {
            app.streaming = true;
            app.mode = InputMode::Busy;
            app.status = "streaming…".into();
        }
        AgentEvent::StreamingEnded => {
            app.streaming = false;
        }
    }
    app.dirty = true;
}

enum KeyOutcome { Quit, Redraw, None }

async fn handle_key(
    k: crossterm::event::KeyEvent,
    app: &mut App,
    handle: &AgentHandle,
) -> KeyOutcome {
    use KeyCode::*;

    // Global shortcuts (always available).
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        match k.code {
            Char('c') => {
                handle.send(UserCommand::Interrupt).await;
                app.input.clear();
                app.status = "interrupted".into();
                return KeyOutcome::Redraw;
            }
            Char('d') | Char('q') => {
                handle.send(UserCommand::Quit).await;
                return KeyOutcome::Quit;
            }
            _ => {}
        }
    }

    match k.code {
        PageUp => {
            app.scroll = app.scroll.saturating_sub(5);
            app.auto_scroll = false;
            return KeyOutcome::Redraw;
        }
        PageDown => {
            app.scroll = app.scroll.saturating_add(5);
            return KeyOutcome::Redraw;
        }
        End => {
            app.auto_scroll = true;
            return KeyOutcome::Redraw;
        }
        Esc => {
            app.input.clear();
            return KeyOutcome::Redraw;
        }
        _ => {}
    }

    match app.mode {
        InputMode::Busy => {
            // Only Ctrl-C / Ctrl-D / scrolling work while busy.
            KeyOutcome::None
        }
        InputMode::Task => match k.code {
            Enter => {
                let text = std::mem::take(&mut app.input);
                let trimmed = text.trim();
                if trimmed.is_empty() { return KeyOutcome::None; }
                match trimmed {
                    "/y" => {
                        app.yolo = true;
                        handle.send(UserCommand::SetYolo).await;
                        app.status = "yolo mode".into();
                    }
                    "/c" => {
                        app.yolo = false;
                        handle.send(UserCommand::SetConfirm).await;
                        app.status = "confirm mode".into();
                    }
                    "/q" | "/quit" | "/exit" => {
                        handle.send(UserCommand::Quit).await;
                        return KeyOutcome::Quit;
                    }
                    _ => {
                        handle.send(UserCommand::Task(trimmed.to_string())).await;
                    }
                }
                KeyOutcome::Redraw
            }
            Backspace => { app.input.pop(); KeyOutcome::Redraw }
            Char(c) => {
                app.input.push(c);
                KeyOutcome::Redraw
            }
            _ => KeyOutcome::None,
        },
        InputMode::Confirm => match k.code {
            Enter => {
                let comment = app.input.trim().to_string();
                app.input.clear();
                if comment.is_empty() {
                    handle.send(UserCommand::Confirm(None)).await;
                } else if comment == "/y" {
                    app.yolo = true;
                    handle.send(UserCommand::SetYolo).await;
                    handle.send(UserCommand::Confirm(None)).await;
                } else {
                    handle.send(UserCommand::Confirm(Some(comment))).await;
                }
                KeyOutcome::Redraw
            }
            Backspace => { app.input.pop(); KeyOutcome::Redraw }
            Char(c) => { app.input.push(c); KeyOutcome::Redraw }
            _ => KeyOutcome::None,
        },
    }
}

fn draw(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &App,
    model_name: &str,
    cwd: &str,
) -> Result<()> {
    terminal.draw(|f| {
        let area = f.area();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(3),
                Constraint::Length(input_height(app)),
                Constraint::Length(1),
            ])
            .split(area);

        // Transcript
        let lines: Vec<Line> = transcript::render_messages(
            &app.messages,
            app.streaming_buf.as_deref(),
            app.n_calls,
            app.cost,
        );
        let transcript_block = Block::default()
            .title(" recine — transcript ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));

        // Compute a scroll offset for auto-scroll-to-bottom.
        let inner_height = chunks[0].height.saturating_sub(2) as usize;
        let total_lines = lines.len();
        let scroll = if app.auto_scroll {
            total_lines.saturating_sub(inner_height) as u16
        } else {
            app.scroll
        };
        let para = Paragraph::new(lines)
            .block(transcript_block)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0));
        f.render_widget(para, chunks[0]);

        // Input area
        let (title, body): (String, Vec<Line>) = match app.mode {
            InputMode::Busy => (" busy — Ctrl-C to interrupt ".into(), vec![Line::from(Span::styled(
                "(streaming…)",
                Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
            ))]),
            InputMode::Task => {
                let prompt = "> ";
                ( " task — Enter to send · /y yolo · /c confirm · Ctrl-D quit ".into(),
                  vec![Line::from(vec![
                    Span::styled(prompt, Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Span::raw(app.input.clone()),
                    Span::styled("▌", Style::default().fg(Color::White)),
                  ])])
            }
            InputMode::Confirm => {
                let cmd = app.pending_command.as_deref().unwrap_or("");
                let mut lines = vec![
                    Line::from(Span::styled(
                        format!("Run command? (Enter = yes, type to reject)"),
                        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    )),
                    Line::from(Span::styled(
                        format!("$ {cmd}"),
                        Style::default().fg(Color::Cyan),
                    )),
                ];
                lines.push(Line::from(vec![
                    Span::styled("> ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Span::raw(app.input.clone()),
                    Span::styled("▌", Style::default().fg(Color::White)),
                ]));
                (" confirm — Enter approves, type comment to reject ".into(), lines)
            }
        };
        let input_block = Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));
        let input_para = Paragraph::new(body).block(input_block).wrap(Wrap { trim: false });
        f.render_widget(input_para, chunks[1]);

        // Status bar
        let mode_str = if app.yolo { "yolo" } else { "confirm" };
        let stream_indicator = if app.streaming { " · streaming…" } else { "" };
        let status = format!(
            " {mode} · {model} · step {steps} · ${cost:.3} · {cwd} · {status}{stream}",
            mode = mode_str,
            model = model_name,
            steps = app.n_calls,
            cost = app.cost,
            cwd = cwd,
            status = app.status,
            stream = stream_indicator,
        );
        let status_para = Paragraph::new(Line::from(Span::styled(
            status,
            Style::default().bg(Color::DarkGray).fg(Color::White),
        )));
        f.render_widget(status_para, chunks[2]);
    })?;
    Ok(())
}

fn input_height(app: &App) -> u16 {
    match app.mode {
        InputMode::Confirm => 5,
        _ => 3,
    }
}
