use anyhow::Result;
use crossterm::event::{Event, KeyCode, MouseButton, MouseEventKind};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

use crate::tui::app::App;
use crate::tui::components::{Component, Message};
use crate::tui::markdown::{truncate_spans_to_width, MarkdownHeading};
use crate::tui::ui::{
    centered_rect_in, page_step, popup_bounds, popup_title_budget, rect_contains,
    render_popup_close_button, render_scroll_indicator, truncate_end_width, ScrollWindow,
};

fn heading_row_line(
    heading: &MarkdownHeading,
    row_style: Style,
    badge_style: Style,
    inner_width: usize,
) -> Line<'static> {
    if inner_width == 0 {
        return Line::default();
    }
    let badge_text = format!("H{} ", heading.level);
    let badge_width = badge_text.width();
    let indent_budget = inner_width.saturating_sub(badge_width.saturating_add(1));
    let indent_text = "  ".repeat(heading.level.saturating_sub(1) as usize);
    let indent_spans =
        truncate_spans_to_width(&[Span::styled(indent_text, row_style)], indent_budget);
    let indent_width: usize = indent_spans
        .iter()
        .map(|span| span.content.as_ref().width())
        .sum();
    let badge_spans = if indent_width.saturating_add(badge_width) <= inner_width {
        vec![Span::styled(badge_text, badge_style)]
    } else {
        truncate_spans_to_width(
            &[Span::styled(badge_text, badge_style)],
            inner_width.saturating_sub(indent_width),
        )
    };
    let badge_used: usize = badge_spans
        .iter()
        .map(|span| span.content.as_ref().width())
        .sum();
    let title_budget = inner_width.saturating_sub(indent_width.saturating_add(badge_used));
    let mut spans = indent_spans;
    spans.extend(badge_spans);
    if title_budget > 0 {
        let title_text = truncate_end_width(&heading.title, title_budget);
        spans.push(Span::styled(title_text, row_style));
    }
    Line::from(spans)
}

pub struct MarkdownOutlineComponent {
    last_area: Option<Rect>,
    last_close_rect: Option<Rect>,
    last_window: Option<ScrollWindow>,
    was_open: bool,
    last_click: Option<(Instant, usize)>,
}

impl MarkdownOutlineComponent {
    pub fn new() -> Self {
        Self {
            last_area: None,
            last_close_rect: None,
            last_window: None,
            was_open: false,
            last_click: None,
        }
    }

    #[cfg(test)]
    pub fn last_area(&self) -> Option<Rect> {
        self.last_area
    }

    #[cfg(test)]
    pub fn close_rect(&self) -> Option<Rect> {
        self.last_close_rect
    }

    #[cfg(test)]
    pub fn last_window(&self) -> Option<ScrollWindow> {
        self.last_window
    }

    fn reset(&mut self) {
        self.last_area = None;
        self.last_close_rect = None;
        self.last_window = None;
        self.was_open = false;
        self.last_click = None;
    }

    fn move_selection(app: &mut App, delta: i32) {
        let Some(len) = app
            .preview_markdown_doc
            .as_ref()
            .map(|doc| doc.headings.len())
        else {
            return;
        };
        if len == 0 {
            return;
        }
        let current = app.markdown_outline_selected.min(len - 1) as i32;
        app.markdown_outline_selected = (current + delta).clamp(0, len as i32 - 1) as usize;
    }

    fn move_selection_scrolling(app: &mut App, mut delta: i32) {
        if app.config.reverse_scroll {
            delta = -delta;
        }
        Self::move_selection(app, delta);
    }

    fn jump_to_selected(app: &mut App) {
        let index = app.markdown_outline_selected;
        app.jump_to_markdown_heading(index);
        app.show_markdown_outline = false;
    }
}

