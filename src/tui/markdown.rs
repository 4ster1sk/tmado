use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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
    logical_seq: Option<u64>,
    col_start: u16,
    fallback_line: usize,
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

struct MetadataState {
    content: String,
}

struct TableState {
    alignments: Vec<Alignment>,
    rows: Vec<Vec<Vec<Span<'static>>>>,
    header_rows: usize,
    current_row: Vec<Vec<Span<'static>>>,
    current_cell: Vec<Span<'static>>,
    row_open: bool,
    cell_open: bool,
}

impl TableState {
    fn new(alignments: Vec<Alignment>) -> Self {
        Self {
            alignments,
            rows: Vec::new(),
            header_rows: 0,
            current_row: Vec::new(),
            current_cell: Vec::new(),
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
            let cell = trim_cell_spans(std::mem::take(&mut self.current_cell));
            self.current_row.push(cell);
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

struct PendingLink {
    logical_seq: u64,
    col_start: u16,
    col_end: u16,
    label: String,
    target: String,
    fallback_line: usize,
}

struct PendingImage {
    logical_seq: u64,
    col_start: u16,
    alt: String,
    target: String,
    fallback_line: usize,
}

#[derive(Clone, Copy)]
struct Placement {
    logical_start: usize,
    width: usize,
    out_start: usize,
}

struct WrappedLineMap {
    start_line: usize,
    logical_width: usize,
    lines: Vec<(usize, Vec<Placement>, usize)>,
}

impl WrappedLineMap {
    fn resolve_boundary(&self, col: usize) -> (usize, u16) {
        if self.lines.is_empty() {
            return (0, col.min(u16::MAX as usize) as u16);
        }
        for (offset, placements, _) in &self.lines {
            for placement in placements {
                if col == placement.logical_start {
                    return (*offset, placement.out_start as u16);
                }
                if placement.width > 0
                    && col > placement.logical_start
                    && col < placement.logical_start.saturating_add(placement.width)
                {
                    return (
                        *offset,
                        placement
                            .out_start
                            .saturating_add(col - placement.logical_start)
                            as u16,
                    );
                }
            }
        }
        for (offset, placements, end_col) in &self.lines {
            for placement in placements {
                if col == placement.logical_start.saturating_add(placement.width) {
                    return (
                        *offset,
                        placement.out_start.saturating_add(placement.width) as u16,
                    );
                }
            }
            if placements.is_empty() && col == 0 {
                return (*offset, *end_col as u16);
            }
        }
        if col >= self.logical_width {
            if let Some((offset, placements, end_col)) = self.lines.last() {
                if !placements.is_empty() {
                    return (*offset, *end_col as u16);
                }
            }
        }
        // Boundary fell in dropped wrap whitespace: map to the previous placement.
        for (offset, placements, _) in self.lines.iter().rev() {
            if let Some(last) = placements.last() {
                return (*offset, last.out_start.saturating_add(last.width) as u16);
            }
        }
        (0, 0)
    }

    fn line_end_col(&self, line_offset: usize) -> u16 {
        self.lines
            .iter()
            .find(|(offset, _, _)| *offset == line_offset)
            .map(|(_, _, end_col)| *end_col as u16)
            .unwrap_or(0)
    }
}

struct WrappedSpans {
    lines: Vec<Vec<Span<'static>>>,
    placements: Vec<(usize, Vec<Placement>, usize)>,
    logical_width: usize,
}

#[derive(Clone)]
struct Cluster {
    text: String,
    style: Style,
    width: usize,
    logical_col: usize,
}

fn joins_cluster(prev: Option<char>, ch: char) -> bool {
    if prev == Some('\u{200d}') || ch == '\u{200d}' {
        return true;
    }
    if matches!(ch, '\u{fe0e}' | '\u{fe0f}') {
        return true;
    }
    if ('\u{1f3fb}'..='\u{1f3ff}').contains(&ch) {
        return true;
    }
    if !ch.is_control() && !ch.is_whitespace() && UnicodeWidthChar::width(ch) == Some(0) {
        return true;
    }
    false
}

fn flatten_spans(spans: &[Span<'static>]) -> Vec<Cluster> {
    let mut clusters = Vec::new();
    let mut logical_col = 0usize;
    for span in spans {
        let mut current = String::new();
        let mut start_col = logical_col;
        let mut prev = None;
        for ch in span.content.chars() {
            if current.is_empty() || joins_cluster(prev, ch) {
                current.push(ch);
                prev = Some(ch);
            } else {
                let width = UnicodeWidthStr::width(current.as_str());
                clusters.push(Cluster {
                    text: std::mem::take(&mut current),
                    style: span.style,
                    width,
                    logical_col: start_col,
                });
                start_col += width;
                current.push(ch);
                prev = Some(ch);
            }
        }
        if !current.is_empty() {
            let width = UnicodeWidthStr::width(current.as_str());
            clusters.push(Cluster {
                text: current,
                style: span.style,
                width,
                logical_col: start_col,
            });
            logical_col = start_col + width;
        }
    }
    clusters
}

struct Token {
    clusters: Vec<Cluster>,
    width: usize,
    is_space: bool,
}

fn is_space_cluster(cluster: &Cluster) -> bool {
    !cluster.text.is_empty() && cluster.text.chars().all(|ch| ch.is_whitespace())
}

fn token_is_quote_prefix(token: &Token) -> bool {
    !token.is_space
        && !token.clusters.is_empty()
        && token
            .clusters
            .iter()
            .all(|cluster| cluster.text.chars().all(|ch| ch == '│' || ch == ' '))
}

fn tokenize_clusters(clusters: Vec<Cluster>) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    for cluster in clusters {
        // Keep the space in a blockquote prefix ("│ ") attached to the prefix
        // token so wrapping does not drop it and leave a bare quote bar. Only
        // attach it for actual quote-prefix runs, not arbitrary text ending in
        // "│".
        let is_space = is_space_cluster(&cluster);
        let is_space = if is_space && tokens.last().is_some_and(token_is_quote_prefix) {
            false
        } else {
            is_space
        };
        if let Some(last) = tokens.last_mut() {
            if last.is_space == is_space {
                last.width += cluster.width;
                last.clusters.push(cluster);
                continue;
            }
        }
        tokens.push(Token {
            width: cluster.width,
            clusters: vec![cluster],
            is_space,
        });
    }
    tokens
}

fn push_span_merged(spans: &mut Vec<Span<'static>>, span: Span<'static>) {
    if span.content.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.style == span.style {
            last.content.to_mut().push_str(span.content.as_ref());
            return;
        }
    }
    spans.push(span);
}

fn truncate_end_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if text.width() <= max_width {
        return text.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + width > max_width - 1 {
            break;
        }
        used += width;
        out.push(ch);
    }
    out.push('…');
    out
}

fn spans_display_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|span| span.content.as_ref().width()).sum()
}

pub(crate) fn truncate_spans_to_width(
    spans: &[Span<'static>],
    max_width: usize,
) -> Vec<Span<'static>> {
    if max_width == 0 || spans.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut used = 0usize;
    for cluster in flatten_spans(spans) {
        if cluster.width > 0 && used.saturating_add(cluster.width) > max_width {
            break;
        }
        used = used.saturating_add(cluster.width);
        push_span_merged(&mut out, Span::styled(cluster.text, cluster.style));
    }
    out
}

fn trim_cell_spans(spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut leading = true;
    for span in spans {
        let content = if leading {
            let trimmed = span.content.trim_start_matches(char::is_whitespace);
            if trimmed.is_empty() {
                continue;
            }
            leading = false;
            trimmed
        } else {
            span.content.as_ref()
        };
        if !content.is_empty() {
            push_span_merged(&mut out, Span::styled(content.to_string(), span.style));
        }
    }
    while let Some(last) = out.last_mut() {
        let trimmed = last
            .content
            .trim_end_matches(char::is_whitespace)
            .to_string();
        if trimmed.is_empty() {
            out.pop();
            continue;
        }
        if trimmed.len() != last.content.len() {
            last.content = std::borrow::Cow::Owned(trimmed);
        }
        break;
    }
    out
}

struct WrapUnit {
    text: String,
    style: Style,
    width: usize,
    logical_col: usize,
}

