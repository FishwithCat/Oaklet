//! Full-screen drawing for the terminal UI.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::shared::paths;

use super::{Overlay, Tui};

const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::DarkGray;
const ERROR: Color = Color::Red;
const WARN: Color = Color::Yellow;
const OK: Color = Color::Green;

const HINTS_IDLE: &str = "Enter send · Ctrl+D quit · ↑↓ history · PgUp/PgDn scroll · /help";
const HINTS_RUNNING: &str = "Enter steer · Esc stop · PgUp/PgDn scroll · /help";
/// The draft grows with its lines up to this many, then scrolls.
const MAX_COMPOSER_LINES: usize = 8;

pub(super) fn draw(frame: &mut Frame, tui: &mut Tui) {
    let area = frame.area();
    let notice = tui.notice_text();
    let notice_rows = if notice.is_some() { 1 } else { 0 };
    let rows = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(notice_rows),
        Constraint::Length(composer_height(tui, area.height, notice_rows)),
        Constraint::Length(2),
    ])
    .split(area);

    draw_transcript(frame, tui, rows[0]);
    if let Some((text, error)) = notice {
        let style = Style::default().fg(if error { ERROR } else { MUTED });
        let line = Line::from(vec![
            Span::styled(if error { "! " } else { "· " }, style),
            Span::styled(text.to_string(), style),
        ]);
        frame.render_widget(Paragraph::new(line), rows[1]);
    }
    draw_composer(frame, tui, rows[2]);
    draw_footer(frame, tui, rows[3]);

    if tui.approval.is_some() {
        draw_approval(frame, tui, area);
    } else if let Some(overlay) = &tui.overlay {
        draw_overlay(frame, overlay, area);
    }
}

fn draw_transcript(frame: &mut Frame, tui: &Tui, area: Rect) {
    let paragraph = Paragraph::new(transcript(tui)).wrap(Wrap { trim: false });
    let total = paragraph.line_count(area.width);
    let max_scroll = total.saturating_sub(area.height as usize);
    let offset = (tui.scroll_from_bottom as usize).min(max_scroll);
    let scroll = max_scroll.saturating_sub(offset).min(u16::MAX as usize) as u16;
    frame.render_widget(paragraph.scroll((scroll, 0)), area);
}

/// Composer rows: one rule above and below, plus one row per draft line up to
/// [`MAX_COMPOSER_LINES`], never crowding out the transcript, notice or footer.
fn composer_height(tui: &Tui, height: u16, notice_rows: u16) -> u16 {
    let lines = tui.input.split('\n').count().min(MAX_COMPOSER_LINES) as u16;
    let room = height.saturating_sub(notice_rows + 3 + 2 + 2).max(1);
    lines.min(room) + 2
}

fn draw_composer(frame: &mut Frame, tui: &Tui, area: Rect) {
    let body_height = area.height.saturating_sub(2).max(1);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(body_height),
        Constraint::Length(1),
    ])
    .split(area);
    let rule = "─".repeat(area.width as usize);
    let rule_line = Line::from(Span::styled(rule, Style::default().fg(MUTED)));
    frame.render_widget(Paragraph::new(rule_line.clone()), rows[0]);
    frame.render_widget(Paragraph::new(rule_line), rows[2]);

    // Keep one column of padding on each side so text never touches the edge.
    let inner_width = area.width.saturating_sub(2).max(1) as usize;
    let body = rows[1];
    let (cursor_column, cursor_row) = if tui.input.is_empty() {
        let hints = if tui.running || tui.view.compacting {
            HINTS_RUNNING
        } else {
            HINTS_IDLE
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    truncate_to_width(hints, inner_width, ""),
                    Style::default().fg(MUTED),
                ),
            ])),
            body,
        );
        (0usize, body.y)
    } else {
        draw_draft(frame, tui, body, inner_width)
    };
    if tui.overlay.is_none() && tui.approval.is_none() && body.height > 0 {
        let x = area
            .x
            .saturating_add(1)
            .saturating_add(cursor_column.min(u16::MAX as usize) as u16)
            .min(area.right().saturating_sub(1));
        frame.set_cursor_position((x, cursor_row));
    }
}

