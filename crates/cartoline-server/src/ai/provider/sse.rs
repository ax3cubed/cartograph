//! A server-sent-events line parser: just the part of the format the two model APIs use. Fields
//! `event` and `data`, `:` comment lines, a blank line ends an event, `\n`, `\r\n` or `\r` as the
//! line break, and a UTF-8 BOM only at the start. `id` and `retry` are read past and ignored.

/// One dispatched event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    pub event: String,
    /// Every `data:` line of the event, joined with `\n`.
    pub data: String,
}

/// A line with no break in this many bytes is not an event stream we want to hold in memory.
pub const MAX_LINE: usize = 1024 * 1024;

#[derive(Default)]
pub struct Sse {
    /// The bytes of the line being read.
    line: Vec<u8>,
    event: String,
    data: String,
    has_data: bool,
    /// The last byte was `\r`, so a `\n` that follows belongs to the same break.
    after_cr: bool,
    started: bool,
}

impl Sse {
    /// Feeds bytes as they arrive, in any split; returns the events they completed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, &'static str> {
        let mut out = Vec::new();
        for &b in bytes {
            if std::mem::take(&mut self.after_cr) && b == b'\n' {
                continue;
            }
            match b {
                b'\r' | b'\n' => {
                    self.after_cr = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    if let Some(e) = self.take_line(&line) {
                        out.push(e);
                    }
                }
                _ => {
                    if self.line.len() >= MAX_LINE {
                        return Err("an event line is longer than 1 MiB");
                    }
                    self.line.push(b);
                }
            }
        }
        Ok(out)
    }

    /// The stream ended. A last event the server never closed with a blank line is still returned
    /// when it has data: some servers end on a bare `data: [DONE]`.
    pub fn finish(&mut self) -> Option<SseEvent> {
        let line = std::mem::take(&mut self.line);
        if !line.is_empty() {
            self.take_line(&line);
        }
        self.dispatch()
    }

    fn take_line(&mut self, raw: &[u8]) -> Option<SseEvent> {
        let mut line = String::from_utf8_lossy(raw).into_owned();
        if !self.started {
            self.started = true;
            if let Some(rest) = line.strip_prefix('\u{feff}') {
                line = rest.to_owned();
            }
        }
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((&line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = value.to_owned(),
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        let event = std::mem::take(&mut self.event);
        let data = std::mem::take(&mut self.data);
        (std::mem::take(&mut self.has_data)).then_some(SseEvent { event, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(chunks: &[&str]) -> Vec<SseEvent> {
        let mut p = Sse::default();
        let mut v = Vec::new();
        for c in chunks {
            v.extend(p.push(c.as_bytes()).unwrap());
        }
        v.extend(p.finish());
        v
    }

    fn ev(event: &str, data: &str) -> SseEvent {
        SseEvent {
            event: event.into(),
            data: data.into(),
        }
    }

    #[test]
    fn an_event_has_a_name_and_data() {
        assert_eq!(
            all(&["event: ping\ndata: {\"a\":1}\n\n"]),
            vec![ev("ping", "{\"a\":1}")]
        );
    }

    #[test]
    fn data_lines_join_with_a_newline_and_one_space_is_stripped() {
        assert_eq!(all(&["data: a\ndata:  b\n\n"]), vec![ev("", "a\n b")]);
    }

    #[test]
    fn comments_and_unknown_fields_are_skipped() {
        assert_eq!(
            all(&[": keep-alive\nid: 7\nretry: 5\ndata: x\n\n"]),
            vec![ev("", "x")]
        );
    }

    #[test]
    fn any_split_of_the_bytes_gives_the_same_events() {
        let whole = "event: a\r\ndata: 1\r\n\r\ndata: 2\n\ndata: ü\n\n";
        let want = all(&[whole]);
        assert_eq!(want, vec![ev("a", "1"), ev("", "2"), ev("", "ü")]);
        for i in 0..whole.len() {
            let mut p = Sse::default();
            let mut got = p.push(&whole.as_bytes()[..i]).unwrap();
            got.extend(p.push(&whole.as_bytes()[i..]).unwrap());
            assert_eq!(got, want, "split at {i}");
        }
    }

    #[test]
    fn crlf_split_across_chunks_is_one_break() {
        assert_eq!(all(&["data: x\r", "\n\r", "\n"]), vec![ev("", "x")]);
    }

    #[test]
    fn a_blank_line_with_no_data_dispatches_nothing() {
        assert_eq!(all(&["\n\nevent: x\n\n"]), vec![]);
    }

    #[test]
    fn an_unterminated_last_event_is_kept_only_if_it_has_data() {
        assert_eq!(all(&["data: [DONE]"]), vec![ev("", "[DONE]")]);
        assert_eq!(all(&["event: x"]), vec![]);
    }

    #[test]
    fn a_bom_at_the_start_is_dropped() {
        assert_eq!(all(&["\u{feff}data: x\n\n"]), vec![ev("", "x")]);
    }

    #[test]
    fn a_line_with_no_end_is_refused_at_the_cap() {
        let mut p = Sse::default();
        let big = vec![b'a'; MAX_LINE + 1];
        assert!(p.push(&big).is_err());
    }
}
