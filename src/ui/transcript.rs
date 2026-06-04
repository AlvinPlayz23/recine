use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::message::{Message, Role};

/// One styled line in the transcript view.
pub fn render_messages<'a>(
    messages: &'a [Message],
    streaming_assistant: Option<&'a str>,
    n_calls: u64,
    cost: f64,
) -> Vec<Line<'a>> {
    let mut out = Vec::with_capacity(messages.len() * 4 + 8);
    for (i, msg) in messages.iter().enumerate() {
        // If this is the very last message and it's an assistant being streamed,
        // we'll render the streaming buffer instead. Skip empty placeholders.
        if i + 1 == messages.len()
            && msg.role == Role::Assistant
            && msg.content.is_empty()
            && streaming_assistant.is_some()
        {
            continue;
        }
        push_message(&mut out, msg, n_calls, cost);
        out.push(Line::default());
    }
    if let Some(streaming) = streaming_assistant {
        let header = format!("Assistant (step {n_calls} · ${cost:.2}) ▌");
        out.push(Line::from(Span::styled(
            header,
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
        for line in streaming.split('\n') {
            out.push(Line::from(line.to_string()));
        }
        out.push(Line::default());
    }
    out
}

fn push_message<'a>(out: &mut Vec<Line<'a>>, msg: &'a Message, n_calls: u64, cost: f64) {
    let (header_text, header_style) = match msg.role {
        Role::System => (
            "System".to_string(),
            Style::default().fg(Color::DarkGray).add_modifier(Modifier::DIM),
        ),
        Role::User => (
            "User".to_string(),
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
        Role::Assistant => (
            format!("Assistant (step {n_calls} · ${cost:.2})"),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
        Role::Tool => {
            let rc = msg.returncode.unwrap_or(0);
            let cmd = msg.command.as_deref().unwrap_or("");
            let display = if cmd.is_empty() {
                format!("Tool [rc={rc}]")
            } else {
                format!("Tool [rc={rc}] $ {}", truncate_inline(cmd, 80))
            };
            (
                display,
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            )
        }
        Role::Exit => (
            "Done".to_string(),
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        ),
    };
    out.push(Line::from(Span::styled(header_text, header_style)));

    let body_style = match msg.role {
        Role::System => Style::default().fg(Color::DarkGray),
        Role::Tool => Style::default().fg(Color::Gray),
        _ => Style::default(),
    };
    for line in msg.content.split('\n') {
        out.push(Line::from(Span::styled(line.to_string(), body_style)));
    }
}

fn truncate_inline(s: &str, max: usize) -> String {
    let one_line: String = s.chars().map(|c| if c == '\n' { ' ' } else { c }).collect();
    if one_line.chars().count() <= max {
        one_line
    } else {
        let truncated: String = one_line.chars().take(max).collect();
        format!("{truncated}…")
    }
}
