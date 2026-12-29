use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::collections::HashSet;
use std::path::Path;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownHeading {
    pub line_index: usize,
    pub level: u8,
    pub title: String,
    pub slug: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownLink {
    pub line_index: usize,
    pub col_start: u16,
    pub col_end: u16,
    pub label: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownImageRef {
    pub line_index: usize,
    pub alt: String,
    pub target: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MarkdownDocument {
    pub lines: Vec<Line<'static>>,
    pub headings: Vec<MarkdownHeading>,
    pub links: Vec<MarkdownLink>,
    pub images: Vec<MarkdownImageRef>,
    pub prewrapped: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct MarkdownRenderOptions {
    pub width: u16,
    pub theme_color: Color,
}

pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "md" | "markdown" | "mdown" | "mkd"
            )
        })
        .unwrap_or(false)
}

pub fn render_markdown(content: &str, options: MarkdownRenderOptions) -> MarkdownDocument {
    let parser_options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut renderer = MarkdownRenderer::new(options);
    for event in Parser::new_ext(content, parser_options) {
        renderer.handle_event(event);
    }
    renderer.finish()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InlineKind {
    Strong,
    Emphasis,
    Strikethrough,
}

struct HeadingState {
    level: u8,
    title: String,
    line_index: usize,
}

struct LinkState {
    label: String,
    target: String,
    line_index: usize,
    col_start: u16,
}

struct ImageState {
    alt: String,
    target: String,
}

struct ListState {
    ordered: bool,
    next: u64,
    marker_width: usize,
}

struct CodeState {
    lang: Option<String>,
    content: String,
}

struct TableState {
    rows: Vec<Vec<String>>,
    header_rows: usize,
    current_row: Vec<String>,
    current_cell: String,
    row_open: bool,
    cell_open: bool,
}

impl TableState {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            header_rows: 0,
            current_row: Vec::new(),
            current_cell: String::new(),
            row_open: false,
            cell_open: false,
        }
    }

    fn start_row(&mut self) {
        if self.row_open {
            self.finish_row();
        }
        self.current_row.clear();
        self.row_open = true;
        self.cell_open = false;
    }

    fn start_cell(&mut self) {
        if !self.row_open {
            self.start_row();
        }
        if self.cell_open {
            self.finish_cell();
        }
        self.current_cell.clear();
        self.cell_open = true;
    }

    fn finish_cell(&mut self) {
        if self.cell_open {
            self.current_row.push(self.current_cell.trim().to_string());
            self.current_cell.clear();
            self.cell_open = false;
        }
    }

    fn finish_row(&mut self) {
        self.finish_cell();
        if self.row_open {
            self.rows.push(std::mem::take(&mut self.current_row));
            self.row_open = false;
        }
    }
}

struct MarkdownRenderer {
    width: u16,
    theme_color: Color,
    lines: Vec<Line<'static>>,
    current: Vec<Span<'static>>,
    current_col: u16,
    inline_stack: Vec<InlineKind>,
    heading: Option<HeadingState>,
    link: Option<LinkState>,
    image: Option<ImageState>,
    list_stack: Vec<ListState>,
    blockquote_depth: usize,
    code: Option<CodeState>,
    table: Option<TableState>,
    in_metadata_block: bool,
    suppress_leading_blank: bool,
    item_marker_pending: bool,
    headings: Vec<MarkdownHeading>,
    links: Vec<MarkdownLink>,
    images: Vec<MarkdownImageRef>,
    used_slugs: HashSet<String>,
}

impl MarkdownRenderer {
    fn new(options: MarkdownRenderOptions) -> Self {
        Self {
            width: options.width,
            theme_color: options.theme_color,
            lines: Vec::new(),
            current: Vec::new(),
            current_col: 0,
            inline_stack: Vec::new(),
            heading: None,
            link: None,
            image: None,
            list_stack: Vec::new(),
            blockquote_depth: 0,
            code: None,
            table: None,
            in_metadata_block: false,
            suppress_leading_blank: false,
            item_marker_pending: false,
            headings: Vec::new(),
            links: Vec::new(),
            images: Vec::new(),
            used_slugs: HashSet::new(),
        }
    }

    fn finish(mut self) -> MarkdownDocument {
        if !self.current.is_empty() {
            self.flush_line();
        }
        MarkdownDocument {
            lines: self.lines,
            headings: self.headings,
            links: self.links,
            images: self.images,
            prewrapped: false,
        }
    }

    fn flush_line(&mut self) {
        let spans = std::mem::take(&mut self.current);
        self.current_col = 0;
        self.lines.push(Line::from(spans));
    }

    fn line_is_blank(line: &Line<'static>) -> bool {
        line.spans
            .iter()
            .all(|span| span.content.chars().all(|ch| ch.is_whitespace()))
    }

    fn ensure_blank_line(&mut self) {
        if !self.current.is_empty() {
            self.flush_line();
        }
        if let Some(last) = self.lines.last() {
            if !Self::line_is_blank(last) {
                self.lines.push(Line::default());
            }
        }
    }

    fn ensure_block_blank_line(&mut self) {
        if self.suppress_leading_blank {
            self.suppress_leading_blank = false;
            if !self.current.is_empty() {
                self.flush_line();
            }
            return;
        }
        self.ensure_blank_line();
    }

