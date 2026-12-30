use std::ops::Range;

use gpui::{
    AnyElement, App, FontStyle, FontWeight, HighlightStyle, InteractiveText, StrikethroughStyle,
    StyledText, UnderlineStyle, Window, div, prelude::*, px, relative,
};

use crate::theme::SolarTheme;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineDoc {
    pub text: String,
    pub spans: Vec<StyledSpan>,
}

impl InlineDoc {
    fn new() -> Self {
        Self {
            text: String::new(),
            spans: Vec::new(),
        }
    }

    fn push(
        &mut self,
        segment: &str,
        bold: bool,
        italic: bool,
        code: bool,
        strike: bool,
        link: Option<&str>,
    ) {
        if segment.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(segment);
        let end = self.text.len();
        if !bold && !italic && !code && !strike && link.is_none() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.range.end == start
            && last.bold == bold
            && last.italic == italic
            && last.code == code
            && last.strike == strike
            && last.link.as_deref() == link
        {
            last.range.end = end;
            return;
        }
        self.spans.push(StyledSpan {
            range: start..end,
            bold,
            italic,
            code,
            strike,
            link: link.map(ToOwned::to_owned),
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub indent: usize,
    pub marker: Option<usize>,
    pub checked: Option<bool>,
    pub content: InlineDoc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading { level: u8, content: InlineDoc },
    Paragraph(InlineDoc),
    BulletList(Vec<ListItem>),
    OrderedList { start: usize, items: Vec<ListItem> },
    CodeBlock { lang: Option<String>, code: String },
    Blockquote(Vec<MarkdownBlock>),
    Table { headers: Vec<InlineDoc>, rows: Vec<Vec<InlineDoc>> },
    HorizontalRule,
}

/// Converts HTML fragments to clean Markdown/prose while preserving fenced code blocks,
/// decoding HTML entities, and leaving math inequalities like `< $1,000` untouched.
pub fn sanitize_html_to_markdown(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;
    let mut prose_buf = String::new();

    for line in normalized.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some((fc, fl)) = parse_fence_marker(trimmed) {
            if !in_fence {
                if !prose_buf.is_empty() {
                    out.push_str(&clean_html_prose(&prose_buf));
                    prose_buf.clear();
                }
                in_fence = true;
                fence_char = fc;
                fence_len = fl;
                out.push_str(line);
                continue;
            } else if fc == fence_char && fl >= fence_len && trimmed[fl..].trim().is_empty() {
                in_fence = false;
                out.push_str(line);
                continue;
            }
        }
        if in_fence {
            out.push_str(line);
        } else {
            prose_buf.push_str(line);
        }
    }

    if !prose_buf.is_empty() {
        out.push_str(&clean_html_prose(&prose_buf));
    }

    collapse_blank_lines(&out)
}

fn parse_fence_marker(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    (count >= 3).then_some((first, count))
}

fn clean_html_prose(input: &str) -> String {
    // 1. Strip HTML comments and <script>/<style> blocks.
    let without_comments = strip_delimited_ci(input, "<!--", "-->");
    let without_scripts = strip_tag_block_ci(&without_comments, "script");
    let without_styles = strip_tag_block_ci(&without_scripts, "style");

    // 2. Convert <a href="...">label</a> to Markdown links before stripping remaining tags.
    let with_links = convert_html_anchors(&without_styles);

    // 3. Walk tags cleanly, converting structural/formatting HTML to Markdown and stripping the rest.
    let mut out = String::with_capacity(with_links.len());
    let bytes = with_links.as_bytes();
    let mut i = 0usize;
    let mut in_inline_code = false;

    while i < bytes.len() {
        let ch = with_links[i..].chars().next().unwrap();
        if ch == '`' {
            in_inline_code = !in_inline_code;
            out.push('`');
            i += 1;
            continue;
        }
        if !in_inline_code
            && ch == '<'
            && let Some((tag_end, is_close, tag_name)) = parse_html_tag(&with_links[i..])
        {
            match tag_name.as_str() {
                "h1" => out.push_str(if is_close { "\n\n" } else { "\n\n# " }),
                "h2" => out.push_str(if is_close { "\n\n" } else { "\n\n## " }),
                "h3" => out.push_str(if is_close { "\n\n" } else { "\n\n### " }),
                "h4" => out.push_str(if is_close { "\n\n" } else { "\n\n#### " }),
                "h5" => out.push_str(if is_close { "\n\n" } else { "\n\n##### " }),
                "h6" => out.push_str(if is_close { "\n\n" } else { "\n\n###### " }),
                "br" => out.push('\n'),
                "p" | "div" | "section" | "article" | "header" | "footer" | "main" => {
                    out.push_str("\n\n");
                }
                "hr" => out.push_str("\n\n---\n\n"),
                "li" => {
                    if !is_close {
                        out.push_str("\n- ");
                    }
                }
                "ul" | "ol" => out.push('\n'),
                "blockquote" => out.push_str(if is_close { "\n\n" } else { "\n> " }),
                "strong" | "b" => out.push_str("**"),
                "em" | "i" => out.push('*'),
                "del" | "s" | "strike" => out.push_str("~~"),
                "code" => out.push('`'),
                "pre" => out.push_str("\n```\n"),
                _ => {
                    // Strip any other HTML tag cleanly (span, img, svg, table tags, etc.)
                }
            }
            i += tag_end;
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }

    decode_html_entities(&out)
}

fn strip_delimited_ci(input: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
        if let Some(end) = after.find(close) {
            rest = &after[end + close.len()..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn strip_tag_block_ci(input: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;

    while let Some(rel_start) = lower[pos..].find(&open_pat) {
        let start = pos + rel_start;
        let after_name = start + open_pat.len();
        let valid_boundary = lower[after_name..]
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_ascii_whitespace() || c == '/');
        if !valid_boundary {
            out.push_str(&input[pos..after_name]);
            pos = after_name;
            continue;
        }
        out.push_str(&input[pos..start]);
        if let Some(rel_close) = lower[after_name..].find(&close_pat) {
            pos = after_name + rel_close + close_pat.len();
        } else {
            return out;
        }
    }
    out.push_str(&input[pos..]);
    out
}

fn convert_html_anchors(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;

    while let Some(rel_start) = lower[pos..].find("<a") {
        let start = pos + rel_start;
        let after_a = start + 2;
        let next_ok = lower[after_a..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_whitespace() || c == '>');
        if !next_ok {
            out.push_str(&input[pos..after_a]);
            pos = after_a;
            continue;
        }
        let Some(open_end_rel) = input[start..].find('>') else {
            break;
        };
        let open_end = start + open_end_rel + 1;
        let open_tag = &input[start..open_end];
        let Some(close_rel) = lower[open_end..].find("</a>") else {
            out.push_str(&input[pos..open_end]);
            pos = open_end;
            continue;
        };
        let close_start = open_end + close_rel;
        let inner = &input[open_end..close_start];
        out.push_str(&input[pos..start]);
        if let Some(href) = extract_href_attr(open_tag) {
            let label = inner.trim();
            if label.is_empty() {
                out.push_str(&href);
            } else {
                out.push('[');
                out.push_str(label);
                out.push_str("](");
                out.push_str(&href);
                out.push(')');
            }
        } else {
            out.push_str(inner);
        }
        pos = close_start + 4;
    }
    out.push_str(&input[pos..]);
    out
}

fn extract_href_attr(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let idx = lower.find("href")?;
    let mut rest = tag[idx + 4..].trim_start();
    rest = rest.strip_prefix('=')?.trim_start();
    let value = if let Some(after_q) = rest.strip_prefix('"') {
        let end = after_q.find('"')?;
        &after_q[..end]
    } else if let Some(after_q) = rest.strip_prefix('\'') {
        let end = after_q.find('\'')?;
        &after_q[..end]
    } else {
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(rest.len());
        &rest[..end]
    };
    let clean = decode_html_entities(value.trim());
    if clean.starts_with("http://") || clean.starts_with("https://") {
        Some(clean)
    } else {
        None
    }
}

/// Parses an HTML tag starting at byte 0 (`<...>`).
/// Strictly requires `[/?!]?[A-Za-z]` so `< $1,000` or `x < 5` are never treated as HTML tags.
fn parse_html_tag(slice: &str) -> Option<(usize, bool, String)> {
    let mut chars = slice.char_indices();
    let (_, first) = chars.next()?;
    if first != '<' {
        return None;
    }
    let mut is_close = false;
    let (mut name_start, mut c) = chars.next()?;
    if c == '/' {
        is_close = true;
        let next = chars.next()?;
        name_start = next.0;
        c = next.1;
    } else if c == '!' {
        let next = chars.next()?;
        name_start = next.0;
        c = next.1;
    }
    if !c.is_ascii_alphabetic() {
        return None;
    }
    let mut name_end = name_start + c.len_utf8();
    let mut after_name_sep = false;
    let mut quote: Option<char> = None;

    for (idx, ch) in chars {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        if !after_name_sep {
            if ch.is_ascii_alphanumeric() || ch == ':' || ch == '_' || ch == '-' {
                name_end = idx + ch.len_utf8();
                continue;
            }
            if ch == '>' {
                let name = slice[name_start..name_end].to_ascii_lowercase();
                return Some((idx + 1, is_close, name));
            }
            if ch.is_ascii_whitespace() || ch == '/' {
                after_name_sep = true;
                continue;
            }
            return None;
        } else {
            if ch == '"' || ch == '\'' {
                quote = Some(ch);
            } else if ch == '<' {
                return None;
            } else if ch == '>' {
                let name = slice[name_start..name_end].to_ascii_lowercase();
                return Some((idx + 1, is_close, name));
            }
        }
    }
    None
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&s| s <= 12) {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some("&".to_owned()),
                "lt" => Some("<".to_owned()),
                "gt" => Some(">".to_owned()),
                "quot" => Some("\"".to_owned()),
                "apos" | "#39" => Some("'".to_owned()),
                "nbsp" => Some(" ".to_owned()),
                "mdash" => Some("—".to_owned()),
                "ndash" => Some("–".to_owned()),
                "hellip" => Some("…".to_owned()),
                "bull" => Some("•".to_owned()),
                "times" => Some("×".to_owned()),
                "copy" => Some("©".to_owned()),
                "trade" => Some("™".to_owned()),
                "reg" => Some("®".to_owned()),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(val) = decoded {
                out.push_str(&val);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blanks = 0usize;
    for line in input.split('\n') {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks <= 1 {
                out.push('\n');
            }
        } else {
            blanks = 0;
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_owned()
}

pub fn parse_markdown(raw: &str) -> Vec<MarkdownBlock> {
    let clean = sanitize_html_to_markdown(raw);
    parse_markdown_lines(&clean.lines().collect::<Vec<_>>())
}

fn parse_markdown_lines(lines: &[&str]) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block
        if let Some((fc, fl)) = parse_fence_marker(trimmed) {
            let lang_str = trimmed[fl..].trim();
            let lang = (!lang_str.is_empty()).then(|| lang_str.to_owned());
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                let close_trimmed = lines[i].trim_start();
                if let Some((cfc, cfl)) = parse_fence_marker(close_trimmed)
                    && cfc == fc
                    && cfl >= fl
                    && close_trimmed[cfl..].trim().is_empty()
                {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(MarkdownBlock::CodeBlock {
                lang,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // Horizontal rule
        if is_horizontal_rule(trimmed) {
            blocks.push(MarkdownBlock::HorizontalRule);
            i += 1;
            continue;
        }

        // ATX Heading
        if let Some((level, text)) = parse_atx_heading(trimmed) {
            blocks.push(MarkdownBlock::Heading {
                level,
                content: parse_inline(text),
            });
            i += 1;
            continue;
        }

        // GFM Table (header row + |---| separator)
        if i + 1 < lines.len() && line.contains('|') && is_table_separator(lines[i + 1]) {
            let headers = split_table_row(line)
                .into_iter()
                .map(|c| parse_inline(c))
                .collect();
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() && lines[i].contains('|') {
                rows.push(
                    split_table_row(lines[i])
                        .into_iter()
                        .map(|c| parse_inline(c))
                        .collect(),
                );
                i += 1;
            }
            blocks.push(MarkdownBlock::Table { headers, rows });
            continue;
        }

        // Blockquote
        if trimmed.starts_with('>') {
            let mut q_lines = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let s = lines[i].trim_start().strip_prefix('>').unwrap_or("");
                let s = s.strip_prefix(' ').unwrap_or(s);
                q_lines.push(s);
                i += 1;
            }
            blocks.push(MarkdownBlock::Blockquote(parse_markdown_lines(&q_lines)));
            continue;
        }

        // Bullet list
        if parse_bullet_item(line).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                if let Some((indent, checked, text)) = parse_bullet_item(lines[i]) {
                    items.push(ListItem {
                        indent,
                        marker: None,
                        checked,
                        content: parse_inline(text),
                    });
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MarkdownBlock::BulletList(items));
            continue;
        }

        // Ordered list
        if let Some((first_indent, first_num, _)) = parse_ordered_item(line) {
            let mut items = Vec::new();
            let mut expected = first_num;
            while i < lines.len() {
                if let Some((indent, num, text)) = parse_ordered_item(lines[i]) {
                    let display_num = if indent == first_indent {
                        let d = expected;
                        expected = expected.saturating_add(1);
                        d
                    } else {
                        num
                    };
                    items.push(ListItem {
                        indent,
                        marker: Some(display_num),
                        checked: None,
                        content: parse_inline(text),
                    });
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MarkdownBlock::OrderedList {
                start: first_num,
                items,
            });
            continue;
        }

        // Setext heading
        if i + 1 < lines.len() {
            let next_t = lines[i + 1].trim();
            if next_t.len() >= 3 && next_t.chars().all(|c| c == '=') {
                blocks.push(MarkdownBlock::Heading {
                    level: 1,
                    content: parse_inline(trimmed),
                });
                i += 2;
                continue;
            }
            if next_t.len() >= 3 && next_t.chars().all(|c| c == '-') {
                blocks.push(MarkdownBlock::Heading {
                    level: 2,
                    content: parse_inline(trimmed),
                });
                i += 2;
                continue;
            }
        }

        // Paragraph: collect contiguous prose lines until blank or next block starter
        let mut p_lines = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let nxt = lines[i];
            let nxt_t = nxt.trim();
            if nxt_t.is_empty()
                || parse_fence_marker(nxt_t).is_some()
                || is_horizontal_rule(nxt_t)
                || parse_atx_heading(nxt_t).is_some()
                || nxt_t.starts_with('>')
                || parse_bullet_item(nxt).is_some()
                || parse_ordered_item(nxt).is_some()
                || (i + 1 < lines.len() && nxt.contains('|') && is_table_separator(lines[i + 1]))
            {
                break;
            }
            p_lines.push(nxt_t);
            i += 1;
        }
        blocks.push(MarkdownBlock::Paragraph(parse_inline(&p_lines.join(" "))));
    }

    blocks
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let stripped: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if stripped.len() < 3 {
        return false;
    }
    let first = stripped.chars().next().unwrap();
    matches!(first, '-' | '*' | '_') && stripped.chars().all(|c| c == first)
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, &str)> {
    let level = trimmed.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.starts_with(' ') && !rest.is_empty() {
        return None;
    }
    let cleaned = rest.trim().trim_end_matches('#').trim();
    Some((level as u8, cleaned))
}

fn leading_indent_level(line: &str) -> usize {
    let spaces = line
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .map(|c| if c == '\t' { 2 } else { 1 })
        .sum::<usize>();
    (spaces / 2).min(4)
}

fn parse_bullet_item(line: &str) -> Option<(usize, Option<bool>, &str)> {
    let indent = leading_indent_level(line);
    let trimmed = line.trim_start();
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    if let Some(after) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        return Some((indent, Some(true), after.trim()));
    }
    if let Some(after) = rest.strip_prefix("[ ] ") {
        return Some((indent, Some(false), after.trim()));
    }
    Some((indent, None, rest.trim()))
}

fn parse_ordered_item(line: &str) -> Option<(usize, usize, &str)> {
    let indent = leading_indent_level(line);
    let trimmed = line.trim_start();
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 4 {
        return None;
    }
    let after = &trimmed[digits..];
    let rest = after.strip_prefix(". ").or_else(|| after.strip_prefix(") "))?;
    let num = trimmed[..digits].parse::<usize>().ok()?;
    Some((indent, num, rest.trim()))
}

fn is_table_separator(line: &str) -> bool {
    let cells = split_table_row(line);
    !cells.is_empty()
        && line.contains('|')
        && cells.iter().all(|c| {
            let t = c.trim().trim_matches(':');
            !t.is_empty() && t.chars().all(|ch| ch == '-')
        })
}

fn split_table_row(line: &str) -> Vec<&str> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed.split('|').map(str::trim).collect()
}

/// Parses inline Markdown sequentially so `spans` are guaranteed sorted, non-overlapping,
/// non-empty, and aligned to valid UTF-8 char boundaries for GPUI `StyledText`.
pub fn parse_inline(src: &str) -> InlineDoc {
    let mut doc = InlineDoc::new();
    parse_inline_into(src, false, false, false, None, &mut doc);
    doc
}

fn parse_inline_into(
    src: &str,
    bold: bool,
    italic: bool,
    strike: bool,
    link: Option<&str>,
    doc: &mut InlineDoc,
) {
    let mut i = 0usize;
    let len = src.len();

    while i < len {
        let rest = &src[i..];

        // Backslash escape
        if let Some(after_slash) = rest.strip_prefix('\\')
            && let Some(escaped) = after_slash.chars().next()
            && matches!(
                escaped,
                '\\' | '*' | '_' | '`' | '[' | ']' | '(' | ')' | '~' | '#' | '>' | '-'
            )
        {
            let mut buf = [0u8; 4];
            doc.push(escaped.encode_utf8(&mut buf), bold, italic, false, strike, link);
            i += 1 + escaped.len_utf8();
            continue;
        }

        // Inline code `...`
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            let code_txt = &rest[1..1 + end];
            doc.push(code_txt, bold, italic, true, strike, link);
            i += 2 + end;
            continue;
        }

        // Image ![alt](url) -> clean alt text
        if rest.starts_with("![")
            && let Some(alt_end) = rest[2..].find("](")
        {
            let after_alt = &rest[2 + alt_end + 2..];
            if let Some(url_end) = after_alt.find(')') {
                let alt = &rest[2..2 + alt_end];
                if !alt.is_empty() {
                    doc.push(alt, bold, italic, false, strike, link);
                }
                i += 2 + alt_end + 2 + url_end + 1;
                continue;
            }
        }

        // Link [label](url)
        if rest.starts_with('[')
            && link.is_none()
            && let Some((label, url, consumed)) = parse_md_link(rest)
        {
            let safe_url = if url.starts_with("http://") || url.starts_with("https://") {
                Some(url)
            } else {
                None
            };
            parse_inline_into(label, bold, italic, strike, safe_url, doc);
            i += consumed;
            continue;
        }

        // Bare http(s) autolink
        if link.is_none()
            && (rest.starts_with("https://") || rest.starts_with("http://"))
            && (i == 0 || src[..i].ends_with(|c: char| c.is_whitespace() || c == '('))
        {
            let raw_len = rest
                .find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"')
                .unwrap_or(rest.len());
            let mut url = &rest[..raw_len];
            while url.ends_with(|c: char| matches!(c, '.' | ',' | ';' | ':' | ')' | ']')) {
                url = &url[..url.len() - 1];
            }
            if url.len() > "https://x".len() {
                doc.push(url, bold, italic, false, strike, Some(url));
                i += url.len();
                continue;
            }
        }

        // Bold + italic ***...***
        if rest.starts_with("***")
            && let Some(end) = find_closing_delim(&rest[3..], "***")
            && end > 0
        {
            parse_inline_into(&rest[3..3 + end], true, true, strike, link, doc);
            i += 3 + end + 3;
            continue;
        }

        // Bold **...**
        if rest.starts_with("**")
            && let Some(end) = find_closing_delim(&rest[2..], "**")
            && end > 0
        {
            parse_inline_into(&rest[2..2 + end], true, italic, strike, link, doc);
            i += 2 + end + 2;
            continue;
        }

        // Bold __...__ (word-boundary safe)
        if rest.starts_with("__")
            && !is_word_char_before(src, i)
            && let Some(end) = find_closing_delim(&rest[2..], "__")
            && end > 0
            && !is_word_char_after(rest, 2 + end + 2)
        {
            parse_inline_into(&rest[2..2 + end], true, italic, strike, link, doc);
            i += 2 + end + 2;
            continue;
        }

        // Strikethrough ~~...~~
        if rest.starts_with("~~")
            && let Some(end) = find_closing_delim(&rest[2..], "~~")
            && end > 0
        {
            parse_inline_into(&rest[2..2 + end], bold, italic, true, link, doc);
            i += 2 + end + 2;
            continue;
        }

        // Italic *...*
        if rest.starts_with('*')
            && !rest.starts_with("* ")
            && !rest.starts_with("**")
            && let Some(end) = find_single_delim(&rest[1..], '*')
            && end > 0
        {
            parse_inline_into(&rest[1..1 + end], bold, true, strike, link, doc);
            i += 1 + end + 1;
            continue;
        }

        // Italic _..._ (word-boundary safe so snake_case stays intact)
        if rest.starts_with('_')
            && !is_word_char_before(src, i)
            && !rest.starts_with("_ ")
            && !rest.starts_with("__")
            && let Some(end) = find_single_delim(&rest[1..], '_')
            && end > 0
            && !is_word_char_after(rest, 1 + end + 1)
        {
            parse_inline_into(&rest[1..1 + end], bold, true, strike, link, doc);
            i += 1 + end + 1;
            continue;
        }

        // Regular UTF-8 char
        let ch = rest.chars().next().unwrap();
        let mut buf = [0u8; 4];
        doc.push(ch.encode_utf8(&mut buf), bold, italic, false, strike, link);
        i += ch.len_utf8();
    }
}

fn parse_md_link(rest: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0usize;
    let mut close_bracket = None;
    for (idx, ch) in rest.char_indices() {
        if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                close_bracket = Some(idx);
                break;
            }
        }
    }
    let cb = close_bracket?;
    let after = &rest[cb + 1..];
    if !after.starts_with('(') {
        return None;
    }
    let close_paren = after[1..].find(')')?;
    let label = &rest[1..cb];
    let url = after[1..1 + close_paren].trim();
    Some((label, url, cb + 1 + 1 + close_paren + 1))
}

fn find_closing_delim(haystack: &str, delim: &str) -> Option<usize> {
    let mut pos = 0usize;
    while let Some(rel) = haystack[pos..].find(delim) {
        let idx = pos + rel;
        let preceded_by_ws = haystack[..idx].ends_with(char::is_whitespace);
        if !preceded_by_ws {
            return Some(idx);
        }
        pos = idx + delim.len();
    }
    None
}

fn find_single_delim(haystack: &str, delim: char) -> Option<usize> {
    let bytes = haystack.as_bytes();
    for (idx, ch) in haystack.char_indices() {
        if ch == delim {
            let prev_ws = haystack[..idx].ends_with(char::is_whitespace);
            let next_same = bytes.get(idx + 1).copied() == Some(delim as u8);
            if !prev_ws && !next_same {
                return Some(idx);
            }
        }
    }
    None
}

fn is_word_char_before(src: &str, idx: usize) -> bool {
    src[..idx]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric())
}

fn is_word_char_after(rest: &str, idx: usize) -> bool {
    rest.get(idx..)
        .and_then(|s| s.chars().next())
        .is_some_and(|c| c.is_alphanumeric())
}

fn render_inline(
    elem_id: (usize, usize),
    doc: InlineDoc,
    theme: SolarTheme,
    base_weight: FontWeight,
    on_link: &(impl Fn(String, &mut Window, &mut App) + Clone + 'static),
) -> AnyElement {
    if doc.spans.is_empty() {
        return div().child(doc.text).into_any_element();
    }

    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(doc.spans.len());
    let mut link_ranges: Vec<Range<usize>> = Vec::new();
    let mut link_urls: Vec<String> = Vec::new();

    for span in doc.spans {
        let mut hs = HighlightStyle::default();
        if span.bold {
            hs.font_weight = Some(if base_weight == FontWeight::BOLD {
                FontWeight::EXTRA_BOLD
            } else {
                FontWeight::SEMIBOLD
            });
        }
        if span.italic {
            hs.font_style = Some(FontStyle::Italic);
        }
        if span.code {
            hs.background_color = Some(theme.input_bg);
            hs.color = Some(theme.accent_text);
        }
        if span.strike {
            hs.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.text_muted),
            });
        }
        if let Some(url) = span.link {
            hs.color = Some(theme.accent);
            hs.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.accent),
                wavy: false,
            });
            link_ranges.push(span.range.clone());
            link_urls.push(url);
        }
        highlights.push((span.range, hs));
    }

    let styled = StyledText::new(doc.text).with_highlights(highlights);
    if link_ranges.is_empty() {
        return styled.into_any_element();
    }

    let cb = on_link.clone();
    let eid = ("md-link", elem_id.0.wrapping_mul(100_000).wrapping_add(elem_id.1));
    InteractiveText::new(eid, styled)
        .on_click(link_ranges, move |range_idx, window, cx| {
            if let Some(url) = link_urls.get(range_idx) {
                cb(url.clone(), window, cx);
            }
        })
        .into_any_element()
}

