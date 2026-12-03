use std::time::{Duration, Instant};

use teloxide::prelude::*;
use teloxide::types::{MessageId, ParseMode, ThreadId};
use teloxide::RequestError;

use crate::agent::AgentEvent;

const TELEGRAM_MAX_UTF16_UNITS: usize = 4096;
// Sisakan ruang untuk tag HTML (<b>, <code>, &amp;) agar hasil konversi tetap <= 4096 UTF-16 unit.
const STREAM_ROLLOVER_UTF16_UNITS: usize = 3400;

pub struct TelegramStreamSink {
    bot: Bot,
    chat_id: ChatId,
    thread_id: Option<ThreadId>,
    active_message_id: MessageId,
    buffer: String,
    last_sent_text: String,
    last_edit: Instant,
    debounce: Duration,
    think_filter: ThinkTagFilter,
    finished: bool,
}

impl TelegramStreamSink {
    pub async fn start(
        bot: Bot,
        chat_id: ChatId,
        thread_id: Option<ThreadId>,
        debounce_ms: u64,
    ) -> Result<Self, RequestError> {
        let mut req = bot.send_message(chat_id, "Memproses...");
        if let Some(tid) = thread_id {
            req = req.message_thread_id(tid);
        }
        let sent = req.await?;
        Ok(Self {
            bot,
            chat_id,
            thread_id,
            active_message_id: sent.id,
            buffer: String::new(),
            last_sent_text: "Memproses...".to_string(),
            last_edit: Instant::now() - Duration::from_millis(debounce_ms),
            debounce: Duration::from_millis(debounce_ms.max(300)),
            think_filter: ThinkTagFilter::default(),
            finished: false,
        })
    }

    pub async fn on_event(&mut self, ev: AgentEvent) -> Result<(), RequestError> {
        match ev {
            AgentEvent::TextDelta(delta) => {
                let visible = self.think_filter.push(&delta);
                if !visible.is_empty() {
                    self.buffer.push_str(&visible);
                    self.maybe_flush(false).await?;
                }
            }
            AgentEvent::ToolStarted { name } => {
                if self.buffer.is_empty() {
                    self.edit_active(&format!("Menjalankan tool {name}..."), None)
                        .await?;
                }
            }
            AgentEvent::ToolFinished { .. } => {}
            AgentEvent::Completed(final_text) => {
                let tail = self.think_filter.flush();
                if !tail.is_empty() {
                    self.buffer.push_str(&tail);
                }
                let cleaned = strip_think_blocks(&final_text);
                if self.buffer.trim().is_empty() {
                    if !cleaned.trim().is_empty() {
                        self.buffer = cleaned;
                    } else {
                        self.buffer = "(Selesai tanpa output teks.)".to_string();
                    }
                }
                self.flush_final().await?;
                self.finished = true;
            }
            AgentEvent::Failed(msg) => {
                let tail = self.think_filter.flush();
                if !tail.is_empty() {
                    self.buffer.push_str(&tail);
                }
                if self.buffer.trim().is_empty() {
                    self.buffer = format!("Gagal: {msg}");
                }
                self.flush_final().await?;
                self.finished = true;
            }
        }
        Ok(())
    }

    pub async fn finish(&mut self) -> Result<(), RequestError> {
        if !self.finished {
            let tail = self.think_filter.flush();
            if !tail.is_empty() {
                self.buffer.push_str(&tail);
            }
            if !self.buffer.trim().is_empty() {
                self.flush_final().await?;
            }
            self.finished = true;
        }
        Ok(())
    }

    async fn maybe_flush(&mut self, force: bool) -> Result<(), RequestError> {
        if !force && self.last_edit.elapsed() < self.debounce {
            return Ok(());
        }
        self.rollover_if_needed().await?;
        let display = self.buffer.trim().to_string();
        if !display.is_empty() && display != self.last_sent_text {
            self.edit_active(&display, None).await?;
        }
        Ok(())
    }

    async fn flush_final(&mut self) -> Result<(), RequestError> {
        self.rollover_if_needed().await?;
        let plain = self.buffer.trim().to_string();
        if plain.is_empty() {
            return Ok(());
        }
        self.send_formatted_active(&plain).await
    }