    fn blockquote_prefix_span(&self) -> Option<Span<'static>> {
        if self.blockquote_depth == 0 {
            return None;
        }
        Some(Span::styled(
            "│ ".repeat(self.blockquote_depth),
            Style::default().fg(self.theme_color),
        ))
    }

    fn code_block_prefix_spans(&self) -> Vec<Span<'static>> {
        let mut spans = Vec::new();
        if let Some(prefix) = self.blockquote_prefix_span() {
            spans.push(prefix);
        }
        if !self.list_stack.is_empty() {
            spans.push(Span::raw("  ".repeat(self.list_stack.len())));
        }
        spans.push(Span::styled("│ ", Style::default().fg(Color::DarkGray)));
        spans
    }

    fn ensure_line_prefix(&mut self) {
        if self.current.is_empty() && self.blockquote_depth > 0 {
            let prefix = "│ ".repeat(self.blockquote_depth);
            let style = Style::default().fg(self.theme_color);
            self.push_span(Span::styled(prefix, style));
        }
    }

    fn push_span(&mut self, span: Span<'static>) {
        let width = span.content.as_ref().width();
        self.current_col = self
            .current_col
            .saturating_add(width.min(u16::MAX as usize) as u16);
        self.current.push(span);
    }

    fn heading_style(level: u8, theme_color: Color) -> Style {
        match level {
            1 => Style::default()
                .fg(theme_color)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            2 => Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            3 => Style::default()
                .fg(Color::LightBlue)
                .add_modifier(Modifier::BOLD),
            4 => Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            5 => Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
            _ => Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::BOLD),
        }
    }

    fn base_style(&self) -> Style {
        if let Some(heading) = &self.heading {
            Self::heading_style(heading.level, self.theme_color)
        } else {
            Style::default()
        }
    }

    fn current_inline_style(&self) -> Style {
        let mut style = self.base_style();
        for kind in &self.inline_stack {
            match kind {
                InlineKind::Strong => style = style.add_modifier(Modifier::BOLD),
                InlineKind::Emphasis => style = style.add_modifier(Modifier::ITALIC),
                InlineKind::Strikethrough => style = style.add_modifier(Modifier::CROSSED_OUT),
            }
        }
        if self.link.is_some() {
            style = style.fg(Color::Cyan).add_modifier(Modifier::UNDERLINED);
        }
        style
    }

    fn inline_code_style(&self) -> Style {
        self.current_inline_style()
            .fg(Color::Rgb(230, 200, 140))
            .bg(Color::Rgb(45, 45, 55))
    }

    fn handle_event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.handle_start(tag),
            Event::End(tag_end) => self.handle_end(tag_end),
            Event::Text(text) => self.handle_text(text.as_ref()),
            Event::Code(code) => self.handle_code(code.as_ref()),
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                self.handle_code(math.as_ref());
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                let text = html.replace('\n', " ");
                self.handle_text(&text);
            }
            Event::FootnoteReference(label) => {
                let text = format!("[^{}]", label);
                self.handle_text(&text);
            }
            Event::SoftBreak => self.handle_soft_break(),
            Event::HardBreak => self.handle_hard_break(),
            Event::Rule => self.handle_rule(),
            Event::TaskListMarker(checked) => self.handle_task_list_marker(checked),
        }
    }

    fn handle_start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                if self.table.is_none() && self.list_stack.is_empty() {
                    self.ensure_block_blank_line();
                }
            }
            Tag::Heading { level, .. } => {
                self.ensure_block_blank_line();
                let line_index = self.lines.len();
                self.heading = Some(HeadingState {
                    level: heading_level_number(level),
                    title: String::new(),
                    line_index,
                });
            }
            Tag::BlockQuote(_) => {
                if self.blockquote_depth == 0 {
                    self.ensure_blank_line();
                }
                self.blockquote_depth += 1;
                self.suppress_leading_blank = true;
            }
            Tag::CodeBlock(kind) => {
                if self.item_marker_pending {
                    if !self.current.is_empty() {
                        self.flush_line();
                    }
                    self.item_marker_pending = false;
                    self.suppress_leading_blank = false;
                } else {
                    self.ensure_block_blank_line();
                }
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split(|ch: char| ch.is_whitespace() || ch == ',')
                        .next()
                        .filter(|token| !token.is_empty())
                        .map(sanitize_text)
                        .filter(|token| !token.is_empty()),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some(CodeState {
                    lang,
                    content: String::new(),
                });
            }
            Tag::List(start) => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                if self.list_stack.is_empty() {
                    self.ensure_block_blank_line();
                }
                self.item_marker_pending = false;
                let ordered = start.is_some();
                let next = start.unwrap_or(1);
                let marker_width = if ordered {
                    next.to_string().len().max(2)
                } else {
                    1
                };
                self.list_stack.push(ListState {
                    ordered,
                    next,
                    marker_width,
                });
            }
            Tag::Item => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                self.ensure_line_prefix();
                let theme = self.theme_color;
                let depth = self.list_stack.len().saturating_sub(1);
                let marker = {
                    let indent = "  ".repeat(depth);
                    if let Some(state) = self.list_stack.last_mut() {
                        if state.ordered {
                            let number = state.next;
                            state.next = state.next.saturating_add(1);
                            format!("{}{:>width$}. ", indent, number, width = state.marker_width)
                        } else {
                            let bullet = match depth % 3 {
                                0 => "• ",
                                1 => "◦ ",
                                _ => "▪ ",
                            };
                            format!("{}{}", indent, bullet)
                        }
                    } else {
                        String::new()
                    }
                };
                let marker_was_empty = marker.is_empty();
                if !marker_was_empty {
                    self.push_span(Span::styled(marker, Style::default().fg(theme)));
                }
                self.item_marker_pending = !marker_was_empty;
            }
            Tag::Table(_) => {
                self.ensure_block_blank_line();
                self.table = Some(TableState::new());
            }
            Tag::TableHead => {
                if let Some(table) = &mut self.table {
                    table.start_row();
                }
            }
            Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.start_row();
                }
            }
            Tag::TableCell => {
                if let Some(table) = &mut self.table {
                    table.start_cell();
                }
            }
            Tag::Emphasis => self.inline_stack.push(InlineKind::Emphasis),
            Tag::Strong => self.inline_stack.push(InlineKind::Strong),
            Tag::Strikethrough => self.inline_stack.push(InlineKind::Strikethrough),
            Tag::Link { dest_url, .. } => {
                if self.table.is_none() {
                    self.ensure_line_prefix();
                    self.link = Some(LinkState {
                        label: String::new(),
                        target: sanitize_text(dest_url.as_ref()),
                        line_index: self.lines.len(),
                        col_start: self.current_col,
                    });
                }
            }
            Tag::Image { dest_url, .. } => {
                if self.table.is_none() {
                    self.image = Some(ImageState {
                        alt: String::new(),
                        target: sanitize_text(dest_url.as_ref()),
                    });
                }
            }
            Tag::MetadataBlock(_) => {
                self.in_metadata_block = true;
            }
            Tag::HtmlBlock => {
                self.ensure_block_blank_line();
            }
            Tag::FootnoteDefinition(_) => {
                self.ensure_block_blank_line();
            }
            _ => {}
        }
    }

    fn handle_end(&mut self, tag_end: TagEnd) {
        match tag_end {
            TagEnd::Paragraph => {
                if self.table.is_none() && !self.current.is_empty() {
                    self.flush_line();
                }
            }
            TagEnd::Heading(_) => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                if let Some(heading) = self.heading.take() {
                    if self.lines.len() == heading.line_index {
                        self.lines.push(Line::default());
                    }
                    let title = sanitize_text(&heading.title).trim().to_string();
                    let slug = self.unique_slug(&title);
                    let level = heading.level;
                    self.headings.push(MarkdownHeading {
                        line_index: heading.line_index,
                        level,
                        title,
                        slug,
                    });
                    if level == 1 {
                        let rule_width = (self.width as usize).clamp(3, 80);
                        let style = Style::default().fg(self.theme_color);
                        self.lines
                            .push(Line::from(Span::styled("─".repeat(rule_width), style)));
                    }
                }
            }
            TagEnd::BlockQuote(_) => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
                self.suppress_leading_blank = false;
            }
            TagEnd::CodeBlock => {
                if let Some(code) = self.code.take() {
                    self.render_code_block(code);
                }
            }
            TagEnd::List(_) => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                self.list_stack.pop();
                self.item_marker_pending = false;
            }
            TagEnd::Item => {
                if !self.current.is_empty() {
                    self.flush_line();
                }
                self.item_marker_pending = false;
            }
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.finish_row();
                    table.header_rows = table.rows.len();
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.finish_row();
                }
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    table.finish_cell();
                }
            }
            TagEnd::Table => {
                if let Some(mut table) = self.table.take() {
                    table.finish_row();
                    self.render_table(table);
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.inline_stack.pop();
            }
            TagEnd::Link => {
                if let Some(link) = self.link.take() {
                    let col_end = self.current_col;
                    if !link.target.is_empty() && link.target != link.label {
                        let suffix = format!(" ({})", link.target);
                        let style = Style::default()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::DIM);
                        self.ensure_line_prefix();
                        self.push_span(Span::styled(suffix, style));
                    }
                    self.links.push(MarkdownLink {
                        line_index: link.line_index,
                        col_start: link.col_start,
                        col_end,
                        label: link.label,
                        target: link.target,
                    });
                }
            }
            TagEnd::Image => {
                if let Some(image) = self.image.take() {
                    let alt = image.alt.trim().to_string();
                    let target = image.target.trim().to_string();
                    let placeholder = if alt.is_empty() {
                        format!("[Image: {}]", target)
                    } else {
                        format!("[Image: {}]", alt)
                    };
                    self.ensure_line_prefix();
                    let line_index = self.lines.len();
                    let style = Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::ITALIC);
                    if let Some(link) = &mut self.link {
                        link.label.push_str(&placeholder);
                    }
                    self.push_span(Span::styled(placeholder, style));
                    self.item_marker_pending = false;
                    self.images.push(MarkdownImageRef {
                        line_index,
                        alt,
                        target,
                    });
                }
            }
            TagEnd::MetadataBlock(_) => {
                self.in_metadata_block = false;
            }
            TagEnd::HtmlBlock if !self.current.is_empty() => self.flush_line(),
            _ => {}
        }
    }

    fn handle_text(&mut self, text: &str) {
        if self.in_metadata_block {
            return;
        }
        if let Some(code) = &mut self.code {
            code.content.push_str(text);
            return;
        }
        if let Some(table) = &mut self.table {
            table.current_cell.push_str(&sanitize_text(text));
            return;
        }
        let sanitized = sanitize_text(text);
        if sanitized.is_empty() {
            return;
        }
        if let Some(image) = &mut self.image {
            image.alt.push_str(&sanitized);
            return;
        }
        if let Some(link) = &mut self.link {
            link.label.push_str(&sanitized);
        }
        if let Some(heading) = &mut self.heading {
            heading.title.push_str(&sanitized);
        }
        let style = self.current_inline_style();
        self.ensure_line_prefix();
        self.push_span(Span::styled(sanitized, style));
        self.item_marker_pending = false;
    }

    fn handle_code(&mut self, code_text: &str) {
        if self.in_metadata_block {
            return;
        }
        if let Some(code) = &mut self.code {
            code.content.push_str(code_text);
            return;
        }
        if let Some(table) = &mut self.table {
            table.current_cell.push_str(&sanitize_text(code_text));
            return;
        }
        let sanitized = sanitize_text(code_text);
        if sanitized.is_empty() {
            return;
        }
        if let Some(image) = &mut self.image {
            image.alt.push_str(&sanitized);
            return;
        }
        if let Some(link) = &mut self.link {
            link.label.push_str(&sanitized);
        }
        if let Some(heading) = &mut self.heading {
            heading.title.push_str(&sanitized);
        }
        let style = self.inline_code_style();
        self.ensure_line_prefix();
        self.push_span(Span::styled(sanitized, style));
        self.item_marker_pending = false;
    }

    fn handle_soft_break(&mut self) {
        if let Some(code) = &mut self.code {
            code.content.push('\n');
            return;
        }
        if let Some(table) = &mut self.table {
            table.current_cell.push(' ');
            return;
        }
        if let Some(image) = &mut self.image {
            image.alt.push(' ');
            return;
        }
        if let Some(link) = &mut self.link {
            link.label.push(' ');
        }
        if let Some(heading) = &mut self.heading {
            heading.title.push(' ');
        }
        if !self.current.is_empty() {
            let style = self.current_inline_style();
            self.push_span(Span::styled(" ", style));
        }
    }

    fn handle_hard_break(&mut self) {
        if let Some(code) = &mut self.code {
            code.content.push('\n');
            return;
        }
        if let Some(table) = &mut self.table {
            table.current_cell.push(' ');
            return;
        }
        if let Some(image) = &mut self.image {
            image.alt.push(' ');
            return;
        }
        if self.link.is_some() {
            if let Some(link) = &mut self.link {
                link.label.push(' ');
            }
            if let Some(heading) = &mut self.heading {
                heading.title.push(' ');
            }
            if !self.current.is_empty() {
                let style = self.current_inline_style();
                self.push_span(Span::styled(" ", style));
            }
            return;
        }
        if let Some(heading) = &mut self.heading {
            heading.title.push(' ');
        }
        if !self.current.is_empty() {
            self.flush_line();
        }
        self.item_marker_pending = false;
    }

    fn handle_rule(&mut self) {
        self.ensure_block_blank_line();
        let rule_width = (self.width as usize).clamp(3, 80);
        let style = Style::default().fg(Color::DarkGray);
        let mut spans = Vec::new();
        if let Some(prefix) = self.blockquote_prefix_span() {
            spans.push(prefix);
        }
        spans.push(Span::styled("─".repeat(rule_width), style));
        self.lines.push(Line::from(spans));
        self.item_marker_pending = false;
    }

    fn handle_task_list_marker(&mut self, checked: bool) {
        if self.table.is_some() || self.code.is_some() || self.in_metadata_block {
            return;
        }
        let (marker, style) = if checked {
            ("☑ ", Style::default().fg(Color::Green))
        } else {
            ("☐ ", Style::default().fg(Color::Gray))
        };
        self.ensure_line_prefix();
        self.push_span(Span::styled(marker, style));
        self.item_marker_pending = false;
    }

    fn render_code_block(&mut self, code: CodeState) {
        if let Some(lang) = code.lang.as_deref().filter(|lang| !lang.is_empty()) {
            let mut spans = self.code_block_prefix_spans();
            let style = Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD);
            spans.push(Span::styled(sanitize_text(lang), style));
            self.lines.push(Line::from(spans));
        }
        let content = sanitize_code(&code.content);
        let highlighted = crate::tui::preview_service::highlight_with_default_sets_syntax(
            Path::new("snippet"),
            &content,
            code.lang.as_deref(),
        );
        if highlighted.is_empty() {
            self.lines.push(Line::from(self.code_block_prefix_spans()));
            return;
        }
        for line in highlighted {
            let mut spans = self.code_block_prefix_spans();
            spans.extend(line.spans);
            self.lines.push(Line::from(spans));
        }
    }

    fn render_table(&mut self, table: TableState) {
        let mut rows = table.rows;
        if rows.is_empty() {
            return;
        }
        let cols = rows.iter().map(|row| row.len()).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        for row in &mut rows {
            row.resize(cols, String::new());
        }
        let mut widths = vec![0usize; cols];
        for row in &rows {
            for (idx, cell) in row.iter().enumerate() {
                widths[idx] = widths[idx].max(cell.width());
            }
        }
        for width in &mut widths {
            *width = (*width).max(1);
        }
        let header_rows = table.header_rows.max(1).min(rows.len());
        let header_style = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let separator_style = Style::default().fg(Color::DarkGray);
        for (row_idx, row) in rows.iter().enumerate() {
            let is_header = row_idx < header_rows;
            let mut spans = Vec::new();
            if let Some(prefix) = self.blockquote_prefix_span() {
                spans.push(prefix);
            }
            for (idx, cell) in row.iter().enumerate() {
                let pad = widths[idx].saturating_sub(cell.width());
                let padded = format!("{}{}", cell, " ".repeat(pad));
                let style = if is_header {
                    header_style
                } else {
                    Style::default()
                };
                spans.push(Span::styled(padded, style));
                if idx + 1 < cols {
                    let sep_style = if is_header {
                        header_style
                    } else {
                        separator_style
                    };
                    spans.push(Span::styled(" | ", sep_style));
                }
            }
            self.lines.push(Line::from(spans));
            if row_idx + 1 == header_rows {
                let mut sep_spans = Vec::new();
                if let Some(prefix) = self.blockquote_prefix_span() {
                    sep_spans.push(prefix);
                }
                for (idx, width) in widths.iter().enumerate() {
                    sep_spans.push(Span::styled("─".repeat((*width).max(1)), separator_style));
                    if idx + 1 < cols {
                        sep_spans.push(Span::styled("─┼─", separator_style));
                    }
                }
                self.lines.push(Line::from(sep_spans));
            }
        }
    }

    fn unique_slug(&mut self, title: &str) -> String {
        let base = slugify(title);
        if self.used_slugs.insert(base.clone()) {
            return base;
        }
        let mut suffix = 1usize;
        loop {
            let candidate = format!("{}-{}", base, suffix);
            if self.used_slugs.insert(candidate.clone()) {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }
}

fn heading_level_number(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn slugify(title: &str) -> String {
    let mut out = String::new();
    for ch in title.trim().chars() {
        if ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                if lower.is_alphanumeric() || lower == '-' || lower == '_' {
                    out.push(lower);
                }
            }
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    out
}

fn sanitize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\t' => out.push_str("    "),
            ch if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') => {}
            ch => out.push(ch),
        }
    }
    out
}