pub fn render_markdown_document(
    id_prefix: usize,
    raw: &str,
    theme: SolarTheme,
    on_link: impl Fn(String, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let blocks = parse_markdown(raw);
    let mut seq = 0usize;
    let rendered = render_blocks(id_prefix, &mut seq, blocks, theme, &on_link);
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(8.0))
        .text_color(theme.text_primary)
        .children(rendered)
        .into_any_element()
}

fn render_blocks(
    id_prefix: usize,
    seq: &mut usize,
    blocks: Vec<MarkdownBlock>,
    theme: SolarTheme,
    on_link: &(impl Fn(String, &mut Window, &mut App) + Clone + 'static),
) -> Vec<AnyElement> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        let bid = *seq;
        *seq += 1;
        let el = match block {
            MarkdownBlock::Heading { level, content } => {
                let (size_px, weight, color) = match level {
                    1 => (15.5, FontWeight::BOLD, theme.text_primary),
                    2 => (14.0, FontWeight::SEMIBOLD, theme.text_primary),
                    3 => (13.0, FontWeight::SEMIBOLD, theme.text_primary),
                    _ => (12.0, FontWeight::SEMIBOLD, theme.text_secondary),
                };
                div()
                    .w_full()
                    .min_w_0()
                    .pt(px(if bid == 0 { 0.0 } else { 3.0 }))
                    .text_size(px(size_px))
                    .line_height(relative(1.32))
                    .font_weight(weight)
                    .text_color(color)
                    .child(render_inline((id_prefix, bid), content, theme, weight, on_link))
                    .into_any_element()
            }
            MarkdownBlock::Paragraph(content) => div()
                .w_full()
                .min_w_0()
                .text_size(px(12.5))
                .line_height(relative(1.52))
                .text_color(theme.text_primary)
                .child(render_inline(
                    (id_prefix, bid),
                    content,
                    theme,
                    FontWeight::NORMAL,
                    on_link,
                ))
                .into_any_element(),
            MarkdownBlock::BulletList(items) | MarkdownBlock::OrderedList { items, .. } => div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(5.0))
                .children(items.into_iter().enumerate().map(|(li_idx, item)| {
                    let marker_el = if let Some(checked) = item.checked {
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(if checked {
                                theme.success
                            } else {
                                theme.text_muted
                            })
                            .child(if checked { "✓" } else { "○" })
                    } else if let Some(num) = item.marker {
                        div()
                            .min_w(px(16.0))
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(theme.text_muted)
                            .child(format!("{num}."))
                    } else {
                        div()
                            .w(px(11.0))
                            .flex_shrink_0()
                            .text_size(px(12.5))
                            .text_color(theme.accent)
                            .child("•")
                    };
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .w_full()
                        .min_w_0()
                        .pl(px(12.0 * item.indent as f32))
                        .gap(px(5.0))
                        .child(marker_el)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .line_height(relative(1.5))
                                .text_color(theme.text_primary)
                                .child(render_inline(
                                    (id_prefix, bid * 1000 + li_idx + 1),
                                    item.content,
                                    theme,
                                    FontWeight::NORMAL,
                                    on_link,
                                )),
                        )
                }))
                .into_any_element(),
            MarkdownBlock::CodeBlock { lang, code } => div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .rounded(theme.radius_md())
                .bg(theme.input_bg)
                .border_1()
                .border_color(theme.border_subtle)
                .overflow_hidden()
                .when_some(lang, |el, l| {
                    el.child(
                        div()
                            .px(px(10.0))
                            .py(px(4.0))
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child(l),
                    )
                })
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .font_family(code_font_family())
                        .text_size(px(11.0))
                        .line_height(relative(1.45))
                        .text_color(theme.text_primary)
                        .child(code),
                )
                .into_any_element(),
            MarkdownBlock::Blockquote(inner) => {
                let inner_els = render_blocks(id_prefix, seq, inner, theme, on_link);
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .pl(px(10.0))
                    .py(px(2.0))
                    .gap(px(4.0))
                    .border_l_2()
                    .border_color(theme.accent)
                    .text_color(theme.text_secondary)
                    .children(inner_els)
                    .into_any_element()
            }
            MarkdownBlock::Table { headers, rows } => {
                let col_count = headers.len().max(1);
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .rounded(theme.radius_md())
                    .border_1()
                    .border_color(theme.border_subtle)
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .w_full()
                            .bg(theme.input_bg)
                            .px(px(8.0))
                            .py(px(6.0))
                            .gap(px(6.0))
                            .children(headers.into_iter().enumerate().map(|(c_idx, h)| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(render_inline(
                                        (id_prefix, bid * 1000 + c_idx + 1),
                                        h,
                                        theme,
                                        FontWeight::SEMIBOLD,
                                        on_link,
                                    ))
                            })),
                    )
                    .children(rows.into_iter().enumerate().map(|(r_idx, row)| {
                        div()
                            .flex()
                            .flex_row()
                            .w_full()
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .px(px(8.0))
                            .py(px(5.0))
                            .gap(px(6.0))
                            .children((0..col_count).map(|c_idx| {
                                let cell = row
                                    .get(c_idx)
                                    .cloned()
                                    .unwrap_or_else(InlineDoc::new);
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.0))
                                    .line_height(relative(1.4))
                                    .text_color(theme.text_secondary)
                                    .child(render_inline(
                                        (id_prefix, bid * 10000 + r_idx * 100 + c_idx + 1),
                                        cell,
                                        theme,
                                        FontWeight::NORMAL,
                                        on_link,
                                    ))
                            }))
                    }))
                    .into_any_element()
            }
            MarkdownBlock::HorizontalRule => div()
                .h(px(1.0))
                .w_full()
                .my(px(2.0))
                .bg(theme.border_subtle)
                .into_any_element(),
        };
        out.push(el);
    }
    out
}

