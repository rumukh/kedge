//! Server-sent events, the format in which all three APIs stream.

/// Splits a stream of bytes into events and returns the data of each.
#[derive(Default)]
pub(crate) struct Decoder {
    /// The current line, as far as it has arrived.
    line: Vec<u8>,
    /// The data of the current event.
    data: Vec<u8>,
    has_data: bool,
    /// The last line ended with `\r`, so a `\n` may still belong to it.
    after_return: bool,
}

/// No reply is that large. Without a limit, a broken server could fill the memory.
const LONGEST_EVENT: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TooLong;

impl Decoder {
    /// Adds the data of all events that are complete now to `events`.
    pub fn push(&mut self, mut bytes: &[u8], events: &mut Vec<String>) -> Result<(), TooLong> {
        if !bytes.is_empty() && std::mem::take(&mut self.after_return) && bytes[0] == b'\n' {
            bytes = &bytes[1..];
        }
        while let Some(end) = bytes.iter().position(|byte| matches!(byte, b'\n' | b'\r')) {
            self.line.extend_from_slice(&bytes[..end]);
            let returned = bytes[end] == b'\r';
            bytes = &bytes[end + 1..];
            if returned {
                match bytes.first() {
                    Some(b'\n') => bytes = &bytes[1..],
                    Some(_) => {}
                    None => self.after_return = true,
                }
            }
            self.end_line(events);
        }
        self.line.extend_from_slice(bytes);
        if self.line.len() + self.data.len() > LONGEST_EVENT {
            return Err(TooLong);
        }
        Ok(())
    }

    fn end_line(&mut self, events: &mut Vec<String>) {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            if std::mem::take(&mut self.has_data) {
                let data = std::mem::take(&mut self.data);
                events.push(String::from_utf8_lossy(&data).into_owned());
            }
        } else if let Some(data) = line.strip_prefix(b"data:") {
            if self.has_data {
                self.data.push(b'\n');
            }
            self.has_data = true;
            self.data
                .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
        }
        // Anything else is a comment or a field that none of the APIs needs. The name of an
        // event is also in its data.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_being_split_anywhere() {
        let stream = "event: a\r\ndata: {\"text\":\"žluť\"}\r\n\r\n: comment\n\ndata: one\ndata:two\r\rdata: three\r\n\ndata: [DONE]\n\ndata: unfinished";
        for size in 1..=stream.len() {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            for chunk in stream.as_bytes().chunks(size) {
                decoder.push(chunk, &mut events).unwrap();
            }
            assert_eq!(
                events,
                ["{\"text\":\"žluť\"}", "one\ntwo", "three", "[DONE]"],
                "chunks of {size}"
            );
        }
    }

    #[test]
    fn an_endless_line_is_refused() {
        let mut decoder = Decoder::default();
        let megabyte = vec![b'x'; 1024 * 1024];
        let refused = (0..100).find(|_| decoder.push(&megabyte, &mut Vec::new()).is_err());
        assert_eq!(refused, Some(64));
    }
}