/// Draw the draft lines that fit, scrolled to keep the cursor visible, and
/// report the cursor's column and row.
fn draw_draft(frame: &mut Frame, tui: &Tui, body: Rect, inner_width: usize) -> (usize, u16) {
    let lines: Vec<&str> = tui.input.split('\n').collect();
    let (cursor_line, cursor_column) = draft_cursor(tui);
    let height = body.height.max(1) as usize;
    let first = (cursor_line + 1).saturating_sub(height);
    let mut at = (0usize, body.y);
    for (offset, index) in (first..lines.len()).take(height).enumerate() {
        let area = Rect {
            y: body.y + offset as u16,
            height: 1,
            ..body
        };
        let text = lines[index];
        let mut paragraph = Paragraph::new(Line::from(Span::raw(format!(" {text}"))));
        if index == cursor_line {
            let prefix: String = text.chars().take(cursor_column).collect();
            let width = UnicodeWidthStr::width(prefix.as_str());
            let hscroll = width.saturating_sub(inner_width.saturating_sub(1));
            paragraph = paragraph.scroll((0, hscroll.min(u16::MAX as usize) as u16));
            at = (width.saturating_sub(hscroll), area.y);
        }
        frame.render_widget(paragraph, area);
    }
    at
}

/// Line and column of the cursor inside the draft.
fn draft_cursor(tui: &Tui) -> (usize, usize) {
    let mut line = 0;
    let mut column = 0;
    for ch in tui.input.chars().take(tui.cursor) {
        if ch == '\n' {
            line += 1;
            column = 0;
        } else {
            column += 1;
        }
    }
    (line, column)
}

fn draw_footer(frame: &mut Frame, tui: &Tui, area: Rect) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(area);
    frame.render_widget(Paragraph::new(status_line(tui, area.width)), rows[0]);
    frame.render_widget(Paragraph::new(usage_line(tui, area.width)), rows[1]);
}

fn status_line(tui: &Tui, width: u16) -> Line<'static> {
    let (state, color) = agent_state(tui);
    let model = tui.backend.model();
    let state_width = UnicodeWidthStr::width(state.as_str());
    let model_width = UnicodeWidthStr::width(model.as_str());
    let reserved = state_width + 2 + if model.is_empty() { 0 } else { model_width + 4 };
    let path_budget = (width as usize).saturating_sub(reserved).max(8);
    let path = elide_left(&workspace_label(tui), path_budget);
    let left = vec![
        Span::styled(path, Style::default().fg(MUTED)),
        Span::raw("  "),
        Span::styled(state, Style::default().fg(color)),
    ];
    let right = if model.is_empty() {
        Vec::new()
    } else {
        vec![Span::styled(model, Style::default().fg(ACCENT))]
    };
    pair_line(left, right, width)
}

fn usage_line(tui: &Tui, width: u16) -> Line<'static> {
    let mut left = Vec::new();
    if let Some(context) = &tui.view.context
        && context.window > 0
    {
        left.push(Span::styled(
            format!(
                "{}/{}",
                compact_tokens(context.used),
                compact_tokens(context.window)
            ),
            Style::default().fg(MUTED),
        ));
    }
    let mut parts = Vec::new();
    if let Some(rate) = format_token_rate(tui.last_rate) {
        parts.push(rate);
    }
    if let Some(usage) = &tui.view.last_usage {
        parts.push(format!(
            "↑{} ↓{}",
            compact_tokens(usage.prompt_tokens),
            compact_tokens(usage.completion_tokens)
        ));
    }
    if tui.view.turns > 0 {
        parts.push(format!(
            "{} turn{}",
            tui.view.turns,
            if tui.view.turns == 1 { "" } else { "s" }
        ));
    }
    let right = if parts.is_empty() {
        Vec::new()
    } else {
        vec![Span::styled(parts.join(" · "), Style::default().fg(MUTED))]
    };
    pair_line(left, right, width)
}

fn agent_state(tui: &Tui) -> (String, Color) {
    if tui.view.compacting {
        ("compacting".into(), WARN)
    } else if tui.running {
        let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        (
            format!("{} running", frames[tui.spinner % frames.len()]),
            WARN,
        )
    } else {
        ("● idle".into(), OK)
    }
}

fn workspace_label(tui: &Tui) -> String {
    let path = &tui.backend.workspace;
    let Some(home) = paths::home_dir() else {
        return path.to_string_lossy().into_owned();
    };
    let Ok(rest) = path.strip_prefix(&home) else {
        return path.to_string_lossy().into_owned();
    };
    if rest.as_os_str().is_empty() {
        "~".into()
    } else {
        format!("~/{}", rest.to_string_lossy().replace('\\', "/"))
    }
}