    async fn rollover_if_needed(&mut self) -> Result<(), RequestError> {
        while utf16_len(&self.buffer) > STREAM_ROLLOVER_UTF16_UNITS {
            let split_idx = find_utf16_split_index(&self.buffer, STREAM_ROLLOVER_UTF16_UNITS);
            let head = self.buffer[..split_idx].trim_end().to_string();
            let tail = self.buffer[split_idx..].trim_start().to_string();

            if !head.is_empty() && head != self.last_sent_text {
                self.send_formatted_active(&head).await?;
            }
            let next_placeholder = if tail.is_empty() {
                "..."
            } else {
                tail.as_str()
            };
            let next_msg = self.send_with_retry(next_placeholder).await?;
            self.active_message_id = next_msg.id;
            self.last_sent_text = next_placeholder.to_string();
            self.last_edit = Instant::now();
            self.buffer = tail;
        }
        Ok(())
    }

    async fn send_formatted_active(&mut self, plain: &str) -> Result<(), RequestError> {
        let html = markdown_to_telegram_html(plain);
        if utf16_len(&html) <= TELEGRAM_MAX_UTF16_UNITS {
            match self.edit_active(&html, Some(ParseMode::Html)).await {
                Ok(()) => return Ok(()),
                Err(RequestError::Api(err))
                    if err.to_string().contains("can't parse entities") => {}
                Err(err) => return Err(err),
            }
        }
        if plain != self.last_sent_text {
            self.edit_active(plain, None).await?;
        }
        Ok(())
    }

    async fn edit_active(
        &mut self,
        text: &str,
        parse_mode: Option<ParseMode>,
    ) -> Result<(), RequestError> {
        loop {
            let mut req = self
                .bot
                .edit_message_text(self.chat_id, self.active_message_id, text);
            if let Some(mode) = parse_mode {
                req = req.parse_mode(mode);
            }
            match req.await {
                Ok(_) => {
                    self.last_sent_text = text.to_string();
                    self.last_edit = Instant::now();
                    return Ok(());
                }
                Err(RequestError::Api(api_err))
                    if api_err.to_string().contains("message is not modified") =>
                {
                    return Ok(());
                }
                Err(RequestError::RetryAfter(secs)) => {
                    tokio::time::sleep(secs.duration()).await;
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn send_with_retry(&self, text: &str) -> Result<Message, RequestError> {
        loop {
            let mut req = self.bot.send_message(self.chat_id, text);
            if let Some(tid) = self.thread_id {
                req = req.message_thread_id(tid);
            }
            match req.await {
                Ok(msg) => return Ok(msg),
                Err(RequestError::RetryAfter(secs)) => {
                    tokio::time::sleep(secs.duration()).await;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// Mengonversi Markdown umum dari output LLM (termasuk tabel, blockquote,
/// heading, horizontal rule, code fence, bold/italic/strike, dan link)
/// menjadi Telegram HTML yang aman.
pub fn markdown_to_telegram_html(md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = String::with_capacity(md.len() + 64);
    let mut in_code_block = false;
    let mut just_opened_code = false;
    let mut first_line = true;
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();

        if let Some(fence_rest) = trimmed.strip_prefix("```") {
            if in_code_block {
                out.push_str("</code></pre>");
                in_code_block = false;
                just_opened_code = false;
            } else {
                if !first_line {
                    out.push('\n');
                }
                first_line = false;
                let lang = fence_rest.trim();
                if !lang.is_empty() && lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    out.push_str("<pre><code class=\"language-");
                    out.push_str(lang);
                    out.push_str("\">");
                } else {
                    out.push_str("<pre><code>");
                }
                in_code_block = true;
                just_opened_code = true;
            }
            i += 1;
            continue;
        }

        if in_code_block {
            if just_opened_code {
                just_opened_code = false;
            } else if !first_line {
                out.push('\n');
            }
            first_line = false;
            push_html_escaped(&mut out, line);
            i += 1;
            continue;
        }

        // Deteksi blok tabel Markdown (header + baris separator |---|---|) dan ubah ke daftar rapi.
        if is_table_row(trimmed) && i + 1 < lines.len() && is_table_separator(lines[i + 1].trim()) {
            let headers = parse_table_cells(trimmed);
            i += 2; // lewati header & separator
            while i < lines.len() && is_table_row(lines[i].trim()) {
                let cells = parse_table_cells(lines[i].trim());
                if !first_line {
                    out.push('\n');
                }
                first_line = false;
                format_table_row(&mut out, &headers, &cells);
                i += 1;
            }
            continue;
        }

        if !first_line {
            out.push('\n');
        }
        first_line = false;

        if is_horizontal_rule(trimmed) {
            out.push_str("━━━━━━━━━━");
        } else if let Some(heading) = strip_markdown_heading(trimmed) {
            out.push_str("<b>");
            format_inline_markdown(&mut out, heading);
            out.push_str("</b>");
        } else if let Some(quote) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix(">")) {
            out.push_str("<blockquote>");
            format_inline_markdown(&mut out, quote.trim_start());
            out.push_str("</blockquote>");
        } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let indent = &line[..line.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str("• ");
            format_inline_markdown(&mut out, item);
        } else {
            format_inline_markdown(&mut out, line);
        }

        i += 1;
    }

    if in_code_block {
        out.push_str("</code></pre>");
    }

    out
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let s = trimmed.trim();
    s.len() >= 3
        && (s.chars().all(|c| c == '-' || c == ' ') && s.matches('-').count() >= 3
            || s.chars().all(|c| c == '*' || c == ' ') && s.matches('*').count() >= 3
            || s.chars().all(|c| c == '_' || c == ' ') && s.matches('_').count() >= 3)
}

fn is_table_row(trimmed: &str) -> bool {
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.matches('|').count() >= 2
}

fn is_table_separator(trimmed: &str) -> bool {
    if !is_table_row(trimmed) {
        return false;
    }
    let cells = parse_table_cells(trimmed);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.chars().all(|ch| ch == '-' || ch == ':')
        })
}

fn parse_table_cells(trimmed: &str) -> Vec<&str> {
    let inner = trimmed.trim().trim_start_matches('|').trim_end_matches('|');
    inner.split('|').map(str::trim).collect()
}

fn format_table_row(out: &mut String, headers: &[&str], cells: &[&str]) {
    out.push_str("• ");
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push_str(" | ");
        }
        if idx == 0 {
            format_inline_markdown(out, cell);
        } else if let Some(header) = headers.get(idx).filter(|h| !h.is_empty()) {
            out.push_str("<i>");
            push_html_escaped(out, header);
            out.push_str("</i>: ");
            format_inline_markdown(out, cell);
        } else {
            format_inline_markdown(out, cell);
        }
    }
}

fn strip_markdown_heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        Some(line[hashes + 1..].trim())
    } else {
        None
    }
}