fn wrap_spans_to_lines(
    spans: &[Span<'static>],
    first_limit: usize,
    cont_limit: usize,
    cont_prefix: &[Span<'static>],
) -> WrappedSpans {
    let first_limit = first_limit.max(1);
    let cont_limit = cont_limit.max(1);
    let clusters = flatten_spans(spans);
    let logical_width = clusters
        .last()
        .map(|cluster| cluster.logical_col.saturating_add(cluster.width))
        .unwrap_or(0);
    let tokens = tokenize_clusters(clusters);

    let mut lines: Vec<Vec<WrapUnit>> = vec![Vec::new()];
    let mut widths: Vec<usize> = vec![0];
    let mut current_line = 0usize;
    let mut pending_spaces: Vec<Cluster> = Vec::new();
    let mut pending_width = 0usize;
    let limit_for = |line_idx: usize| {
        if line_idx == 0 {
            first_limit
        } else {
            cont_limit
        }
    };

    for token in tokens {
        if token.is_space {
            pending_width += token.width;
            pending_spaces.extend(token.clusters);
            continue;
        }
        if widths[current_line] > 0 {
            let limit = limit_for(current_line);
            if widths[current_line]
                .saturating_add(pending_width)
                .saturating_add(token.width)
                > limit
            {
                current_line += 1;
                lines.push(Vec::new());
                widths.push(0);
                pending_spaces.clear();
                pending_width = 0;
            } else if pending_width > 0 {
                for cluster in pending_spaces.drain(..) {
                    widths[current_line] += cluster.width;
                    lines[current_line].push(WrapUnit {
                        text: cluster.text,
                        style: cluster.style,
                        width: cluster.width,
                        logical_col: cluster.logical_col,
                    });
                }
                pending_width = 0;
            }
        } else if current_line == 0 && pending_width > 0 {
            let limit = limit_for(current_line);
            for cluster in pending_spaces.drain(..) {
                if widths[current_line].saturating_add(cluster.width) > limit {
                    break;
                }
                widths[current_line] += cluster.width;
                lines[current_line].push(WrapUnit {
                    text: cluster.text,
                    style: cluster.style,
                    width: cluster.width,
                    logical_col: cluster.logical_col,
                });
            }
            pending_width = 0;
        } else {
            pending_spaces.clear();
            pending_width = 0;
        }

        let mut idx = 0usize;
        while idx < token.clusters.len() {
            let limit = limit_for(current_line);
            let cluster = &token.clusters[idx];
            if widths[current_line] > 0
                && widths[current_line].saturating_add(cluster.width) > limit
            {
                current_line += 1;
                lines.push(Vec::new());
                widths.push(0);
                continue;
            }
            if widths[current_line] == 0 && cluster.width > limit {
                widths[current_line] += 1;
                lines[current_line].push(WrapUnit {
                    text: "…".to_string(),
                    style: cluster.style,
                    width: 1,
                    logical_col: cluster.logical_col,
                });
                idx += 1;
                continue;
            }
            widths[current_line] += cluster.width;
            lines[current_line].push(WrapUnit {
                text: cluster.text.clone(),
                style: cluster.style,
                width: cluster.width,
                logical_col: cluster.logical_col,
            });
            idx += 1;
        }
    }

    let cont_prefix_width = spans_display_width(cont_prefix);
    let mut out_lines = Vec::new();
    let mut placements_lines = Vec::new();
    for (line_idx, units) in lines.into_iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut placements: Vec<Placement> = Vec::new();
        let mut out_col = 0usize;
        if line_idx > 0 && !cont_prefix.is_empty() {
            for prefix in cont_prefix {
                push_span_merged(&mut spans, prefix.clone());
            }
            out_col += cont_prefix_width;
        }
        for unit in units {
            placements.push(Placement {
                logical_start: unit.logical_col,
                width: unit.width,
                out_start: out_col,
            });
            push_span_merged(&mut spans, Span::styled(unit.text, unit.style));
            out_col += unit.width;
        }
        out_lines.push(spans);
        placements_lines.push((line_idx, placements, out_col));
    }
    if out_lines.is_empty() {
        out_lines.push(Vec::new());
        placements_lines.push((0, Vec::new(), 0));
    }
    WrappedSpans {
        lines: out_lines,
        placements: placements_lines,
        logical_width,
    }
}

fn wrap_code_spans(
    spans: &[Span<'static>],
    first_limit: usize,
    cont_limit: usize,
    cont_prefix: &[Span<'static>],
) -> Vec<Vec<Span<'static>>> {
    let clusters = flatten_spans(spans);
    if clusters.is_empty() {
        return vec![Vec::new()];
    }
    let first_limit = first_limit.max(1);
    let cont_limit = cont_limit.max(1);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut width = 0usize;
    let mut line_idx = 0usize;
    for cluster in clusters {
        if width > 0 {
            let limit = if line_idx == 0 {
                first_limit
            } else {
                cont_limit
            };
            if width.saturating_add(cluster.width) > limit {
                lines.push(std::mem::take(&mut current));
                width = 0;
                line_idx += 1;
            }
        }
        let limit = if line_idx == 0 {
            first_limit
        } else {
            cont_limit
        };
        if width == 0 && cluster.width > limit {
            push_span_merged(&mut current, Span::styled("…".to_string(), cluster.style));
            width += 1;
            continue;
        }
        push_span_merged(&mut current, Span::styled(cluster.text, cluster.style));
        width += cluster.width;
    }
    lines.push(current);
    if !cont_prefix.is_empty() {
        for (idx, line) in lines.iter_mut().enumerate() {
            if idx == 0 {
                continue;
            }
            let mut prefixed: Vec<Span<'static>> = Vec::new();
            for prefix in cont_prefix {
                push_span_merged(&mut prefixed, prefix.clone());
            }
            for span in line.drain(..) {
                push_span_merged(&mut prefixed, span);
            }
            *line = prefixed;
        }
    }
    lines
}

fn fit_table_widths(natural: &[usize], budget: usize) -> Vec<usize> {
    let sum: usize = natural.iter().sum();
    if sum <= budget {
        return natural.to_vec();
    }
    let floors: Vec<usize> = natural.iter().map(|w| (*w).min(3)).collect();
    let floor_sum: usize = floors.iter().sum();
    if floor_sum >= budget {
        return floors;
    }
    let reducible: usize = natural
        .iter()
        .zip(floors.iter())
        .map(|(natural, floor)| natural.saturating_sub(*floor))
        .sum();
    if reducible == 0 {
        return floors;
    }
    let avail_extra = budget - floor_sum;
    let mut widths = vec![0usize; natural.len()];
    let mut remainders: Vec<(usize, usize)> = Vec::new();
    let mut assigned = 0usize;
    for idx in 0..natural.len() {
        let extra_range = natural[idx].saturating_sub(floors[idx]);
        let exact = extra_range.saturating_mul(avail_extra);
        let extra = exact / reducible;
        let remainder = exact % reducible;
        widths[idx] = floors[idx] + extra;
        assigned += widths[idx];
        remainders.push((remainder, idx));
    }
    let mut leftover = budget.saturating_sub(assigned);
    remainders.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, idx) in remainders {
        if leftover == 0 {
            break;
        }
        if widths[idx] < natural[idx] {
            widths[idx] += 1;
            leftover -= 1;
        }
    }
    while leftover > 0 {
        let mut progressed = false;
        for idx in 0..widths.len() {
            if leftover == 0 {
                break;
            }
            if widths[idx] < natural[idx] {
                widths[idx] += 1;
                leftover -= 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    widths
}

struct MarkdownRenderer {
    width: u16,
    theme_color: Color,
    lines: Vec<Line<'static>>,
    current: Vec<Span<'static>>,
    current_col: u16,
    current_seq: Option<u64>,
    next_logical_seq: u64,
    current_line_has_metadata: bool,
    current_hanging_indent: usize,
    line_maps: HashMap<u64, WrappedLineMap>,
    inline_stack: Vec<InlineKind>,
    heading: Option<HeadingState>,
    link: Option<LinkState>,
    image: Option<ImageState>,
    list_stack: Vec<ListState>,
    blockquote_depth: usize,
    code: Option<CodeState>,
    table: Option<TableState>,
    metadata_block: Option<MetadataState>,
    in_metadata_block: bool,
    suppress_leading_blank: bool,
    item_marker_pending: bool,
    headings: Vec<MarkdownHeading>,
    pending_links: Vec<PendingLink>,
    pending_images: Vec<PendingImage>,
    used_slugs: HashSet<String>,
}

impl MarkdownRenderer {
    fn new(options: MarkdownRenderOptions) -> Self {
        Self {
            width: options.width.max(1),
            theme_color: options.theme_color,
            lines: Vec::new(),
            current: Vec::new(),
            current_col: 0,
            current_seq: None,
            next_logical_seq: 0,
            current_line_has_metadata: false,
            current_hanging_indent: 0,
            line_maps: HashMap::new(),
            inline_stack: Vec::new(),
            heading: None,
            link: None,
            image: None,
            list_stack: Vec::new(),
            blockquote_depth: 0,
            code: None,
            table: None,
            metadata_block: None,
            in_metadata_block: false,
            suppress_leading_blank: false,
            item_marker_pending: false,
            headings: Vec::new(),
            pending_links: Vec::new(),
            pending_images: Vec::new(),
            used_slugs: HashSet::new(),
        }
    }

    fn finish(mut self) -> MarkdownDocument {
        if !self.current.is_empty() {
            self.flush_line();
        }
        let links = self.resolve_links();
        let images = self.resolve_images();
        MarkdownDocument {
            lines: self.lines,
            headings: self.headings,
            links,
            images,
            prewrapped: true,
        }
    }

    fn resolve_links(&self) -> Vec<MarkdownLink> {
        self.pending_links
            .iter()
            .map(|pending| {
                if let Some(map) = self.line_maps.get(&pending.logical_seq) {
                    let (start_line, col_start) = map.resolve_boundary(pending.col_start as usize);
                    let (end_line, end_col) = map.resolve_boundary(pending.col_end as usize);
                    let col_end = if end_line == start_line {
                        end_col
                    } else {
                        map.line_end_col(start_line)
                    };
                    MarkdownLink {
                        line_index: map.start_line + start_line,
                        col_start,
                        col_end,
                        label: pending.label.clone(),
                        target: pending.target.clone(),
                    }
                } else {
                    MarkdownLink {
                        line_index: pending.fallback_line,
                        col_start: pending.col_start,
                        col_end: pending.col_end,
                        label: pending.label.clone(),
                        target: pending.target.clone(),
                    }
                }
            })
            .collect()
    }

    fn resolve_images(&self) -> Vec<MarkdownImageRef> {
        self.pending_images
            .iter()
            .map(|pending| {
                let line_index = if let Some(map) = self.line_maps.get(&pending.logical_seq) {
                    let (line_offset, _) = map.resolve_boundary(pending.col_start as usize);
                    map.start_line + line_offset
                } else {
                    pending.fallback_line
                };
                MarkdownImageRef {
                    line_index,
                    alt: pending.alt.clone(),
                    target: pending.target.clone(),
                }
            })
            .collect()
    }

    fn ensure_current_seq(&mut self) -> u64 {
        if let Some(seq) = self.current_seq {
            return seq;
        }
        let seq = self.next_logical_seq;
        self.next_logical_seq = self.next_logical_seq.saturating_add(1);
        self.current_seq = Some(seq);
        seq
    }

    fn flush_line(&mut self) {
        let spans = std::mem::take(&mut self.current);
        self.current_col = 0;
        let seq = match self.current_seq.take() {
            Some(seq) => seq,
            None => {
                let seq = self.next_logical_seq;
                self.next_logical_seq = self.next_logical_seq.saturating_add(1);
                seq
            }
        };
        let has_metadata = self.current_line_has_metadata;
        self.current_line_has_metadata = false;

        let width = self.width.max(1) as usize;
        let quote_depth = self.blockquote_depth;
        let hanging = self.current_hanging_indent;
        let first_limit = width;
        let cont_prefix = truncate_spans_to_width(
            &self.continuation_prefix_spans(quote_depth, hanging),
            width.saturating_sub(1),
        );
        let cont_prefix_width = spans_display_width(&cont_prefix);
        let cont_limit = width.saturating_sub(cont_prefix_width).max(1);
        let wrapped = wrap_spans_to_lines(&spans, first_limit, cont_limit, &cont_prefix);
        let base = self.lines.len();
        let logical_width = wrapped.logical_width;
        for line in wrapped.lines {
            self.lines.push(Line::from(line));
        }
        if has_metadata {
            self.line_maps.insert(
                seq,
                WrappedLineMap {
                    start_line: base,
                    logical_width,
                    lines: wrapped.placements,
                },
            );
        }
    }

    fn continuation_prefix_spans(&self, quote_depth: usize, hanging: usize) -> Vec<Span<'static>> {
        let mut spans = Vec::new();
        if quote_depth > 0 {
            spans.push(Span::styled(
                "│ ".repeat(quote_depth),
                Style::default().fg(self.theme_color),
            ));
        }
        if hanging > 0 {
            spans.push(Span::raw(" ".repeat(hanging)));
        }
        spans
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

    fn container_prefix_spans(&self) -> Vec<Span<'static>> {
        let mut spans = Vec::new();
        if let Some(prefix) = self.blockquote_prefix_span() {
            spans.push(prefix);
        }
        if !self.list_stack.is_empty() {
            spans.push(Span::raw("  ".repeat(self.list_stack.len())));
        }
        spans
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
            let width = self.width.max(1) as usize;
            for span in truncate_spans_to_width(&[Span::styled(prefix, style)], width) {
                self.push_span(span);
            }
        }
    }

    fn push_span(&mut self, span: Span<'static>) {
        if self.current_seq.is_none() {
            self.ensure_current_seq();
        }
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
                    self.current_hanging_indent = 0;
                }
            }
            Tag::Heading { level, .. } => {
                self.ensure_block_blank_line();
                self.current_hanging_indent = 0;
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
                let marker_width = marker.width();
                let marker_was_empty = marker.is_empty();
                if !marker_was_empty {
                    self.push_span(Span::styled(marker, Style::default().fg(theme)));
                }
                self.current_hanging_indent = marker_width;
                self.item_marker_pending = !marker_was_empty;
            }
            Tag::Table(alignments) => {
                self.ensure_block_blank_line();
                self.table = Some(TableState::new(alignments));
                self.current_hanging_indent = 0;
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
                let target = sanitize_text(dest_url.as_ref());
                if self.table.is_none() {
                    self.ensure_line_prefix();
                    let seq = self.ensure_current_seq();
                    self.current_line_has_metadata = true;
                    self.link = Some(LinkState {
                        label: String::new(),
                        target,
                        logical_seq: Some(seq),
                        col_start: self.current_col,
                        fallback_line: self.lines.len(),
                    });
                } else {
                    self.link = Some(LinkState {
                        label: String::new(),
                        target,
                        logical_seq: None,
                        col_start: 0,
                        fallback_line: 0,
                    });
                }
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some(ImageState {
                    alt: String::new(),
                    target: sanitize_text(dest_url.as_ref()),
                });
            }
            Tag::MetadataBlock(_) => {
                self.in_metadata_block = true;
                if !self.lines.is_empty() {
                    self.ensure_blank_line();
                }
                self.metadata_block = Some(MetadataState {
                    content: String::new(),
                });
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
                        let width = self.width.max(1) as usize;
                        let prefix = truncate_spans_to_width(
                            &self.container_prefix_spans(),
                            width.saturating_sub(1),
                        );
                        let prefix_width = spans_display_width(&prefix);
                        let rule_width = width.saturating_sub(prefix_width).max(1);
                        let style = Style::default().fg(self.theme_color);
                        let mut spans = prefix;
                        spans.push(Span::styled("─".repeat(rule_width), style));
                        self.lines.push(Line::from(spans));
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
                self.current_hanging_indent = 0;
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
                    let in_table = self.table.is_some();
                    if !in_table && !link.target.is_empty() && link.target != link.label {
                        let suffix = format!(" ({})", link.target);
                        let style = Style::default()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::DIM);
                        self.ensure_line_prefix();
                        self.push_span(Span::styled(suffix, style));
                    }
                    if !in_table {
                        if let Some(seq) = link.logical_seq {
                            self.pending_links.push(PendingLink {
                                logical_seq: seq,
                                col_start: link.col_start,
                                col_end,
                                label: link.label,
                                target: link.target,
                                fallback_line: link.fallback_line,
                            });
                        }
                    }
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
                    let style = Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::ITALIC);
                    if self.table.is_some() {
                        let style = style.patch(self.current_inline_style());
                        if let Some(table) = &mut self.table {
                            push_span_merged(
                                &mut table.current_cell,
                                Span::styled(placeholder, style),
                            );
                        }
                        self.item_marker_pending = false;
                    } else {
                        self.ensure_line_prefix();
                        let seq = self.ensure_current_seq();
                        let col_start = self.current_col;
                        let line_index = self.lines.len();
                        if let Some(link) = &mut self.link {
                            link.label.push_str(&placeholder);
                        }
                        self.push_span(Span::styled(placeholder, style));
                        self.current_line_has_metadata = true;
                        self.item_marker_pending = false;
                        self.pending_images.push(PendingImage {
                            logical_seq: seq,
                            col_start,
                            alt,
                            target,
                            fallback_line: line_index,
                        });
                    }
                }
            }
            TagEnd::MetadataBlock(_) => {
                self.in_metadata_block = false;
                if let Some(state) = self.metadata_block.take() {
                    self.render_metadata_block(state);
                }
                self.item_marker_pending = false;
            }
            TagEnd::HtmlBlock if !self.current.is_empty() => self.flush_line(),
            _ => {}
        }
    }

    fn handle_text(&mut self, text: &str) {
        if self.in_metadata_block {
            if let Some(state) = &mut self.metadata_block {
                state.content.push_str(text);
            }
            return;
        }
        if let Some(code) = &mut self.code {
            code.content.push_str(text);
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
        if self.table.is_some() {
            let style = self.current_inline_style();
            if let Some(table) = &mut self.table {
                push_span_merged(&mut table.current_cell, Span::styled(sanitized, style));
            }
            return;
        }
        let style = self.current_inline_style();
        self.ensure_line_prefix();
        self.push_span(Span::styled(sanitized, style));
        self.item_marker_pending = false;
    }

    fn handle_code(&mut self, code_text: &str) {
        if self.in_metadata_block {
            if let Some(state) = &mut self.metadata_block {
                state.content.push_str(code_text);
            }
            return;
        }
        if let Some(code) = &mut self.code {
            code.content.push_str(code_text);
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
        if self.table.is_some() {
            let style = self.inline_code_style();
            if let Some(table) = &mut self.table {
                push_span_merged(&mut table.current_cell, Span::styled(sanitized, style));
            }
            return;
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
        if self.table.is_some() {
            let style = self.current_inline_style();
            if let Some(table) = &mut self.table {
                push_span_merged(&mut table.current_cell, Span::styled(" ", style));
            }
            return;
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
        if let Some(image) = &mut self.image {
            image.alt.push(' ');
            return;
        }
        if self.table.is_some() {
            let style = self.current_inline_style();
            if let Some(table) = &mut self.table {
                push_span_merged(&mut table.current_cell, Span::styled(" ", style));
            }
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
        let width = self.width.max(1) as usize;
        let prefix =
            truncate_spans_to_width(&self.container_prefix_spans(), width.saturating_sub(1));
        let prefix_width = spans_display_width(&prefix);
        let rule_width = width.saturating_sub(prefix_width).max(1);
        let style = Style::default().fg(Color::DarkGray);
        let mut spans = prefix;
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
        let width = marker.width();
        self.push_span(Span::styled(marker, style));
        self.current_hanging_indent = self.current_hanging_indent.saturating_add(width);
        self.item_marker_pending = false;
    }

    fn render_code_block(&mut self, code: CodeState) {
        let total_width = self.width.max(1) as usize;
        let prefix = truncate_spans_to_width(
            &self.code_block_prefix_spans(),
            total_width.saturating_sub(1),
        );
        let prefix_width = spans_display_width(&prefix);
        let cont_limit = total_width.saturating_sub(prefix_width).max(1);
        if let Some(lang) = code.lang.as_deref().filter(|lang| !lang.is_empty()) {
            let style = Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD);
            let mut spans = prefix.clone();
            spans.push(Span::styled(sanitize_text(lang), style));
            for line in wrap_code_spans(&spans, total_width, cont_limit, &prefix) {
                self.lines.push(Line::from(line));
            }
        }
        let content = sanitize_code(&code.content);
        let highlighted = crate::tui::preview_service::highlight_with_default_sets_syntax(
            Path::new("snippet"),
            &content,
            code.lang.as_deref(),
        );
        if highlighted.is_empty() {
            self.lines.push(Line::from(prefix));
            return;
        }
        for line in highlighted {
            let mut spans = prefix.clone();
            spans.extend(line.spans);
            for wrapped in wrap_code_spans(&spans, total_width, cont_limit, &prefix) {
                self.lines.push(Line::from(wrapped));
            }
        }
    }

    fn render_metadata_block(&mut self, state: MetadataState) {
        let content = sanitize_code(&state.content);
        let mut lines: Vec<String> = content.lines().map(|line| line.to_string()).collect();
        while lines.first().is_some_and(|line| line.trim().is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        let total_width = self.width.max(1) as usize;
        let prefix = truncate_spans_to_width(
            &self.container_prefix_spans(),
            total_width.saturating_sub(1),
        );
        let prefix_width = spans_display_width(&prefix);
        let available = total_width.saturating_sub(prefix_width).max(1);
        let border_style = Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::DIM);
        let header_style = Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::DIM | Modifier::BOLD);
        let key_style = Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::DIM | Modifier::BOLD);
        let content_style = border_style;

        if available < 16 {
            let mut header = prefix.clone();
            header.push(Span::styled(
                truncate_end_width("Frontmatter", available),
                header_style,
            ));
            self.lines.push(Line::from(header));
            for line in lines {
                let wrapped = wrap_spans_to_lines(
                    &[Span::styled(line, content_style)],
                    available,
                    available,
                    &[],
                );
                for wrapped_line in wrapped.lines {
                    let mut spans = prefix.clone();
                    spans.extend(wrapped_line);
                    self.lines.push(Line::from(spans));
                }
            }
            return;
        }

        let title = "─ Frontmatter ";
        let fill = available.saturating_sub(1 + title.width() + 1);
        let top = format!("┌{}{}┐", title, "─".repeat(fill));
        let mut top_spans = prefix.clone();
        top_spans.push(Span::styled(top, header_style));
        self.lines.push(Line::from(top_spans));

        let inner_width = available.saturating_sub(4).max(1);
        for line in lines {
            let spans = if let Some(pos) = line.find(':') {
                vec![
                    Span::styled(line[..=pos].to_string(), key_style),
                    Span::styled(line[pos + 1..].to_string(), content_style),
                ]
            } else {
                vec![Span::styled(line, content_style)]
            };
            let wrapped = wrap_spans_to_lines(
                &spans,
                inner_width,
                inner_width.saturating_sub(2).max(1),
                &[Span::raw("  ")],
            );
            for wrapped_line in wrapped.lines {
                let width = spans_display_width(&wrapped_line).min(inner_width);
                let mut out = prefix.clone();
                out.push(Span::styled("│ ", border_style));
                out.extend(wrapped_line);
                if width < inner_width {
                    out.push(Span::raw(" ".repeat(inner_width - width)));
                }
                out.push(Span::styled(" │", border_style));
                self.lines.push(Line::from(out));
            }
        }

        let bottom = format!("└{}┘", "─".repeat(available.saturating_sub(2)));
        let mut bottom_spans = prefix;
        bottom_spans.push(Span::styled(bottom, border_style));
        self.lines.push(Line::from(bottom_spans));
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
            row.resize_with(cols, Vec::new);
        }
        let header_rows = table.header_rows.max(1).min(rows.len());
        let mut alignments = table.alignments;
        alignments.resize(cols, Alignment::None);

        let total_width = self.width.max(1) as usize;
        let prefix = truncate_spans_to_width(
            &self.container_prefix_spans(),
            total_width.saturating_sub(1),
        );
        let prefix_width = spans_display_width(&prefix);
        let available = total_width.saturating_sub(prefix_width).max(1);
        let header_style = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let border_style = Style::default().fg(Color::DarkGray);

        let mut natural = vec![0usize; cols];
        for row in &rows {
            for (idx, cell) in row.iter().enumerate() {
                natural[idx] = natural[idx].max(spans_display_width(cell));
            }
        }
        for width in &mut natural {
            *width = (*width).max(3);
        }

        let min_table_width = cols.saturating_mul(3).saturating_add(cols + 1);
        if available < 24 || available < min_table_width {
            self.render_table_cards(
                &rows,
                header_rows,
                &prefix,
                available,
                header_style,
                border_style,
            );
            return;
        }

        let border_cols = cols + 1;
        let cell_budget = available.saturating_sub(border_cols).max(cols);
        let widths = fit_table_widths(&natural, cell_budget);

        let make_border = |left: &str, mid: &str, right: &str| -> Line<'static> {
            let mut spans = prefix.clone();
            let mut text = String::new();
            text.push_str(left);
            for (idx, width) in widths.iter().enumerate() {
                if idx > 0 {
                    text.push_str(mid);
                }
                text.push_str(&"─".repeat(*width));
            }
            text.push_str(right);
            spans.push(Span::styled(text, border_style));
            Line::from(spans)
        };

        self.lines.push(make_border("┌", "┬", "┐"));
        for (row_idx, row) in rows.iter().enumerate() {
            let is_header = row_idx < header_rows;
            let cell_lines: Vec<Vec<Vec<Span<'static>>>> = row
                .iter()
                .enumerate()
                .map(|(idx, cell)| wrap_spans_to_lines(cell, widths[idx], widths[idx], &[]).lines)
                .collect();
            let row_height = cell_lines
                .iter()
                .map(|lines| lines.len())
                .max()
                .unwrap_or(1)
                .max(1);
            let row_border_style = if is_header {
                header_style
            } else {
                border_style
            };
            for visual in 0..row_height {
                let mut spans = prefix.clone();
                spans.push(Span::styled("│", row_border_style));
                for col in 0..cols {
                    let cell_line = cell_lines[col].get(visual).cloned().unwrap_or_default();
                    let styled_cell: Vec<Span<'static>> = if is_header {
                        cell_line
                            .into_iter()
                            .map(|mut span| {
                                span.style = header_style.patch(span.style);
                                span
                            })
                            .collect()
                    } else {
                        cell_line
                    };
                    let cell_width = spans_display_width(&styled_cell);
                    let pad = widths[col].saturating_sub(cell_width);
                    let (left_pad, right_pad) = match alignments[col] {
                        Alignment::Right => (pad, 0),
                        Alignment::Center => (pad / 2, pad - pad / 2),
                        Alignment::Left | Alignment::None => (0, pad),
                    };
                    if left_pad > 0 {
                        spans.push(Span::raw(" ".repeat(left_pad)));
                    }
                    spans.extend(styled_cell);
                    if right_pad > 0 {
                        spans.push(Span::raw(" ".repeat(right_pad)));
                    }
                    spans.push(Span::styled("│", row_border_style));
                }
                self.lines.push(Line::from(spans));
            }
            if row_idx + 1 == header_rows {
                self.lines.push(make_border("├", "┼", "┤"));
            }
        }
        self.lines.push(make_border("└", "┴", "┘"));
    }

    fn render_table_cards(
        &mut self,
        rows: &[Vec<Vec<Span<'static>>>],
        header_rows: usize,
        prefix: &[Span<'static>],
        available: usize,
        header_style: Style,
        border_style: Style,
    ) {
        let cols = rows.first().map(|row| row.len()).unwrap_or(0);
        if cols == 0 {
            return;
        }
        let has_data = header_rows > 0 && rows.len() > header_rows;
        let data_rows: Vec<&Vec<Vec<Span<'static>>>> = if has_data {
            rows[header_rows..].iter().collect()
        } else {
            rows.iter().collect()
        };
        for row in data_rows {
            if available >= 8 {
                let inner_width = available.saturating_sub(4).max(1);
                let mut top = prefix.to_vec();
                top.push(Span::styled(
                    format!("┌{}┐", "─".repeat(available.saturating_sub(2))),
                    border_style,
                ));
                self.lines.push(Line::from(top));
                for col in 0..cols {
                    let value = row.get(col).cloned().unwrap_or_default();
                    let combined = if has_data {
                        let header_cell = rows[0].get(col).cloned().unwrap_or_default();
                        let mut key = if spans_display_width(&header_cell) == 0 {
                            vec![Span::styled(format!("Column {}", col + 1), header_style)]
                        } else {
                            header_cell
                                .into_iter()
                                .map(|mut span| {
                                    span.style = header_style.patch(span.style);
                                    span
                                })
                                .collect()
                        };
                        key.push(Span::styled(": ", header_style));
                        key.extend(value);
                        key
                    } else {
                        value
                    };
                    let wrapped = wrap_spans_to_lines(&combined, inner_width, inner_width, &[]);
                    for line in wrapped.lines {
                        let width = spans_display_width(&line).min(inner_width);
                        let mut spans = prefix.to_vec();
                        spans.push(Span::styled("│ ", border_style));
                        spans.extend(line);
                        if width < inner_width {
                            spans.push(Span::raw(" ".repeat(inner_width - width)));
                        }
                        spans.push(Span::styled(" │", border_style));
                        self.lines.push(Line::from(spans));
                    }
                }
                let mut bottom = prefix.to_vec();
                bottom.push(Span::styled(
                    format!("└{}┘", "─".repeat(available.saturating_sub(2))),
                    border_style,
                ));
                self.lines.push(Line::from(bottom));
            } else {
                for col in 0..cols {
                    let value = row.get(col).cloned().unwrap_or_default();
                    let combined = if has_data {
                        let header_cell = rows[0].get(col).cloned().unwrap_or_default();
                        let mut key = if spans_display_width(&header_cell) == 0 {
                            vec![Span::styled(format!("Column {}", col + 1), header_style)]
                        } else {
                            header_cell
                                .into_iter()
                                .map(|mut span| {
                                    span.style = header_style.patch(span.style);
                                    span
                                })
                                .collect()
                        };
                        key.push(Span::styled(": ", header_style));
                        key.extend(value);
                        key
                    } else {
                        value
                    };
                    let wrapped = wrap_spans_to_lines(&combined, available, available, &[]);
                    for line in wrapped.lines {
                        let mut spans = prefix.to_vec();
                        spans.extend(line);
                        self.lines.push(Line::from(spans));
                    }
                }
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
        render_width(content, 40)
    }

    fn render_width(content: &str, width: u16) -> MarkdownDocument {
        render_markdown(
            content,
            MarkdownRenderOptions {
                width,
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

    fn assert_all_lines_fit(doc: &MarkdownDocument, width: u16) {
        for line in &doc.lines {
            let text = line_text(line);
            assert!(
                text.width() <= width as usize,
                "line overflows width {}: {:?}",
                width,
                text
            );
        }
    }

    fn cell(text: &str) -> Vec<Span<'static>> {
        vec![Span::raw(text.to_string())]
    }

    fn render_table_direct(width: u16, table: TableState) -> MarkdownDocument {
        let mut renderer = MarkdownRenderer::new(MarkdownRenderOptions {
            width,
            theme_color: Color::Yellow,
        });
        renderer.render_table(table);
        renderer.finish()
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
        let doc = render_width(
            "[Rust](https://rust-lang.org) and [same](same) and ![Logo](logo.png) ![x]()\n",
            120,
        );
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
    fn test_table_box_drawing() {
        let doc = render("| Name | Value |\n| --- | --- |\n| a | 1 |\n| 長い名前 | 2 |\n");
        let text = all_text(&doc);
        assert!(text.contains("Name"));
        for ch in ['┌', '─', '┬', '┐', '├', '┼', '┤', '└', '┴', '┘', '│'] {
            assert!(text.contains(ch), "missing {} in {}", ch, text);
        }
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
    fn test_yaml_metadata_block_is_rendered_as_frontmatter() {
        let doc = render("---\ntitle: Secret\n---\n\n# Visible\n");
        let text = all_text(&doc);
        assert!(text.contains("Frontmatter"), "{}", text);
        assert!(text.contains("title: Secret"), "{}", text);
        assert!(text.contains('┌'), "{}", text);
        assert!(text.contains('│'), "{}", text);
        assert!(text.contains("Visible"));
        assert_eq!(doc.headings[0].title, "Visible");
        assert!(doc.headings[0].line_index > 0);
        assert!(doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.style.add_modifier.contains(Modifier::DIM)));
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
        assert!(all_text(&table_first).contains("A"));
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
        let rule = texts.iter().find(|text| text.starts_with("│ ─")).unwrap();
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
        let doc = render_width(content, 200);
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
            width: 200,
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
    #[test]
    fn test_gfm_table_alignment_styled_cells_and_cjk_width() {
        let doc = render_width(
            "| Left | Center | Right |\n| :--- | :---: | ---: |\n| L1 | C1 | R1 |\n| **bold** | `code` | [link](url) |\n| 日本 | 語 | 長い名前 |\n",
            80,
        );
        let text = all_text(&doc);
        for ch in ['┌', '─', '┬', '┐', '├', '┼', '┤', '└', '┴', '┘', '│'] {
            assert!(text.contains(ch), "missing {} in {}", ch, text);
        }
        let row = doc
            .lines
            .iter()
            .find(|line| line_text(line).contains("L1"))
            .expect("alignment row");
        assert_eq!(line_text(row), "│L1  │  C1  │      R1│");

        let bold = doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains("bold"))
            .expect("bold cell");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        let code = doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains("code"))
            .expect("code cell");
        assert_eq!(code.style.bg, Some(Color::Rgb(45, 45, 55)));
        let link = doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains("link"))
            .expect("link cell");
        assert!(link.style.add_modifier.contains(Modifier::UNDERLINED));

        for line in &doc.lines {
            assert!(
                line_text(line).width() <= 80,
                "table line overflows: {:?}",
                line_text(line)
            );
        }
        assert!(text.contains("長い名前"));
    }

    #[test]
    fn test_gfm_table_shrinks_and_wraps_cells_with_cjk_and_styles() {
        let content = concat!(
            "| Alpha | Japanese | Value |\n",
            "| --- | --- | --- |\n",
            "| **supercalifragilistic** | 日本語のとても長いセルです | another-long-value |\n",
        );
        let doc = render_width(content, 36);
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        for text in &texts {
            assert!(
                text.width() <= 36,
                "table line overflows width 36: {:?}",
                text
            );
        }
        assert!(texts.len() > 6, "expected wrapped rows: {:?}", texts);
        assert!(texts[0].starts_with('┌'));
        assert!(texts.last().unwrap().starts_with('└'));
        // Every top-border column must be at least the minimum width (3).
        let top_inner: String = texts[0].chars().skip(1).collect();
        let top_inner = top_inner.trim_end_matches('┐');
        for segment in top_inner.split('┬') {
            assert!(
                segment.chars().count() >= 3,
                "column narrower than minimum: {:?} in {:?}",
                segment,
                texts
            );
        }
        // Wrapped bold cell spans keep their style.
        let bold_parts: Vec<&Span<'static>> = doc
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| {
                span.content.contains("super")
                    || span.content.contains("cali")
                    || span.content.contains("stic")
            })
            .collect();
        assert!(!bold_parts.is_empty());
        assert!(bold_parts
            .iter()
            .all(|span| span.style.add_modifier.contains(Modifier::BOLD)));
        let all: String = texts.join("");
        assert!(all.contains('日'));
        assert!(all.contains('本'));
        assert!(all.contains('語'));
    }

    #[test]
    fn test_table_narrow_card_fallback_and_tiny_widths() {
        let content = "| Name | Value |\n| --- | --- |\n| alpha | beta |\n| 日本 | 語 |\n";
        for width in [20u16, 10, 8, 5, 1] {
            let doc = render_width(content, width);
            let text = all_text(&doc);
            assert!(!text.is_empty(), "empty output for width {}", width);
            for line in &doc.lines {
                assert!(
                    line_text(line).width() <= width as usize,
                    "line overflows width {}: {:?}",
                    width,
                    line_text(line)
                );
            }
            if width >= 8 {
                assert!(text.contains('┌'), "expected card border: {}", text);
                assert!(text.contains('└'), "expected card border: {}", text);
            }
            if width >= 10 {
                assert!(text.contains("Name"), "{}", text);
                assert!(text.contains("Value"), "{}", text);
                assert!(text.contains("alpha"), "{}", text);
                assert!(text.contains("beta"), "{}", text);
            }
        }
        let narrow = render_width(content, 20);
        let text = all_text(&narrow);
        assert!(text.contains("Name"));
        assert!(text.contains("alpha"));
        assert!(
            !text.contains("┬"),
            "narrow table should use card layout: {}",
            text
        );
    }

    #[test]
    fn test_prewrapped_paragraphs_and_blockquote_prefix_repeat() {
        let para = render_width(
            "This is a long paragraph with enough words to wrap cleanly across lines.",
            20,
        );
        let para_texts: Vec<String> = para.lines.iter().map(line_text).collect();
        assert!(para_texts.len() > 1, "{:?}", para_texts);
        for line in &para.lines {
            assert!(line_text(line).width() <= 20, "{:?}", line_text(line));
        }
        assert!(para.prewrapped);

        let quoted = render_width(
            "> This is a long quoted paragraph that must repeat the quote prefix on wrapped lines.",
            24,
        );
        let quoted_texts: Vec<String> = quoted.lines.iter().map(line_text).collect();
        assert!(quoted_texts.len() > 1, "{:?}", quoted_texts);
        for text in &quoted_texts {
            assert!(text.starts_with("│ "), "missing quote prefix: {:?}", text);
            assert!(text.width() <= 24, "quoted line overflow: {:?}", text);
        }
        let first = quoted.lines[0].spans[0].clone();
        assert_eq!(first.content.as_ref(), "│ ");
        assert_eq!(first.style.fg, Some(Color::Yellow));
        let continuation = quoted
            .lines
            .iter()
            .skip(1)
            .find(|line| !line_text(line).trim().is_empty())
            .unwrap();
        assert_eq!(continuation.spans[0].content.as_ref(), "│ ");
        assert_eq!(continuation.spans[0].style.fg, Some(Color::Yellow));
    }

    #[test]
    fn test_prewrapped_nested_lists_hanging_indent() {
        let doc = render_width(
            "- alpha beta gamma delta epsilon zeta eta theta\n  - nested alpha beta gamma delta epsilon zeta\n",
            24,
        );
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        for text in &texts {
            assert!(text.width() <= 24, "list line overflow: {:?}", text);
        }
        assert!(
            texts.iter().any(|text| text.starts_with("• alpha")),
            "{:?}",
            texts
        );
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with("  ") && !text.starts_with("  ◦")),
            "missing outer continuation indent: {:?}",
            texts
        );
        assert!(
            texts.iter().any(|text| text.starts_with("  ◦ nested")),
            "missing nested marker: {:?}",
            texts
        );
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with("    ") && !text.starts_with("  ◦")),
            "missing nested continuation indent: {:?}",
            texts
        );
    }

    #[test]
    fn test_post_wrap_heading_link_and_image_line_indices() {
        let content = concat!(
            "alpha beta gamma delta epsilon [link](u)\n\n",
            "# Top\n\n",
            "alpha beta gamma delta epsilon ![pic](p)\n\n",
            "## After Wrap\n",
        );
        let doc = render_width(content, 20);
        assert_eq!(doc.headings.len(), 2);
        assert_eq!(doc.headings[0].title, "Top");
        assert_eq!(doc.headings[1].title, "After Wrap");
        assert!(doc.headings[1].line_index > doc.headings[0].line_index);
        assert!(line_text(&doc.lines[doc.headings[0].line_index]).contains("Top"));
        assert!(line_text(&doc.lines[doc.headings[1].line_index]).contains("After Wrap"));

        assert_eq!(doc.links.len(), 1);
        let link = &doc.links[0];
        assert!(
            link.line_index > 0,
            "link should be on wrapped line: {:?}",
            link
        );
        let link_line = &doc.lines[link.line_index];
        assert!(line_text(link_line).contains("link"));
        assert_eq!(link.col_start, 14);
        assert_eq!(link.col_end, 18);
        assert_eq!(line_text(link_line), "delta epsilon link");
        assert!((link.col_end as usize) <= line_text(link_line).width());
        assert_eq!(link.label, "link");

        assert_eq!(doc.images.len(), 1);
        let image = &doc.images[0];
        assert!(
            image.line_index > 0,
            "image should be on wrapped line: {:?}",
            image
        );
        assert!(line_text(&doc.lines[image.line_index]).contains("[Image: pic]"));
        assert!(doc.lines[image.line_index].width() <= 20);
    }

    #[test]
    fn test_yaml_frontmatter_narrow_widths_do_not_panic() {
        for width in [1u16, 8, 15, 40] {
            let doc = render_width("---\ntitle: Secret\nauthor: Someone\n---\n\nBody\n", width);
            let text = all_text(&doc);
            assert!(!text.is_empty());
            if width >= 4 {
                assert!(text.contains("Body"), "{}", text);
            } else {
                assert!(text.contains('B'), "{}", text);
            }
            for line in &doc.lines {
                assert!(
                    line_text(line).width() <= width as usize,
                    "{:?}",
                    line_text(line)
                );
            }
        }
    }

    #[test]
    fn test_truncate_spans_to_width_preserves_styles_and_clusters() {
        let yellow = Style::default().fg(Color::Yellow);
        let cyan = Style::default().fg(Color::Cyan);
        let spans = vec![
            Span::styled("│ ", yellow),
            Span::raw("ab"),
            Span::styled("日e\u{301}x", cyan),
        ];
        assert!(truncate_spans_to_width(&spans, 0).is_empty());
        let width_three = truncate_spans_to_width(&spans, 3);
        assert_eq!(
            width_three
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "│ a"
        );
        assert_eq!(width_three[0].style, yellow);
        assert_eq!(width_three[1].style, Style::default());

        let width_five = truncate_spans_to_width(&spans, 5);
        let text: String = width_five.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "│ ab");
        assert_eq!(text.width(), 4);
        let width_seven = truncate_spans_to_width(&spans, 7);
        let text: String = width_seven.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "│ ab日e\u{301}");
        assert_eq!(text.width(), 7);
        assert_eq!(width_seven.last().unwrap().style, cyan);

        let wide = vec![Span::styled("日", cyan)];
        assert!(truncate_spans_to_width(&wide, 1).is_empty());
        let one = truncate_spans_to_width(&[Span::raw("e\u{301}")], 1);
        assert_eq!(one[0].content.as_ref(), "e\u{301}");
        assert_eq!(one[0].content.as_ref().width(), 1);
    }

    #[test]
    fn test_wrap_code_spans_recomputes_limit_after_wrap() {
        let content = concat!(
            "> ```rust\n",
            "> fn main() { println!(\"日本語のとても長いコード行\"); }\n",
            "> ```\n",
        );
        for width in 1..=10u16 {
            let doc = render_width(content, width);
            assert_all_lines_fit(&doc, width);
            if width >= 5 {
                for line in &doc.lines {
                    let text = line_text(line);
                    assert!(
                        text.starts_with("│ │ "),
                        "missing blockquote code prefix at width {}: {:?}",
                        width,
                        text
                    );
                }
            }
        }
        // Width 5 has a 4-column prefix and only 1 column for content: a
        // 2-column CJK cluster on a continuation line must become an ellipsis,
        // not overflow to 6 columns.
        let doc = render_width("> ```\n> 日本\n> ```\n", 5);
        assert_all_lines_fit(&doc, 5);
        assert!(all_text(&doc).contains('…'));

        let listed = "- item\n\n  ```rust\n  fn 日本() {}\n  ```\n";
        for width in 1..=10u16 {
            let doc = render_width(listed, width);
            assert_all_lines_fit(&doc, width);
        }
        let plain = "```\n日本語のとても長いコード行です👨‍👩‍👧‍👦e\u{301}\n```\n";
        for width in 1..=10u16 {
            let doc = render_width(plain, width);
            assert_all_lines_fit(&doc, width);
        }
    }

    #[test]
    fn test_deep_prefixes_are_capped_to_width() {
        for width in 1..=10u16 {
            let quoted_para = "> > > > > > > > This is a deeply nested blockquote paragraph.\n";
            let doc = render_width(quoted_para, width);
            assert_all_lines_fit(&doc, width);

            let quoted_heading = "> > > > > # Heading\n>\n> > > > > ---\n";
            let doc = render_width(quoted_heading, width);
            assert_all_lines_fit(&doc, width);

            let quoted_table = "> | A | B |\n> | --- | --- |\n> | 1 | 2 |\n";
            let doc = render_width(quoted_table, width);
            assert_all_lines_fit(&doc, width);

            let quoted_list = "> > > > > - alpha beta gamma delta epsilon\n";
            let doc = render_width(quoted_list, width);
            assert_all_lines_fit(&doc, width);
        }

        // One quote level keeps "│ " whenever width >= 3.
        for width in 3..=10u16 {
            let doc = render_width("> alpha beta gamma delta epsilon\n", width);
            assert_all_lines_fit(&doc, width);
            for line in &doc.lines {
                let text = line_text(line);
                assert!(text.starts_with("│ "), "width {}: {:?}", width, text);
            }
        }
        // Two nested quote levels keep "│ │ " whenever width >= 5.
        for width in 5..=12u16 {
            let doc = render_width("> > alpha beta gamma delta epsilon zeta eta theta\n", width);
            assert_all_lines_fit(&doc, width);
            for line in &doc.lines {
                let text = line_text(line);
                assert!(text.starts_with("│ │ "), "width {}: {:?}", width, text);
            }
        }
    }

    #[test]
    fn test_ordinary_pipe_space_wraps_but_quote_prefix_stays_attached() {
        let doc = render_width("abc│ def", 6);
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        assert_eq!(texts, vec!["abc│".to_string(), "def".to_string()]);
        assert_all_lines_fit(&doc, 6);

        let quoted = render_width("> alpha beta gamma", 10);
        let quoted_texts: Vec<String> = quoted.lines.iter().map(line_text).collect();
        assert!(quoted_texts.len() > 1, "{:?}", quoted_texts);
        for text in &quoted_texts {
            assert!(text.starts_with("│ "), "missing quote prefix: {:?}", text);
            assert!(text.width() <= 10, "quoted line overflow: {:?}", text);
        }
        assert_all_lines_fit(&quoted, 10);
    }

    #[test]
    fn test_metadata_block_with_deep_prefix_stays_within_width() {
        for width in 1..=12u16 {
            let mut renderer = MarkdownRenderer::new(MarkdownRenderOptions {
                width,
                theme_color: Color::Yellow,
            });
            renderer.blockquote_depth = 4;
            renderer.render_metadata_block(MetadataState {
                content: "title: 日本語のとても長いタイトル\nnote: value\n".to_string(),
            });
            let doc = renderer.finish();
            assert_all_lines_fit(&doc, width);
        }
        for width in 3..=12u16 {
            let mut renderer = MarkdownRenderer::new(MarkdownRenderOptions {
                width,
                theme_color: Color::Yellow,
            });
            renderer.blockquote_depth = 1;
            renderer.render_metadata_block(MetadataState {
                content: "title: Secret\n".to_string(),
            });
            let doc = renderer.finish();
            assert_all_lines_fit(&doc, width);
            for line in &doc.lines {
                let text = line_text(line);
                assert!(text.starts_with("│ "), "width {}: {:?}", width, text);
            }
        }
    }

    #[test]
    fn test_table_empty_header_only_and_mismatched_rows() {
        let empty = render_table_direct(40, TableState::new(Vec::new()));
        assert!(empty.lines.is_empty());
        let mut zero_cols = TableState::new(Vec::new());
        zero_cols.rows = vec![Vec::new()];
        let zero_cols = render_table_direct(40, zero_cols);
        assert!(zero_cols.lines.is_empty());

        for width in [24u16, 40, 80] {
            let doc = render_width("| H1 | H2 |\n| --- | --- |\n", width);
            assert!(
                !doc.lines.is_empty(),
                "header-only table missing at {}",
                width
            );
            assert_all_lines_fit(&doc, width);
            let text = all_text(&doc);
            assert!(text.contains("H1"), "{}", text);
            assert!(text.contains("H2"), "{}", text);
            let widths: Vec<usize> = doc
                .lines
                .iter()
                .filter(|line| !line_text(line).trim().is_empty())
                .map(|line| line_text(line).width())
                .collect();
            assert!(widths.len() >= 3);
            assert!(widths.windows(2).all(|pair| pair[0] == pair[1]));
        }

        for width in [24u16, 40] {
            let mut table =
                TableState::new(vec![Alignment::Left, Alignment::Center, Alignment::Right]);
            table.header_rows = 1;
            table.rows = vec![
                vec![cell("H1"), cell("H2")],
                vec![cell("a"), cell("b"), cell("c")],
                vec![cell("on")],
                vec![cell("x"), cell(""), cell("z")],
            ];
            let doc = render_table_direct(width, table);
            assert_all_lines_fit(&doc, width);
            let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
            assert!(texts.len() >= 5, "{:?}", texts);
            let widths: Vec<usize> = texts.iter().map(|text| text.width()).collect();
            assert!(
                widths.windows(2).all(|pair| pair[0] == pair[1]),
                "misaligned mismatched table: {:?}",
                texts
            );
            let joined = texts.join("\n");
            for needle in ["H1", "H2", "a", "b", "c", "on", "x", "z"] {
                assert!(joined.contains(needle), "missing {} in {}", needle, joined);
            }
            if width == 40 {
                let row = texts
                    .iter()
                    .find(|text| text.contains('a') && text.contains('c'))
                    .expect("aligned row");
                assert_eq!(row, "│a  │ b │  c│", "{:?}", texts);
            }
        }

        // Header row shorter than data rows and empty cells stay aligned.
        let mut short_header = TableState::new(vec![Alignment::None, Alignment::None]);
        short_header.header_rows = 1;
        short_header.rows = vec![
            vec![cell("H")],
            vec![cell(""), cell("")],
            vec![cell("1"), cell("2"), cell("3")],
        ];
        let doc = render_table_direct(40, short_header);
        assert_all_lines_fit(&doc, 40);
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        let widths: Vec<usize> = texts.iter().map(|text| text.width()).collect();
        assert!(widths.windows(2).all(|pair| pair[0] == pair[1]));
        let joined = texts.join("\n");
        for needle in ["H", "1", "2", "3"] {
            assert!(joined.contains(needle), "missing {} in {}", needle, joined);
        }
    }

    #[test]
    fn test_table_wraps_wide_clusters_at_boundary_without_overflow() {
        let mut table = TableState::new(vec![Alignment::None, Alignment::None]);
        table.header_rows = 1;
        let long = "x".repeat(100);
        table.rows = vec![
            vec![cell("H"), cell("Value")],
            vec![cell("ab日"), cell(&long)],
            vec![cell("ab👨‍👩‍👧"), cell(&long)],
            vec![cell("ae\u{301}日"), cell(&long)],
            vec![cell("日本語"), cell(&long)],
        ];
        let doc = render_table_direct(24, table);
        assert_all_lines_fit(&doc, 24);
        let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
        let widths: Vec<usize> = texts.iter().map(|text| text.width()).collect();
        assert!(
            widths.windows(2).all(|pair| pair[0] == pair[1]),
            "misaligned table: {:?}",
            texts
        );
        assert!(widths.iter().all(|width| *width == 24), "{:?}", widths);
        let top = &texts[0];
        let inner = top.trim_start_matches('┌').trim_end_matches('┐');
        let segments: Vec<usize> = inner.split('┬').map(|segment| segment.width()).collect();
        assert_eq!(segments, vec![3, 18], "{:?}", top);
        let joined = texts.join("\n");
        assert!(joined.contains('日'));
        assert!(joined.contains("👨‍👩‍👧"), "{}", joined);
        assert!(joined.contains("e\u{301}"), "{}", joined);

        // The same content through the markdown parser stays aligned at
        // several widths, including widths just above the card fallback.
        let parsed = concat!(
            "| A | B | C |\n",
            "| --- | --- | --- |\n",
            "| ab日 | e\u{301}日本語 | 👨‍👩‍👧‍👦 |\n",
            "| 日本語 | x | y |\n",
        );
        for width in [24u16, 25, 30, 36, 40, 80] {
            let doc = render_width(parsed, width);
            assert_all_lines_fit(&doc, width);
            let widths: Vec<usize> = doc
                .lines
                .iter()
                .filter(|line| !line_text(line).trim().is_empty())
                .map(|line| line_text(line).width())
                .collect();
            assert!(
                widths.windows(2).all(|pair| pair[0] == pair[1]),
                "width {} misaligned: {:?}",
                width,
                doc.lines.iter().map(line_text).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn test_table_proportional_shrinking_and_fit_widths() {
        assert_eq!(fit_table_widths(&[10, 10], 20), vec![10, 10]);
        assert_eq!(fit_table_widths(&[10, 10, 10], 15), vec![5, 5, 5]);
        assert_eq!(fit_table_widths(&[4, 10], 10), vec![4, 6]);
        assert_eq!(fit_table_widths(&[4, 4, 4], 10), vec![4, 3, 3]);
        assert_eq!(fit_table_widths(&[10, 10], 6), vec![3, 3]);
        for natural in [
            vec![3usize, 3, 3],
            vec![4, 10],
            vec![3, 100],
            vec![50, 20, 10, 4],
        ] {
            let floors: Vec<usize> = natural.iter().map(|w| (*w).min(3)).collect();
            let floor_sum: usize = floors.iter().sum();
            let total: usize = natural.iter().sum();
            for budget in floor_sum..total {
                let widths = fit_table_widths(&natural, budget);
                assert_eq!(widths.len(), natural.len());
                assert_eq!(widths.iter().sum::<usize>(), budget);
                for (idx, width) in widths.iter().enumerate() {
                    assert!(*width >= floors[idx], "{:?}", widths);
                    assert!(*width <= natural[idx], "{:?}", widths);
                }
            }
        }

        let content = format!(
            "| ID | Japanese | Notes |\n| --- | --- | --- |\n| 1 | 日本語 | {} |\n",
            "longword".repeat(20)
        );
        for width in [24u16, 25, 30, 36, 40, 80] {
            let doc = render_width(&content, width);
            assert_all_lines_fit(&doc, width);
            let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
            let widths: Vec<usize> = texts.iter().map(|text| text.width()).collect();
            assert!(
                widths.windows(2).all(|pair| pair[0] == pair[1]),
                "width {} misaligned: {:?}",
                width,
                texts
            );
            let top = &texts[0];
            assert!(top.starts_with('┌'), "{}", top);
            let inner = top.trim_start_matches('┌').trim_end_matches('┐');
            for segment in inner.split('┬') {
                assert!(
                    segment.width() >= 3,
                    "column narrower than 3 at width {}: {:?}",
                    width,
                    top
                );
            }
        }
    }

    #[test]
    fn test_table_card_fallback_in_blockquote_preserves_prefix() {
        let content = concat!(
            "> | Name | Value |\n",
            "> | --- | --- |\n",
            "> | alpha | beta |\n",
            "> | 日本 | 語 |\n",
        );
        for width in 1..=10u16 {
            let doc = render_width(content, width);
            assert!(!doc.lines.is_empty(), "empty output at width {}", width);
            assert_all_lines_fit(&doc, width);
        }
        for width in [20u16, 10, 8, 5] {
            let doc = render_width(content, width);
            assert_all_lines_fit(&doc, width);
            let texts: Vec<String> = doc.lines.iter().map(line_text).collect();
            assert!(
                texts
                    .iter()
                    .filter(|text| !text.trim().is_empty())
                    .all(|text| text.starts_with("│ ")),
                "missing quote prefix at width {}: {:?}",
                width,
                texts
            );
        }
        let narrow = render_width(content, 20);
        let text = all_text(&narrow);
        assert!(text.contains("Name"), "{}", text);
        assert!(text.contains("alpha"), "{}", text);
        assert!(!text.contains('┬'), "{}", text);
    }

    #[test]
    fn test_table_links_and_images_do_not_leak_metadata_or_styles() {
        let content = concat!(
            "| Name | Link | Image |\n",
            "| --- | --- | --- |\n",
            "| a | [site](https://example.com) | ![pic](p.png) |\n",
            "| b | ![inner](i.png) | [plain](u) |\n\n",
            "After [real](https://real.example) and ![realpic](r.png)\n",
        );
        for width in [80u16, 30] {
            let doc = render_width(content, width);
            assert_all_lines_fit(&doc, width);
            assert_eq!(doc.links.len(), 1, "width {}", width);
            assert_eq!(doc.images.len(), 1, "width {}", width);
            let link = &doc.links[0];
            assert_eq!(link.label, "real");
            assert_eq!(link.target, "https://real.example");
            let image = &doc.images[0];
            assert_eq!(image.alt, "realpic");
            assert_eq!(image.target, "r.png");
            assert!(
                line_text(&doc.lines[link.line_index]).contains("real"),
                "link line index {} wrong at width {}: {:?}",
                link.line_index,
                width,
                doc.lines.iter().map(line_text).collect::<Vec<_>>()
            );
            assert!(
                line_text(&doc.lines[image.line_index]).contains("[Image:"),
                "image line index {} wrong at width {}",
                image.line_index,
                width
            );
            assert!((link.col_end as usize) <= line_text(&doc.lines[link.line_index]).width());

            let all = all_text(&doc);
            assert!(all.contains("[Image:"), "{}", all);
            assert!(all.contains("pic]"), "{}", all);
            assert!(all.contains("inner]"), "{}", all);
            assert!(all.contains("site"), "{}", all);
            assert!(all.contains("plain"), "{}", all);
            if width >= 80 {
                assert!(all.contains("[Image: pic]"), "{}", all);
                assert!(all.contains("[Image: inner]"), "{}", all);
            }
            assert!(
                !all.contains("(https://example.com)"),
                "table link suffix should not be rendered: {}",
                all
            );
            assert!(all.contains("(https://real.example)"), "{}", all);
            let site = doc
                .lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .find(|span| span.content.contains("site"))
                .expect("table link span");
            assert!(site.style.add_modifier.contains(Modifier::UNDERLINED));
            assert_eq!(site.style.fg, Some(Color::Cyan));
            let pic = doc
                .lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .find(|span| span.content.contains("[Image:"))
                .expect("table image span");
            assert_eq!(pic.style.fg, Some(Color::Magenta));
            assert!(pic.style.add_modifier.contains(Modifier::ITALIC));
        }
    }

    #[test]
    fn test_prewrapped_all_constructs_fit_widths() {
        let content = concat!(
            "# Heading 日本語 👨‍👩‍👧‍👦\n\n",
            "A paragraph with enough words and 日本語の長い文章 and e\u{301} combining to wrap.\n\n",
            "> outer blockquote words that wrap across several lines 日本語\n",
            ">\n",
            "> > nested blockquote words that wrap across several lines 日本語\n\n",
            "- item one with enough words to wrap across lines 日本語\n",
            "  - nested item with enough words to wrap across lines 日本語\n",
            "    1. ordered nested item with enough words to wrap\n\n",
            "```rust\nfn main() { let text = \"日本語のとても長い行と👨‍👩‍👧‍👦e\u{301}\"; }\n```\n\n",
            "---\n",
        );
        for width in 1..=10u16 {
            let doc = render_width(content, width);
            assert_all_lines_fit(&doc, width);
            assert!(!doc.lines.is_empty());
        }
        for width in [12u16, 16, 20, 24, 40] {
            let doc = render_width(content, width);
            assert_all_lines_fit(&doc, width);
        }
    }

    #[test]
    fn test_deeply_nested_lists_do_not_overflow_or_hang() {
        let mut content = String::new();
        for level in 0..20 {
            content.push_str(&"  ".repeat(level));
            content.push_str(&format!("- level {level} with some text\n"));
        }
        for width in [1u16, 5, 10] {
            let doc = render_width(&content, width);
            assert!(!doc.lines.is_empty(), "empty output at width {}", width);
            assert_all_lines_fit(&doc, width);
            let compact: String = doc.lines.iter().map(line_text).collect();
            assert!(compact.contains('•'), "{}", compact);
        }
    }

    #[test]
    fn test_h1_rule_and_horizontal_rule_fit_with_prefixes() {
        let content = "> > > > > # Heading\n>\n> > > > > ---\n";
        for width in 1..=12u16 {
            let doc = render_width(content, width);
            assert_all_lines_fit(&doc, width);
        }
        let doc = render_width("# Heading\n", 1);
        assert_all_lines_fit(&doc, 1);
        assert!(doc.lines.iter().any(|line| line_text(line).contains('─')));
    }

    #[test]
    fn test_yaml_frontmatter_empty_long_cjk_control_and_indices() {
        for width in [1u16, 8, 15, 40] {
            let doc = render_width("---\n---\n\nBody\n", width);
            assert_all_lines_fit(&doc, width);
            if width >= 4 {
                assert!(all_text(&doc).contains("Body"));
            }
        }
        let long_cjk = concat!(
            "---\n",
            "title: 日本語のとても長いタイトルですこれはさらに長い説明です\n",
            "---\n\n",
            "# After\n\n",
            "alpha beta gamma delta epsilon zeta [link](https://x) and ![pic](p.png)\n",
        );
        for width in [8u16, 15, 20, 40, 80] {
            let doc = render_width(long_cjk, width);
            assert_all_lines_fit(&doc, width);
            assert_eq!(doc.headings.len(), 1);
            assert_eq!(doc.headings[0].title, "After");
            let heading_line = doc
                .lines
                .iter()
                .position(|line| line_text(line).contains("After"))
                .expect("heading line");
            assert_eq!(doc.headings[0].line_index, heading_line);
            assert_eq!(doc.links.len(), 1);
            let link = &doc.links[0];
            assert_eq!(link.label, "link");
            assert_eq!(link.target, "https://x");
            let link_line = doc
                .lines
                .iter()
                .position(|line| line_text(line).contains("link"))
                .expect("link line");
            assert_eq!(link.line_index, link_line);
            assert!(line_text(&doc.lines[link.line_index]).contains("link"));
            assert!((link.col_end as usize) <= line_text(&doc.lines[link.line_index]).width());
            assert_eq!(doc.images.len(), 1);
            let image = &doc.images[0];
            assert_eq!(image.alt, "pic");
            assert_eq!(image.target, "p.png");
            let image_line = doc
                .lines
                .iter()
                .position(|line| line_text(line).contains("[Image:"))
                .expect("image line");
            assert_eq!(image.line_index, image_line);
            assert!(line_text(&doc.lines[image.line_index]).contains("[Image:"));
            assert!(all_text(&doc).contains("pic]"));
            if width >= 20 {
                let bottom = doc
                    .lines
                    .iter()
                    .position(|line| line_text(line).contains('└'))
                    .expect("frontmatter bottom border");
                assert!(bottom >= 2, "frontmatter should wrap: {:?}", doc.lines);
                assert!(heading_line > bottom);
            }
        }
        let control = render_width("---\ntitle: a\tb\x1b[31mred\x07\n---\n\nBody\n", 40);
        assert_document_sanitized(&control);
        let text = all_text(&control);
        assert!(text.contains("a    b[31mred"), "{}", text);
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\x07'));
    }
}
