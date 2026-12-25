/// Splits a byte stream into server-sent events and returns the data of each.
#[derive(Default)]
pub struct SseDecoder {
    pending: Vec<u8>,
}

const BLANK_LINES: [&[u8]; 3] = [b"\r\n\r\n", b"\n\n", b"\r\r"];

impl SseDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some((length, gap)) = first_blank_line(&self.pending) {
            let frame: Vec<u8> = self.pending.drain(..length + gap).collect();
            let text = String::from_utf8_lossy(&frame[..length]);
            let data: Vec<&str> = text
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|data| data.strip_prefix(' ').unwrap_or(data))
                .collect();
            if !data.is_empty() {
                events.push(data.join("\n"));
            }
        }
        events
    }
}

fn first_blank_line(bytes: &[u8]) -> Option<(usize, usize)> {
    (0..bytes.len()).find_map(|at| {
        BLANK_LINES
            .iter()
            .find(|gap| bytes[at..].starts_with(gap))
            .map(|gap| (at, gap.len()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_being_split_anywhere() {
        let stream = "event: a\r\ndata: {\"text\":\"žluť\"}\r\n\r\n: comment\n\ndata: [DONE]\n\n";
        for size in 1..stream.len() {
            let mut decoder = SseDecoder::default();
            let events: Vec<String> = stream
                .as_bytes()
                .chunks(size)
                .flat_map(|chunk| decoder.push(chunk))
                .collect();
            assert_eq!(
                events,
                ["{\"text\":\"žluť\"}", "[DONE]"],
                "chunks of {size}"
            );
        }
    }
}