fn format_inline_markdown(out: &mut String, text: &str) {
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after_tick) = rest.strip_prefix('`') {
            if let Some(end) = after_tick.find('`') {
                out.push_str("<code>");
                push_html_escaped(out, &after_tick[..end]);
                out.push_str("</code>");
                rest = &after_tick[end + 1..];
                continue;
            }
        }

        if let Some(after_bold) = rest.strip_prefix("**") {
            if let Some(end) = after_bold.find("**") {
                if end > 0 {
                    out.push_str("<b>");
                    format_inline_markdown(out, &after_bold[..end]);
                    out.push_str("</b>");
                    rest = &after_bold[end + 2..];
                    continue;
                }
            }
        }

        if let Some(after_bold) = rest.strip_prefix("__") {
            if let Some(end) = after_bold.find("__") {
                if end > 0 {
                    out.push_str("<b>");
                    format_inline_markdown(out, &after_bold[..end]);
                    out.push_str("</b>");
                    rest = &after_bold[end + 2..];
                    continue;
                }
            }
        }

        if let Some(after_strike) = rest.strip_prefix("~~") {
            if let Some(end) = after_strike.find("~~") {
                if end > 0 {
                    out.push_str("<s>");
                    format_inline_markdown(out, &after_strike[..end]);
                    out.push_str("</s>");
                    rest = &after_strike[end + 2..];
                    continue;
                }
            }
        }

        if let Some(after_star) = rest.strip_prefix('*') {
            if !after_star.starts_with(' ') {
                if let Some(end) = after_star.find('*') {
                    if end > 0 && !after_star[..end].ends_with(' ') {
                        out.push_str("<i>");
                        format_inline_markdown(out, &after_star[..end]);
                        out.push_str("</i>");
                        rest = &after_star[end + 1..];
                        continue;
                    }
                }
            }
        }

        if rest.starts_with('[') {
            if let Some(close_bracket) = rest.find("](") {
                let label = &rest[1..close_bracket];
                let after_paren = &rest[close_bracket + 2..];
                if let Some(close_paren) = after_paren.find(')') {
                    let url = &after_paren[..close_paren];
                    if url.starts_with("http://") || url.starts_with("https://") {
                        out.push_str("<a href=\"");
                        push_html_escaped(out, url);
                        out.push_str("\">");
                        push_html_escaped(out, label);
                        out.push_str("</a>");
                        rest = &after_paren[close_paren + 1..];
                        continue;
                    }
                }
            }
        }

        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            push_html_escaped_char(out, ch);
            rest = chars.as_str();
        }
    }
}