/// Place a right side against a left side at the footer's edges.
///
/// The right side yields first, matching the reference layout: identity and
/// state stay readable on a narrow terminal while metrics are clipped.
fn pair_line(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: u16) -> Line<'static> {
    let width = width as usize;
    let left_width = spans_width(&left);
    if left_width >= width {
        return Line::from(truncate_spans(&left, width));
    }
    let available = width.saturating_sub(left_width + 2);
    let right = truncate_spans(&right, available);
    let right_width = spans_width(&right);
    let mut spans = left;
    if right_width > 0 {
        let gap = width.saturating_sub(left_width + right_width).max(1);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.extend(right);
    }
    Line::from(spans)
}

fn spans_width(spans: &[Span<'static>]) -> usize {
    spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum()
}

fn truncate_spans(spans: &[Span<'static>], max_width: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut used = 0;
    for span in spans {
        if used >= max_width {
            break;
        }
        let mut content = String::new();
        let mut overflow = false;
        for ch in span.content.chars() {
            let width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + width > max_width {
                overflow = true;
                break;
            }
            content.push(ch);
            used += width;
        }
        if !content.is_empty() {
            out.push(Span::styled(content, span.style));
        }
        if overflow {
            break;
        }
    }
    out
}

/// Keep the basename visible when a long path has to yield.
fn elide_left(text: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return "…".to_string();
    }
    let budget = max_width - 1;
    let base_start = text
        .rfind('/')
        .or_else(|| text.rfind('\\'))
        .map(|index| index + 1)
        .unwrap_or(0);
    let base = &text[base_start..];
    if !base.is_empty() && UnicodeWidthStr::width(base) + 2 <= budget {
        return format!("…/{base}");
    }
    let mut suffix = Vec::new();
    let mut used = 0;
    for ch in text.chars().rev() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + width > budget {
            break;
        }
        suffix.push(ch);
        used += width;
    }
    suffix.reverse();
    format!("…{}", suffix.into_iter().collect::<String>())
}

fn truncate_to_width(text: &str, max_width: usize, suffix: &str) -> String {
    let suffix_width = UnicodeWidthStr::width(suffix);
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    if max_width <= suffix_width {
        return suffix.to_string();
    }
    let budget = max_width - suffix_width;
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + width > budget {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push_str(suffix);
    out
}

fn transcript(tui: &Tui) -> Text<'static> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if tui.view.items.is_empty() {
        let workspace = tui.backend.workspace.to_string_lossy().into_owned();
        lines.push(Line::from(Span::styled(
            "Oaklet",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            format!("Workspace: {workspace}"),
            Style::default().fg(MUTED),
        )));
        lines.push(Line::raw(""));
        lines.push(Line::from(
            "Ask about the code, fix a bug, or run a command. Type /help for app commands.",
        ));
        lines.push(Line::from(""));
    }
    for item in &tui.view.items {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "user" => user_item(&mut lines, item),
            "assistant" => assistant_item(&mut lines, item),
            "reasoning" => reasoning_item(&mut lines, item),
            "tool" => tool_item(&mut lines, item),
            "notice" => notice_item(&mut lines, item),
            "plan" => plan_item(&mut lines, item),
            _ => {}
        }
    }
    if tui.view.has_more {
        lines.insert(0, Line::raw(""));
        lines.insert(
            0,
            Line::from(Span::styled(
                "… older messages are not shown",
                Style::default().fg(MUTED),
            )),
        );
    }
    if !tui.view.pending.is_empty() {
        gap(&mut lines);
    }
    for pending in &tui.view.pending {
        let label = if pending.mode == crate::chat::InputMode::Queue {
            "queued"
        } else {
            "steering"
        };
        lines.push(Line::from(vec![
            Span::styled(format!("↳ {label}: "), Style::default().fg(WARN)),
            Span::styled(pending.text.clone(), Style::default().fg(MUTED)),
        ]));
    }
    Text::from(lines)
}

fn text_of(item: &Value) -> String {
    plain(
        item.get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end(),
    )
}