fn sanitize_code(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\t' => out.push_str("    "),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => out.push('\n'),
            ch if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') => {}
            ch => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(content: &str) -> MarkdownDocument {
        render_markdown(
            content,
            MarkdownRenderOptions {
                width: 40,
                theme_color: Color::Yellow,
            },
        )
    }

    fn line_text(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    fn all_text(doc: &MarkdownDocument) -> String {
        doc.lines
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_is_markdown_path_case_insensitive() {
        assert!(is_markdown_path(Path::new("README.md")));
        assert!(is_markdown_path(Path::new("notes.MARKDOWN")));
        assert!(is_markdown_path(Path::new("doc.mdown")));
        assert!(is_markdown_path(Path::new("guide.Mkd")));
        assert!(!is_markdown_path(Path::new("main.rs")));
        assert!(!is_markdown_path(Path::new("md")));
        assert!(!is_markdown_path(Path::new("file.md.txt")));
    }

    #[test]
    fn test_headings_and_slugs() {
        let doc = render("# Hello, World!\n\n## Hello, World!\n\n### Hello, World!\n");
        assert_eq!(doc.headings.len(), 3);
        assert_eq!(doc.headings[0].level, 1);
        assert_eq!(doc.headings[0].title, "Hello, World!");
        assert_eq!(doc.headings[0].slug, "hello-world");
        assert_eq!(doc.headings[1].level, 2);
        assert_eq!(doc.headings[1].slug, "hello-world-1");
        assert_eq!(doc.headings[2].level, 3);
        assert_eq!(doc.headings[2].slug, "hello-world-2");

        let h1_line = &doc.lines[doc.headings[0].line_index];
        let span = &h1_line.spans[0];
        assert!(span.style.add_modifier.contains(Modifier::BOLD));
        assert!(span.style.fg == Some(Color::Yellow));
        assert!(span.style.add_modifier.contains(Modifier::UNDERLINED));
        // H1 has an accent rule underneath.
        assert!(line_text(&doc.lines[doc.headings[0].line_index + 1]).starts_with("────"));

        let h2_line = &doc.lines[doc.headings[1].line_index];
        assert!(h2_line.spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(h2_line.spans[0].style.fg, Some(Color::Cyan));
    }

    #[test]
    fn test_nested_emphasis_and_inline_code() {
        let doc = render("***bold italic*** and `code` ~~gone~~");
        let spans: Vec<&Span<'static>> = doc.lines[0].spans.iter().collect();
        let bold_italic = spans
            .iter()
            .find(|span| span.content.contains("bold italic"))
            .expect("bold italic span");
        assert!(bold_italic
            .style
            .add_modifier
            .contains(Modifier::BOLD | Modifier::ITALIC));
        let code = spans
            .iter()
            .find(|span| span.content == "code")
            .expect("inline code span");
        assert_eq!(code.style.bg, Some(Color::Rgb(45, 45, 55)));
        assert_ne!(code.style.fg, Some(Color::Yellow));
        let strike = spans
            .iter()
            .find(|span| span.content == "gone")
            .expect("strike span");
        assert!(strike.style.add_modifier.contains(Modifier::CROSSED_OUT));
    }

    #[test]
    fn test_fenced_code_block_uses_syntax_highlighting() {
        let doc = render("```rust\nfn main() { let x = 1; }\n```\n");
        let text = all_text(&doc);
        assert!(text.contains("rust"));
        assert!(text.contains("fn main()"));
        let code_line = doc
            .lines
            .iter()
            .find(|line| line_text(line).contains("fn main()"))
            .expect("code line");
        assert!(code_line.spans[0].content.starts_with("│ "));
        assert!(code_line
            .spans
            .iter()
            .skip(1)
            .any(|span| span.style.fg.is_some()));
    }

    #[test]
    fn test_nested_lists_and_task_lists() {
        let doc = render("- one\n  - nested\n- [x] done\n- [ ] todo\n");
        let text = all_text(&doc);
        assert!(text.contains("• one"));
        assert!(text.contains("  ◦ nested"));
        assert!(text.contains("☑ done"));
        assert!(text.contains("☐ todo"));

        let checked = doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content == "☑ ")
            .expect("checked marker");
        assert_eq!(checked.style.fg, Some(Color::Green));
        let unchecked = doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content == "☐ ")
            .expect("unchecked marker");
        assert_eq!(unchecked.style.fg, Some(Color::Gray));

        let ordered = render("1. first\n2. second\n");
        let text = all_text(&ordered);
        assert!(text.contains(" 1. first"));
        assert!(text.contains(" 2. second"));
    }

    #[test]
    fn test_blockquotes_nested_and_horizontal_rule() {
        let doc = render("> outer\n>\n> > inner\n\n---\n");
        let text = all_text(&doc);
        assert!(text.contains("│ outer"));
        assert!(text.contains("│ │ inner"));
        let rule_line = doc
            .lines
            .iter()
            .find(|line| {
                let text = line_text(line);
                !text.is_empty() && text.chars().all(|ch| ch == '─')
            })
            .expect("rule line");
        assert_eq!(line_text(rule_line).chars().count(), 40);
    }

    #[test]
    fn test_links_and_images_metadata() {
        let doc =
            render("[Rust](https://rust-lang.org) and [same](same) and ![Logo](logo.png) ![x]()\n");
        assert_eq!(doc.links.len(), 2);
        let rust = &doc.links[0];
        assert_eq!(rust.label, "Rust");
        assert_eq!(rust.target, "https://rust-lang.org");
        assert_eq!(rust.line_index, 0);
        assert_eq!(rust.col_start, 0);
        assert_eq!(rust.col_end, 4);
        let same = &doc.links[1];
        assert_eq!(same.target, "same");
        let text = line_text(&doc.lines[0]);
        assert!(text.contains("Rust (https://rust-lang.org)"));
        assert!(text.contains("same"));
        assert!(!text.contains("same (same)"));

        assert_eq!(doc.images.len(), 2);
        assert_eq!(doc.images[0].alt, "Logo");
        assert_eq!(doc.images[0].target, "logo.png");
        assert_eq!(doc.images[0].line_index, 0);
        assert!(text.contains("[Image: Logo]"));
        assert_eq!(doc.images[1].alt, "x");
    }

    #[test]
    fn test_image_with_empty_alt_uses_target() {
        let doc = render("![](path/to/image.png)\n");
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[0].alt, "");
        assert_eq!(doc.images[0].target, "path/to/image.png");
        assert!(all_text(&doc).contains("[Image: path/to/image.png]"));
    }

    #[test]
    fn test_control_characters_are_sanitized_and_tabs_expanded() {
        let doc = render("a\tb\x1b[31mred\x07\u{0008}end\n\n```\ncode\t\x1b[2J\n```\n");
        let text = all_text(&doc);
        assert!(text.contains("a    b[31mredend"));
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\x07'));
        assert!(!text.contains('\u{0008}'));
        assert!(text.contains("code    [2J"));
    }

    #[test]
    fn test_table_fallback() {
        let doc = render("| Name | Value |\n| --- | --- |\n| a | 1 |\n| 長い名前 | 2 |\n");
        let text = all_text(&doc);
        assert!(text.contains("Name"));
        assert!(text.contains(" | "));
        assert!(text.contains("─┼─"));
        assert!(text.contains("長い名前"));
        let header_line = doc
            .lines
            .iter()
            .find(|line| line_text(line).contains("Name"))
            .unwrap();
        assert!(header_line
            .spans
            .iter()
            .any(|span| span.style.add_modifier.contains(Modifier::BOLD)));
    }

    #[test]
    fn test_cjk_and_empty_and_malformed_input() {
        let doc = render("# 日本語 見出し\n\n本文です。**強調**と`コード`。\n");
        assert_eq!(doc.headings[0].title, "日本語 見出し");
        assert_eq!(doc.headings[0].slug, "日本語-見出し");
        assert!(all_text(&doc).contains("本文です。強調とコード。"));

        let empty = render("");
        assert!(empty.lines.is_empty());
        assert!(empty.headings.is_empty());

        let malformed = render("```rust\nfn broken( {\n\n[unclosed](\n> > > \n");
        let _ = all_text(&malformed);
    }

    #[test]
    fn test_yaml_metadata_block_is_not_rendered() {
        let doc = render("---\ntitle: Secret\n---\n\n# Visible\n");
        let text = all_text(&doc);
        assert!(!text.contains("title: Secret"));
        assert!(text.contains("Visible"));
        assert_eq!(doc.headings[0].title, "Visible");
    }

    fn assert_clean_text(text: &str) {
        assert!(
            !text
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')),
            "control character remained in {:?}",
            text
        );
    }

    fn assert_document_sanitized(doc: &MarkdownDocument) {
        for line in &doc.lines {
            for span in &line.spans {
                assert_clean_text(span.content.as_ref());
            }
        }
        for heading in &doc.headings {
            assert_clean_text(&heading.title);
            assert_clean_text(&heading.slug);
        }
        for link in &doc.links {
            assert_clean_text(&link.label);
            assert_clean_text(&link.target);
        }
        for image in &doc.images {
            assert_clean_text(&image.alt);
            assert_clean_text(&image.target);
        }
    }

    #[test]
    fn test_no_spurious_blank_lines_and_empty_heading() {
        let doc = render("# H1\n\nPara\n\n```rust\nfn x(){}\n```\n\n---\n");
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "H1");
        assert_eq!(doc.headings[0].line_index, 0);
        assert!(texts[1].starts_with("────"));
        assert_eq!(
            texts.iter().filter(|text| text.trim().is_empty()).count(),
            3
        );
        for pair in texts.windows(2) {
            assert!(
                !(pair[0].trim().is_empty() && pair[1].trim().is_empty()),
                "consecutive blank lines in {:?}",
                texts
            );
        }
        assert!(texts.iter().any(|text| text == "Para"));
        assert!(texts.iter().any(|text| text == "│ rust"));
        assert!(texts.iter().any(|text| text == "│ fn x(){}"));

        let code_first = render("```\ncode\n```\n");
        assert!(line_text(&code_first.lines[0]).starts_with("│ code"));
        let table_first = render("| A | B |\n| --- | --- |\n| 1 | 2 |\n");
        assert!(line_text(&table_first.lines[0]).contains("A"));
        assert!(!line_text(&table_first.lines[0]).trim().is_empty());
        let rule_first = render("***\n");
        assert!(line_text(&rule_first.lines[0]).chars().all(|ch| ch == '─'));

        let empty_heading = render("#\n\nText\n");
        assert_eq!(empty_heading.headings.len(), 1);
        let idx = empty_heading.headings[0].line_index;
        assert_eq!(empty_heading.headings[0].title, "");
        assert!(idx + 1 < empty_heading.lines.len());
        assert!(line_text(&empty_heading.lines[idx]).trim().is_empty());
        assert!(line_text(&empty_heading.lines[idx + 1]).starts_with("────"));
    }

    #[test]
    fn test_code_blocks_in_blockquotes_and_lists() {
        let quoted = render("> ```rust\n> fn q() {}\n> ```\n");
        let header = quoted
            .lines
            .iter()
            .find(|line| line_text(line).contains("rust"))
            .expect("quoted header");
        assert_eq!(line_text(header), "│ │ rust");
        assert_eq!(header.spans[0].content.as_ref(), "│ ");
        assert_eq!(header.spans[0].style.fg, Some(Color::Yellow));
        assert_eq!(header.spans[1].content.as_ref(), "│ ");
        let code_line = quoted
            .lines
            .iter()
            .find(|line| line_text(line).contains("fn q()"))
            .expect("quoted code");
        assert_eq!(line_text(code_line), "│ │ fn q() {}");
        assert_eq!(code_line.spans[0].content.as_ref(), "│ ");
        assert_eq!(code_line.spans[1].content.as_ref(), "│ ");
        assert!(code_line
            .spans
            .iter()
            .skip(2)
            .any(|span| span.style.fg.is_some()));

        let listed = render("- item\n\n  ```rust\n  fn l() {}\n  ```\n");
        let list_header = listed
            .lines
            .iter()
            .find(|line| line_text(line).contains("rust"))
            .expect("list header");
        assert_eq!(line_text(list_header), "  │ rust");
        let list_code = listed
            .lines
            .iter()
            .find(|line| line_text(line).contains("fn l()"))
            .expect("list code");
        assert_eq!(line_text(list_code), "  │ fn l() {}");
        assert_eq!(list_code.spans[0].content.as_ref(), "  ");
        assert_eq!(list_code.spans[1].content.as_ref(), "│ ");
        assert!(list_code
            .spans
            .iter()
            .skip(2)
            .any(|span| span.style.fg.is_some()));

        let first_block = render("- ```rust\n  fn first() {}\n  ```\n");
        let first_texts: Vec<String> = first_block.lines.iter().map(line_text).collect();
        let marker_idx = first_texts
            .iter()
            .position(|text| text.contains('•'))
            .expect("list marker");
        let header_idx = first_texts
            .iter()
            .position(|text| text.contains("rust"))
            .expect("code header");
        assert_eq!(
            header_idx,
            marker_idx + 1,
            "unexpected lines: {:?}",
            first_texts
        );
        assert_eq!(first_texts[header_idx], "  │ rust");
        assert!(first_texts.iter().any(|text| text == "  │ fn first() {}"));
    }

    #[test]
    fn test_nested_lists_mixed_ordered_and_task_lists() {
        let ordered_in_unordered = render("1. one\n   - nested\n2. two\n");
        let text = all_text(&ordered_in_unordered);
        assert!(text.contains(" 1. one"), "{}", text);
        assert!(text.contains("  ◦ nested"), "{}", text);
        assert!(text.contains(" 2. two"), "{}", text);

        let unordered_in_ordered = render("- item\n\n  5. five\n  6. six\n");
        let text = all_text(&unordered_in_ordered);
        assert!(text.contains("• item"), "{}", text);
        assert!(text.contains("   5. five"), "{}", text);
        assert!(text.contains("   6. six"), "{}", text);

        let nested_ordered = render("3. three\n   1. inner\n   2. inner2\n");
        let text = all_text(&nested_ordered);
        assert!(text.contains(" 3. three"), "{}", text);
        assert!(text.contains("   1. inner"), "{}", text);
        assert!(text.contains("   2. inner2"), "{}", text);

        let task_nested = render("- [ ] parent\n  - [x] child\n");
        let text = all_text(&task_nested);
        assert!(text.contains("• ☐ parent"), "{}", text);
        assert!(text.contains("  ◦ ☑ child"), "{}", text);
    }

    #[test]
    fn test_blockquote_spacing_lists_tables_and_rules() {
        let nested = render("> outer\n> > inner\n");
        let texts: Vec<String> = nested.lines.iter().map(line_text).collect();
        assert_eq!(texts, vec!["│ outer".to_string(), "│ │ inner".to_string()]);

        let separate = render("> first\n>\n> second\n");
        let texts: Vec<String> = separate.lines.iter().map(line_text).collect();
        assert!(texts.iter().any(|text| text == "│ first"));
        assert!(texts.iter().any(|text| text == "│ second"));
        assert!(texts.iter().any(|text| text.trim().is_empty()));

        let quoted_list = render("> - one\n> - two\n");
        let text = all_text(&quoted_list);
        assert!(text.contains("│ • one"), "{}", text);
        assert!(text.contains("│ • two"), "{}", text);
        let quoted_ordered = render("> 1. one\n> 2. two\n");
        let text = all_text(&quoted_ordered);
        assert!(text.contains("│  1. one"), "{}", text);
        assert!(text.contains("│  2. two"), "{}", text);

        let quoted_table = render("> | A | B |\n> | --- | --- |\n> | 1 | 2 |\n>\n> ---\n");
        let texts: Vec<String> = quoted_table.lines.iter().map(line_text).collect();
        let header = texts.iter().find(|text| text.contains('A')).unwrap();
        assert!(header.starts_with("│ "), "{}", header);
        let separator = texts.iter().find(|text| text.contains('┼')).unwrap();
        assert!(separator.starts_with("│ "), "{}", separator);
        let rule = texts
            .iter()
            .find(|text| text.contains('─') && !text.contains('┼'))
            .unwrap();
        assert!(rule.starts_with("│ ─"), "{}", rule);
    }

    #[test]
    fn test_link_columns_use_display_width_and_inline_labels() {
        let doc = render("[日本語](url)\n");
        let link = &doc.links[0];
        assert_eq!(link.col_start, 0);
        assert_eq!(link.col_end, 6);
        assert_eq!(link.label, "日本語");
        assert_eq!(link.target, "url");

        let doc = render("日本語 [**bold** `code`](https://x) tail\n");
        let link = &doc.links[0];
        assert_eq!(link.col_start, 7);
        assert_eq!(link.col_end, 16);
        assert_eq!(link.label, "bold code");
        assert_eq!(link.target, "https://x");
        assert_eq!(
            line_text(&doc.lines[0]),
            "日本語 bold code (https://x) tail"
        );

        let doc = render("[a](u) x [bb](v)\n");
        assert_eq!(doc.links.len(), 2);
        assert_eq!((doc.links[0].col_start, doc.links[0].col_end), (0, 1));
        assert_eq!((doc.links[1].col_start, doc.links[1].col_end), (8, 10));

        let doc = render("[foo  \nbar](u)\n");
        let link = &doc.links[0];
        assert_eq!(link.label, "foo bar");
        assert_eq!(link.line_index, 0);
        assert_eq!(link.col_start, 0);
        assert_eq!(link.col_end, 7);
        assert_eq!(line_text(&doc.lines[0]), "foo bar (u)");

        let doc = render("[![alt](img)](url)\n");
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.links.len(), 1);
        assert_eq!(doc.links[0].label, "[Image: alt]");
        assert_eq!(line_text(&doc.lines[0]), "[Image: alt] (url)");
    }

    #[test]
    fn test_image_alt_extraction_does_not_leak_into_text() {
        let doc = render("![alt *em* `code`](img) tail\n");
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[0].alt, "alt em code");
        let text = all_text(&doc);
        assert_eq!(text.matches("[Image:").count(), 1);
        assert_eq!(text.matches("alt").count(), 1);
        assert_eq!(text.matches("em").count(), 1);
        assert_eq!(text.matches("code").count(), 1);
        assert!(text.contains("[Image: alt em code] tail"));

        let soft = render("![line one\nline two](img) tail\n");
        assert_eq!(soft.images[0].alt, "line one line two");
        assert_eq!(all_text(&soft).matches("line one").count(), 1);

        let hard = render("![hard  \nbreak](img) tail\n");
        assert_eq!(hard.images[0].alt, "hard break");
        assert_eq!(all_text(&hard).matches("[Image: hard break]").count(), 1);

        let nested = render("![**bold** `code`](img) tail\n");
        assert_eq!(nested.images[0].alt, "bold code");
        let text = all_text(&nested);
        assert_eq!(text.matches("bold").count(), 1);
        assert_eq!(text.matches("code").count(), 1);
    }

    #[test]
    fn test_sanitization_across_all_rendered_elements() {
        let content = concat!(
            "# Head\x1b[31mTitle\n\n",
            "Text\x1b[0m\ttab\n\n",
            "Inline <b>\x1b[33mbold</b>\n\n",
            "`code\x1b[2J`\n\n",
            "```rust\x1b[31m\n",
            "fn main() {\x1b[0m\t// tab\r\n",
            "}\n",
            "```\n\n",
            "[label](https://example.com/path) ![alt](img.png)\n\n",
            "| A\x1b[5m | B |\n| --- | --- |\n| c\x1b[6m | d\tx |\n\n",
            "<div>\x1b[7mhtml</div>\n\n",
            "tail\x1b[8m\n",
        );
        let doc = render(content);
        assert_document_sanitized(&doc);
        let text = all_text(&doc);
        assert!(text.contains("Head[31mTitle"), "{}", text);
        assert!(text.contains("Text[0m    tab"), "{}", text);
        assert!(text.contains("[33mbold"), "{}", text);
        assert!(text.contains("code[2J"), "{}", text);
        assert!(text.contains("rust[31m"), "{}", text);
        assert!(text.contains("fn main() {[0m    // tab"), "{}", text);
        assert!(
            text.contains("label (https://example.com/path)"),
            "{}",
            text
        );
        assert!(text.contains("[Image: alt]"), "{}", text);
        assert!(text.contains("A[5m"), "{}", text);
        assert!(text.contains("c[6m"), "{}", text);
        assert!(text.contains("d    x"), "{}", text);
        assert!(text.contains("[7mhtml"), "{}", text);
        assert!(text.contains("tail[8m"), "{}", text);
        assert!(!text.contains('\r'));

        assert_eq!(doc.headings[0].title, "Head[31mTitle");
        assert_eq!(doc.headings[0].slug, "head31mtitle");
        assert_eq!(doc.links[0].label, "label");
        assert_eq!(doc.links[0].target, "https://example.com/path");
        assert_eq!(doc.images[0].alt, "alt");
        assert_eq!(doc.images[0].target, "img.png");

        let mut renderer = MarkdownRenderer::new(MarkdownRenderOptions {
            width: 40,
            theme_color: Color::Yellow,
        });
        renderer.handle_event(Event::FootnoteReference(pulldown_cmark::CowStr::from(
            "f\x1b[31m",
        )));
        renderer.handle_event(Event::InlineHtml(pulldown_cmark::CowStr::from(
            "<i>\x1b[32m",
        )));
        renderer.handle_event(Event::Start(Tag::Link {
            link_type: pulldown_cmark::LinkType::Inline,
            dest_url: pulldown_cmark::CowStr::from("https://x/\x1b[2J"),
            title: pulldown_cmark::CowStr::from(""),
            id: pulldown_cmark::CowStr::from(""),
        }));
        renderer.handle_event(Event::Text(pulldown_cmark::CowStr::from("lab\x1b[1m")));
        renderer.handle_event(Event::End(TagEnd::Link));
        renderer.handle_event(Event::Start(Tag::Image {
            link_type: pulldown_cmark::LinkType::Inline,
            dest_url: pulldown_cmark::CowStr::from("img\x1b[4m.png"),
            title: pulldown_cmark::CowStr::from(""),
            id: pulldown_cmark::CowStr::from(""),
        }));
        renderer.handle_event(Event::Text(pulldown_cmark::CowStr::from("alt\x1b[3m")));
        renderer.handle_event(Event::End(TagEnd::Image));
        let direct = renderer.finish();
        assert_document_sanitized(&direct);
        assert_eq!(
            line_text(&direct.lines[0]),
            "[^f[31m]<i>[32mlab[1m (https://x/[2J)[Image: alt[3m]"
        );
        assert_eq!(direct.links[0].label, "lab[1m");
        assert_eq!(direct.links[0].target, "https://x/[2J");
        assert_eq!(direct.images[0].alt, "alt[3m");
        assert_eq!(direct.images[0].target, "img[4m.png");

        let empty_lang = render("```\x1b\nplain\n```\n");
        let texts: Vec<String> = empty_lang.lines.iter().map(line_text).collect();
        assert_eq!(texts, vec!["│ plain".to_string()]);
    }

    #[test]
    fn test_slugify_unicode_duplicates_and_punctuation() {
        let doc = render("# 日本語\n\n# 日本語\n\n# foo\n\n# foo-1\n\n# foo\n");
        let slugs: Vec<&str> = doc.headings.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(slugs, vec!["日本語", "日本語-1", "foo", "foo-1", "foo-2"]);

        let doc = render("# Hello, World!  Again\n\n# A.B/C_D-E\n\n# İstanbul\n");
        assert_eq!(doc.headings[0].slug, "hello-world--again");
        assert_eq!(doc.headings[1].slug, "abc_d-e");
        assert_eq!(doc.headings[2].slug, "istanbul");
    }

    #[test]
    fn test_code_block_unknown_and_empty_language() {
        let doc = render("```notalang\nhello world\n```\n");
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        assert_eq!(
            texts,
            vec!["│ notalang".to_string(), "│ hello world".to_string()]
        );

        let doc = render("```\nplain text\n```\n");
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        assert_eq!(texts, vec!["│ plain text".to_string()]);

        let doc = render("    indented code\n");
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        assert_eq!(texts, vec!["│ indented code".to_string()]);
    }

    #[test]
    fn test_table_empty_column_alignment_and_cell_sanitization() {
        let doc = render("| A |  |\n| --- | --- |\n| 1\x1b[31m |  |\n");
        let text = all_text(&doc);
        assert!(!text.contains('\x1b'));
        assert!(text.contains("1[31m"), "{}", text);
        let widths: Vec<usize> = doc
            .lines
            .iter()
            .filter(|line| !line_text(line).trim().is_empty())
            .map(|line| line_text(line).width())
            .collect();
        assert!(widths.len() >= 3);
        assert!(
            widths.windows(2).all(|pair| pair[0] == pair[1]),
            "misaligned table widths: {:?}",
            widths
        );

        let cjk = render("| Name | Value |\n| --- | --- |\n| a | 1 |\n| 長い名前 | 2 |\n");
        let widths: Vec<usize> = cjk
            .lines
            .iter()
            .filter(|line| !line_text(line).trim().is_empty())
            .map(|line| line_text(line).width())
            .collect();
        assert!(widths.len() >= 4);
        assert!(
            widths.windows(2).all(|pair| pair[0] == pair[1]),
            "misaligned CJK table widths: {:?}",
            widths
        );
    }
}