impl Component for MarkdownOutlineComponent {
    fn draw(&mut self, f: &mut Frame, _area: Rect, app: &mut App) {
        if !app.show_markdown_outline {
            self.reset();
            return;
        }
        if !self.was_open {
            self.was_open = true;
            self.last_click = None;
        }
        let Some(doc) = app.preview_markdown_doc.as_ref() else {
            app.show_markdown_outline = false;
            self.reset();
            return;
        };
        if doc.headings.is_empty() {
            app.show_markdown_outline = false;
            self.reset();
            return;
        }
        let headings = doc.headings.clone();
        let selected = app
            .markdown_outline_selected
            .min(headings.len().saturating_sub(1));
        app.markdown_outline_selected = selected;

        let bounds = popup_bounds(f.area());
        let max_line_width = headings
            .iter()
            .map(|heading| {
                (heading.level.saturating_sub(1) as usize) * 2 + 3 + heading.title.width()
            })
            .max()
            .unwrap_or(12);
        let width = ((max_line_width + 4).max(20) as u16)
            .min(bounds.width.max(1))
            .max(1);
        let max_visible_rows = 12usize.min(bounds.height.saturating_sub(2).max(1) as usize);
        let desired_rows = headings.len().min(max_visible_rows).max(1);
        let height = (desired_rows as u16 + 2).min(bounds.height.max(1)).max(1);
        let area = centered_rect_in(bounds, width, height);
        self.last_area = Some(area);
        f.render_widget(Clear, area);

        let title = truncate_end_width(" Outline ", popup_title_budget(area));
        let block = Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan));
        let inner = block.inner(area);
        f.render_widget(block, area);
        self.last_close_rect = render_popup_close_button(f, area);
        if inner.width == 0 || inner.height == 0 {
            self.last_window = Some(ScrollWindow {
                offset: 0,
                visible: 0,
                total: headings.len(),
            });
            return;
        }

        let visible = inner.height as usize;
        let total = headings.len();
        let mut offset = selected.saturating_add(1).saturating_sub(visible);
        offset = offset.min(total.saturating_sub(visible));
        let window = ScrollWindow {
            offset,
            visible: visible.min(total),
            total,
        };
        self.last_window = Some(window);

        let mut lines = Vec::new();
        for (row_offset, heading) in headings
            .iter()
            .skip(window.offset)
            .take(window.visible)
            .enumerate()
        {
            let index = window.offset + row_offset;
            let is_selected = index == selected;
            let row_style = if is_selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let badge_style = if is_selected {
                row_style
            } else {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            };
            lines.push(heading_row_line(
                heading,
                row_style,
                badge_style,
                inner.width as usize,
            ));
        }
        f.render_widget(Paragraph::new(lines), inner);
        if window.can_scroll() {
            render_scroll_indicator(f, inner, window);
        }
    }

    async fn handle_event(&mut self, event: &Event, app: &mut App) -> Result<Message> {
        if !app.show_markdown_outline {
            return Ok(Message::Consume);
        }
        match event {
            Event::Key(key) => match key.code {
                KeyCode::Esc | KeyCode::Char('o') | KeyCode::Char('q') => {
                    app.show_markdown_outline = false;
                    self.last_click = None;
                }
                KeyCode::Up => Self::move_selection_scrolling(app, -1),
                KeyCode::Down => Self::move_selection_scrolling(app, 1),
                KeyCode::PageUp => {
                    let step = self
                        .last_window
                        .map(|window| page_step(window.visible) as i32)
                        .unwrap_or(5);
                    Self::move_selection_scrolling(app, -step);
                }
                KeyCode::PageDown => {
                    let step = self
                        .last_window
                        .map(|window| page_step(window.visible) as i32)
                        .unwrap_or(5);
                    Self::move_selection_scrolling(app, step);
                }
                KeyCode::Home => Self::move_selection(app, i16::MIN as i32),
                KeyCode::End => Self::move_selection(app, i16::MAX as i32),
                KeyCode::Enter => Self::jump_to_selected(app),
                _ => {}
            },
            Event::Mouse(mouse) => {
                let (x, y) = (mouse.column, mouse.row);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        if let Some(rect) = self.last_close_rect {
                            if rect_contains(rect, x, y) {
                                app.show_markdown_outline = false;
                                self.last_close_rect = None;
                                self.last_click = None;
                                return Ok(Message::Consume);
                            }
                        }
                        if let Some(area) = self.last_area {
                            if rect_contains(area, x, y) {
                                let inner_top = area.y.saturating_add(1);
                                let inner_bottom =
                                    area.y.saturating_add(area.height.saturating_sub(1));
                                if y >= inner_top && y < inner_bottom {
                                    let offset =
                                        self.last_window.map(|window| window.offset).unwrap_or(0);
                                    let index = offset + (y - inner_top) as usize;
                                    let total = app
                                        .preview_markdown_doc
                                        .as_ref()
                                        .map(|doc| doc.headings.len())
                                        .unwrap_or(0);
                                    if index < total {
                                        let now = Instant::now();
                                        let is_double = self
                                            .last_click
                                            .map(|(last_time, last_index)| {
                                                last_index == index
                                                    && now.duration_since(last_time)
                                                        <= Duration::from_millis(500)
                                            })
                                            .unwrap_or(false);
                                        app.markdown_outline_selected = index;
                                        if is_double {
                                            self.last_click = None;
                                            Self::jump_to_selected(app);
                                        } else {
                                            self.last_click = Some((now, index));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    MouseEventKind::ScrollUp => Self::move_selection_scrolling(app, -1),
                    MouseEventKind::ScrollDown => Self::move_selection_scrolling(app, 1),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(Message::Consume)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heading(level: u8, title: &str) -> MarkdownHeading {
        MarkdownHeading {
            line_index: 0,
            level,
            title: title.to_string(),
            slug: "slug".to_string(),
        }
    }

    #[test]
    fn test_heading_row_line_fits_narrow_inner_widths() {
        for inner_width in 1..=30usize {
            for level in 1..=6u8 {
                let line = heading_row_line(
                    &heading(level, "Very long 日本語 heading title"),
                    Style::default(),
                    Style::default().fg(Color::Cyan),
                    inner_width,
                );
                let width: usize = line
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref().width())
                    .sum();
                assert!(
                    width <= inner_width,
                    "row overflow for width {} level {}: {:?}",
                    inner_width,
                    level,
                    line.spans
                );
            }
        }
        let empty = heading_row_line(&heading(6, "Title"), Style::default(), Style::default(), 0);
        assert!(empty.spans.is_empty());
    }
}