/// Drop terminal escape sequences and carriage returns from model or tool text
/// so a coloured command cannot corrupt the frame.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for code in chars.by_ref() {
                        if ('@'..='~').contains(&code) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(code) = chars.next() {
                        if code == '\u{7}' {
                            break;
                        }
                        if code == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

fn push_text(lines: &mut Vec<Line<'static>>, text: &str, prefix: &'static str, style: Style) {
    for (index, row) in text.lines().enumerate() {
        let lead = if index == 0 { prefix } else { "  " };
        lines.push(Line::from(vec![
            Span::styled(lead, Style::default().fg(MUTED)),
            Span::styled(row.to_string(), style),
        ]));
    }
    if text.is_empty() {
        lines.push(Line::from(Span::styled(prefix, Style::default().fg(MUTED))));
    }
}

/// Keep one blank line between transcript blocks, never a run of them.
fn gap(lines: &mut Vec<Line<'static>>) {
    let needs_gap = lines.last().is_some_and(|line| {
        line.spans
            .iter()
            .any(|span| !span.content.as_ref().is_empty())
    });
    if needs_gap {
        lines.push(Line::raw(""));
    }
}

fn user_item(lines: &mut Vec<Line<'static>>, item: &Value) {
    gap(lines);
    push_text(
        lines,
        &text_of(item),
        "› ",
        Style::default().add_modifier(Modifier::BOLD),
    );
}

fn assistant_item(lines: &mut Vec<Line<'static>>, item: &Value) {
    gap(lines);
    let streaming = item
        .get("streaming")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = text_of(item);
    for (index, row) in text.lines().enumerate() {
        let mut spans = vec![Span::raw(row.to_string())];
        if streaming && index == text.lines().count().saturating_sub(1) {
            spans.push(Span::styled("▌", Style::default().fg(ACCENT)));
        }
        lines.push(Line::from(spans));
    }
    if text.is_empty() && streaming {
        lines.push(Line::from(Span::styled("▌", Style::default().fg(ACCENT))));
    }
}

fn reasoning_item(lines: &mut Vec<Line<'static>>, item: &Value) {
    let text = text_of(item);
    if text.is_empty() {
        return;
    }
    gap(lines);
    lines.push(Line::from(Span::styled(
        "thinking",
        Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
    )));
    let rows: Vec<&str> = text.lines().collect();
    for row in rows.iter().take(8) {
        lines.push(Line::from(Span::styled(
            row.to_string(),
            Style::default().fg(MUTED),
        )));
    }
    if rows.len() > 8 {
        lines.push(Line::from(Span::styled("  …", Style::default().fg(MUTED))));
    }
}

fn tool_item(lines: &mut Vec<Line<'static>>, item: &Value) {
    gap(lines);
    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
    let (icon, color) = match status {
        "ok" => ("✓", OK),
        "error" => ("✗", ERROR),
        "awaiting" => ("?", WARN),
        "running" => ("●", WARN),
        _ => ("◌", MUTED),
    };
    let name = item.get("name").and_then(Value::as_str).unwrap_or("tool");
    let summary = plain(
        item.get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim(),
    );
    let mut spans = vec![
        Span::styled(format!("{icon} "), Style::default().fg(color)),
        Span::styled(
            name.to_string(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ];
    if !summary.is_empty() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(summary, Style::default().fg(MUTED)));
    }
    if let Some(duration) = item.get("durationMs").and_then(Value::as_u64) {
        spans.push(Span::styled(
            format!("  {:.1}s", duration as f64 / 1000.0),
            Style::default().fg(MUTED),
        ));
    }
    lines.push(Line::from(spans));

    if let Some(diffs) = item.get("diffs").and_then(Value::as_array) {
        for diff in diffs {
            let path = diff.get("path").and_then(Value::as_str).unwrap_or("");
            let added = diff.get("added").and_then(Value::as_u64).unwrap_or(0);
            let removed = diff.get("removed").and_then(Value::as_u64).unwrap_or(0);
            lines.push(Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(format!("+{added}"), Style::default().fg(OK)),
                Span::raw(" "),
                Span::styled(format!("-{removed}"), Style::default().fg(ERROR)),
                Span::raw(" "),
                Span::styled(path.to_string(), Style::default().fg(MUTED)),
            ]));
        }
    }

    let output = plain(item.get("output").and_then(Value::as_str).unwrap_or(""));
    let limit = if status == "error" { 14 } else { 6 };
    for row in output.lines().take(limit) {
        lines.push(Line::from(vec![
            Span::styled("  │ ", Style::default().fg(MUTED)),
            Span::styled(row.to_string(), Style::default().fg(MUTED)),
        ]));
    }
    if output.lines().count() > limit {
        lines.push(Line::from(Span::styled(
            "  │ …",
            Style::default().fg(MUTED),
        )));
    }
}

fn notice_item(lines: &mut Vec<Line<'static>>, item: &Value) {
    gap(lines);
    let tone = item.get("tone").and_then(Value::as_str).unwrap_or("muted");
    let color = if tone == "error" { ERROR } else { MUTED };
    lines.push(Line::from(vec![
        Span::styled("· ", Style::default().fg(color)),
        Span::styled(text_of(item), Style::default().fg(color)),
    ]));
}