fn code_font_family() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(target_os = "linux")]
    {
        static FONT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        FONT.get_or_init(|| {
            if let Ok(out) = std::process::Command::new("fc-match")
                .args(["--format=%{family}", "monospace"])
                .output()
                && out.status.success()
            {
                let raw = String::from_utf8_lossy(&out.stdout);
                if let Some(fam) = raw.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
                    return fam.to_owned();
                }
            }
            "DejaVu Sans Mono".to_owned()
        })
        .as_str()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        "monospace"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_html_tags_and_decodes_entities_while_preserving_math_and_code() {
        let input = "<!-- comment --><script>alert(1)</script><h2>Top &amp; Best</h2><p>Pick a <strong>printer</strong> under &lt;$1,000&gt; or visit <a href=\"https://example.com\">Example</a>.<br><span>Clean prose.</span></p>```html\n<div class=\"keep\">ok</div>\n```";
        let out = sanitize_html_to_markdown(input);
        assert!(!out.contains("<script"));
        assert!(!out.contains("<!--"));
        assert!(!out.contains("<span>"));
        assert!(!out.contains("<strong>"));
        assert!(out.contains("## Top & Best"));
        assert!(out.contains("**printer**"));
        assert!(out.contains("[Example](https://example.com)"));
        assert!(out.contains("Clean prose."));
        assert!(out.contains("<div class=\"keep\">ok</div>"));
    }

    #[test]
    fn parses_headings_paragraphs_lists_quotes_tables_and_code_blocks() {
        let md = "# Title\nFirst line\nsecond line.\n- [x] Done item\n- Regular item\n1. First\n2. Second\n> Wise note\n| Model | Price |\n| --- | --- |\n| P2S | $779 |\n```rust\nlet x = 1;\n```\n---";
        let blocks = parse_markdown(md);
        assert!(matches!(blocks[0], MarkdownBlock::Heading { level: 1, .. }));
        assert!(matches!(blocks[1], MarkdownBlock::Paragraph(_)));
        assert!(matches!(blocks[2], MarkdownBlock::BulletList(ref items) if items.len() == 2 && items[0].checked == Some(true)));
        assert!(matches!(blocks[3], MarkdownBlock::OrderedList { start: 1, ref items } if items.len() == 2));
        assert!(matches!(blocks[4], MarkdownBlock::Blockquote(_)));
        assert!(matches!(blocks[5], MarkdownBlock::Table { ref headers, ref rows } if headers.len() == 2 && rows.len() == 1));
        assert!(matches!(blocks[6], MarkdownBlock::CodeBlock { ref lang, .. } if lang.as_deref() == Some("rust")));
        assert!(matches!(blocks[7], MarkdownBlock::HorizontalRule));
    }

    #[test]
    fn parses_inline_formatting_with_sorted_non_overlapping_utf8_spans() {
        let doc = parse_inline(
            "Use **Bambu Lab** for *crisp* prints, `600 mm/s`, ~~old~~, ***pro***, and [Amazon](https://amazon.com/dp/B0FT818HCH) — élan!",
        );
        assert!(doc.text.contains("Bambu Lab"));
        assert!(doc.text.contains("600 mm/s"));
        assert!(doc.text.contains("Amazon"));
        assert!(doc.text.contains("élan!"));
        let mut prev_end = 0usize;
        for span in &doc.spans {
            assert!(span.range.start >= prev_end, "spans must not overlap");
            assert!(span.range.start < span.range.end, "spans must be non-empty");
            assert!(doc.text.is_char_boundary(span.range.start));
            assert!(doc.text.is_char_boundary(span.range.end));
            prev_end = span.range.end;
        }
        assert!(doc.spans.iter().any(|s| s.bold));
        assert!(doc.spans.iter().any(|s| s.italic));
        assert!(doc.spans.iter().any(|s| s.code));
        assert!(doc.spans.iter().any(|s| s.strike));
        assert!(doc.spans.iter().any(|s| s.link.as_deref() == Some("https://amazon.com/dp/B0FT818HCH")));
    }

    #[test]
    fn preserves_snake_case_and_less_than_price_expressions() {
        let raw = "Top pick under < $1,000 when x < 5 using snake_case_name.";
        let clean = sanitize_html_to_markdown(raw);
        assert_eq!(clean, raw);
        let doc = parse_inline(&clean);
        assert_eq!(doc.text, raw);
        assert!(doc.spans.is_empty());
    }
}
