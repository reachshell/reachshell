//! Lines of what the person types, never longer than an answer can be.

use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// Longest line that is kept, in bytes. An answer is far shorter.
const MAX_LINE: usize = 64;

pub(crate) struct Lines<R> {
    input: R,
    line: Vec<u8>,
    too_long: bool,
}

impl<R: AsyncBufRead + Unpin> Lines<R> {
    pub(crate) fn new(input: R) -> Self {
        Self {
            input,
            line: Vec::new(),
            too_long: false,
        }
    }

    /// The next line; `None` at the end of the input. A line that is too long or
    /// not text comes as an empty one. A line that the input ends in the middle
    /// of is no line. Cancel safe.
    pub(crate) async fn next(&mut self) -> io::Result<Option<String>> {
        loop {
            let available = self.input.fill_buf().await?;
            if available.is_empty() {
                return Ok(None);
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let part = available
                .get(..newline.unwrap_or(available.len()))
                .unwrap_or_default();
            if self.line.len() + part.len() > MAX_LINE {
                self.too_long = true;
            } else {
                self.line.extend_from_slice(part);
            }
            let used = newline.map_or(available.len(), |at| at + 1);
            self.input.consume(used);
            if newline.is_some() {
                let line = std::mem::take(&mut self.line);
                if std::mem::take(&mut self.too_long) {
                    return Ok(Some(String::new()));
                }
                return Ok(Some(String::from_utf8(line).unwrap_or_default()));
            }
        }
    }
}