fn plan_item(lines: &mut Vec<Line<'static>>, item: &Value) {
    gap(lines);
    let version = item.get("version").and_then(Value::as_u64).unwrap_or(0);
    let status = item
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("draft");
    lines.push(Line::from(vec![
        Span::styled(
            format!("plan v{version}"),
            Style::default().fg(WARN).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" · {status}"), Style::default().fg(MUTED)),
    ]));
    let steps = plain(item.get("steps").and_then(Value::as_str).unwrap_or(""));
    for row in steps.lines().take(12) {
        lines.push(Line::from(Span::styled(
            format!("  {row}"),
            Style::default().fg(MUTED),
        )));
    }
    if steps.lines().count() > 12 {
        lines.push(Line::from(Span::styled("  …", Style::default().fg(MUTED))));
    }
}

fn draw_approval(frame: &mut Frame, tui: &Tui, area: Rect) {
    let Some(approval) = &tui.approval else {
        return;
    };
    let popup = centered(area, 78, 70);
    frame.render_widget(Clear, popup);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                approval.tool.clone(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" needs approval", Style::default().fg(MUTED)),
        ]),
        Line::raw(""),
        Line::from(approval.prompt.clone()),
    ];
    if !approval.detail.trim().is_empty() {
        lines.push(Line::raw(""));
        for row in plain(&approval.detail).lines().take(10) {
            lines.push(Line::from(Span::styled(
                row.to_string(),
                Style::default().fg(MUTED),
            )));
        }
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("y", Style::default().fg(OK).add_modifier(Modifier::BOLD)),
        Span::styled(" allow  ", Style::default().fg(MUTED)),
        Span::styled("a", Style::default().fg(OK).add_modifier(Modifier::BOLD)),
        Span::styled(" always  ", Style::default().fg(MUTED)),
        Span::styled("n", Style::default().fg(ERROR).add_modifier(Modifier::BOLD)),
        Span::styled(" deny", Style::default().fg(MUTED)),
    ]));
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(
            Block::bordered()
                .title(" Approval ")
                .border_style(Style::default().fg(WARN)),
        );
    frame.render_widget(paragraph, popup);
}

fn draw_overlay(frame: &mut Frame, overlay: &Overlay, area: Rect) {
    match overlay {
        Overlay::Help => draw_help(frame, area),
        Overlay::Sessions { sessions, selected } => draw_sessions(frame, sessions, *selected, area),
    }
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let popup = centered(area, 62, 60);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled(
            "Commands",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        command_line("/help", "Show this list"),
        command_line("/new", "Start a new chat"),
        command_line("/sessions", "Choose a stored chat"),
        command_line("/resume <id>", "Resume a stored chat"),
        command_line("/stop", "Stop the running reply"),
        command_line("/mouse", "Toggle mouse wheel scrolling"),
        command_line("/quit", "Leave Oaklet"),
        Line::raw(""),
        Line::from("Other slash text is sent to the agent."),
        Line::raw(""),
        Line::from(Span::styled(
            "Keys",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        command_line("Enter", "Send the draft or steer the running turn"),
        command_line("Shift/Cmd+Enter", "New line in the draft (Ctrl+J)"),
        command_line("Esc", "Stop the running turn"),
        command_line("Ctrl+C", "Stop, then quit when idle"),
        command_line("Ctrl+D", "Quit"),
        command_line("PgUp/PgDn", "Scroll the transcript"),
        command_line("Shift+drag", "Select transcript text (mouse off: drag)"),
        command_line("↑/↓", "Recall earlier prompts"),
    ];
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(
            Block::bordered()
                .title(" Help ")
                .border_style(Style::default().fg(ACCENT)),
        );
    frame.render_widget(paragraph, popup);
}

fn command_line(key: &'static str, text: &'static str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<16}"), Style::default().fg(ACCENT)),
        Span::styled(text, Style::default().fg(MUTED)),
    ])
}