fn push_html_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        push_html_escaped_char(out, ch);
    }
}

fn push_html_escaped_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        _ => out.push(ch),
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn find_utf16_split_index(s: &str, max_units: usize) -> usize {
    let mut units = 0usize;
    let mut last_safe_byte = 0usize;
    let mut last_break_byte: Option<usize> = None;

    for (idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            break;
        }
        units += ch_units;
        let end = idx + ch.len_utf8();
        last_safe_byte = end;
        if ch == '\n' || ch == ' ' {
            last_break_byte = Some(end);
        }
    }

    last_break_byte.unwrap_or(last_safe_byte).max(1)
}

#[derive(Default)]
struct ThinkTagFilter {
    in_think: bool,
    pending: String,
}

impl ThinkTagFilter {
    fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut out = String::new();

        loop {
            if self.in_think {
                if let Some(end) = self.pending.find("</think>") {
                    self.pending.drain(..end + "</think>".len());
                    self.in_think = false;
                } else {
                    // Simpan ekor secukupnya jika tag "</think>" terbelah antar chunk.
                    let keep = "</think>".len().saturating_sub(1);
                    if self.pending.len() > keep {
                        let mut cut = self.pending.len() - keep;
                        while cut > 0 && !self.pending.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        self.pending.drain(..cut);
                    }
                    break;
                }
            } else if let Some(start) = self.pending.find("<think>") {
                out.push_str(&self.pending[..start]);
                self.pending.drain(..start + "<think>".len());
                self.in_think = true;
            } else {
                let keep = "<think>".len().saturating_sub(1);
                if self.pending.len() > keep {
                    let mut cut = self.pending.len() - keep;
                    while cut > 0 && !self.pending.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    out.push_str(&self.pending[..cut]);
                    self.pending.drain(..cut);
                }
                break;
            }
        }

        out
    }

    fn flush(&mut self) -> String {
        if self.in_think {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

fn strip_think_blocks(input: &str) -> String {
    let mut filter = ThinkTagFilter::default();
    let mut out = filter.push(input);
    out.push_str(&filter.flush());
    out
}

#[cfg(test)]
mod tests {
    use super::{markdown_to_telegram_html, ThinkTagFilter};

    #[test]
    fn think_filter_preserves_trailing_chars_on_flush() {
        let mut f = ThinkTagFilter::default();
        let mut out = String::new();
        out.push_str(&f.push("<think>rahasia</think>Halo! "));
        out.push_str(&f.push("Ada yang bisa di"));
        out.push_str(&f.push("bantu?"));
        out.push_str(&f.flush());
        assert_eq!(out, "Halo! Ada yang bisa dibantu?");
    }

    #[test]
    fn converts_bold_italic_heading_list_and_code() {
        let md = "### Ringkasan\n- **Status**: *aman* & `ok`\n```rust\nlet x = 1 < 2;\n```";
        let html = markdown_to_telegram_html(md);
        assert_eq!(
            html,
            "<b>Ringkasan</b>\n• <b>Status</b>: <i>aman</i> &amp; <code>ok</code>\n<pre><code class=\"language-rust\">let x = 1 &lt; 2;</code></pre>"
        );
    }

    #[test]
    fn converts_tables_hr_quotes_and_strikethrough() {
        let md = "| Opsi | Cara |\n|------|------|\n| **Cobalt** | `POST /api` |\n---\n> Catatan ~~lama~~ baru";
        let html = markdown_to_telegram_html(md);
        assert_eq!(
            html,
            "• <b>Cobalt</b> | <i>Cara</i>: <code>POST /api</code>\n━━━━━━━━━━\n<blockquote>Catatan <s>lama</s> baru</blockquote>"
        );
    }
}