fn draw_sessions(
    frame: &mut Frame,
    sessions: &[crate::chat::SessionSummary],
    selected: usize,
    area: Rect,
) {
    let popup = centered(area, 74, 60);
    frame.render_widget(Clear, popup);
    let mut lines = Vec::new();
    for (index, session) in sessions.iter().enumerate() {
        let title = if session.title.trim().is_empty() {
            "(untitled)"
        } else {
            session.title.trim()
        };
        let row = format!(
            "{} · {} turns · {}",
            title,
            session.turns,
            short_id(&session.id)
        );
        let style = if index == selected {
            Style::default()
                .fg(ACCENT)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(row, style)));
    }
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(
            Block::bordered()
                .title(" Chats  Enter open · Esc close ")
                .border_style(Style::default().fg(ACCENT)),
        );
    frame.render_widget(paragraph, popup);
}

fn short_id(id: &str) -> String {
    id.chars().take(12).collect()
}

fn centered(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let vertical = Layout::vertical([
        Constraint::Percentage((100 - percent_y) / 2),
        Constraint::Percentage(percent_y),
        Constraint::Percentage((100 - percent_y) / 2),
    ])
    .split(area);
    Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .split(vertical[1])[1]
}

fn format_token_rate(rate: Option<f64>) -> Option<String> {
    let rate = rate.filter(|rate| rate.is_finite() && *rate > 0.0)?;
    let label = if rate >= 1_000.0 {
        let thousands = rate / 1_000.0;
        if thousands < 10.0 {
            format!("{thousands:.1}k tok/s")
        } else {
            format!("{thousands:.0}k tok/s")
        }
    } else if rate >= 100.0 {
        format!("{rate:.0} tok/s")
    } else {
        format!("{rate:.1} tok/s")
    };
    Some(label)
}

fn compact_tokens(tokens: usize) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let thousands = tokens as f64 / 1_000.0;
    if thousands < 10.0 {
        format!("{thousands:.1}k")
    } else {
        format!("{:.0}k", thousands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_token_counts() {
        assert_eq!(compact_tokens(999), "999");
        assert_eq!(compact_tokens(1_500), "1.5k");
        assert_eq!(compact_tokens(15_000), "15k");
    }

    #[test]
    fn formats_token_throughput() {
        assert_eq!(format_token_rate(None), None);
        assert_eq!(format_token_rate(Some(0.0)), None);
        assert_eq!(format_token_rate(Some(42.34)), Some("42.3 tok/s".into()));
        assert_eq!(format_token_rate(Some(123.4)), Some("123 tok/s".into()));
        assert_eq!(format_token_rate(Some(1_234.0)), Some("1.2k tok/s".into()));
        assert_eq!(format_token_rate(Some(12_345.0)), Some("12k tok/s".into()));
    }

    #[test]
    fn strips_terminal_escape_sequences() {
        assert_eq!(plain("\u{1b}[31mred\u{1b}[0m text"), "red text");
        assert_eq!(plain("a\rb"), "ab");
        assert_eq!(plain("\u{1b}]0;title\u{7}ok"), "ok");
    }

    #[test]
    fn keeps_a_single_gap_between_blocks() {
        let mut lines = Vec::new();
        gap(&mut lines);
        assert!(lines.is_empty());
        lines.push(Line::from("first"));
        gap(&mut lines);
        gap(&mut lines);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn keeps_the_basename_when_eliding_paths() {
        assert_eq!(elide_left("/a/b/Meowshot", 12), "…/Meowshot");
        assert_eq!(elide_left("short", 12), "short");
        assert!(UnicodeWidthStr::width(elide_left("你好世界你好", 5).as_str()) <= 5);
    }

    #[test]
    fn truncates_to_terminal_width() {
        assert_eq!(truncate_to_width("hello", 5, ""), "hello");
        assert_eq!(truncate_to_width("hello", 4, ""), "hell");
        assert_eq!(truncate_to_width("你好世界", 5, ""), "你好");
        assert_eq!(truncate_to_width("hello", 2, "…"), "h…");
    }

    #[test]
    fn pairs_the_footer_edges() {
        let line = pair_line(vec![Span::raw("left")], vec![Span::raw("right")], 20);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "left           right");
        assert_eq!(UnicodeWidthStr::width(text.as_str()), 20);
    }

    #[test]
    fn gives_the_left_side_priority() {
        let line = pair_line(vec![Span::raw("left")], vec![Span::raw("0123456789")], 12);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "left  012345");
        assert_eq!(UnicodeWidthStr::width(text.as_str()), 12);
    }

    #[test]
    fn centers_an_overlay() {
        let area = Rect::new(0, 0, 100, 40);
        let popup = centered(area, 60, 50);
        assert_eq!(popup.width, 60);
        assert_eq!(popup.height, 20);
        assert_eq!(popup.x, 20);
        assert_eq!(popup.y, 10);
    }
}
