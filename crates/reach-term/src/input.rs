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

#[cfg(test)]
mod tests {
    use tokio::io::BufReader;

    use super::*;

    /// What is read from `typed`, which arrives `at_once` bytes at a time.
    async fn lines(typed: &[u8], at_once: usize) -> Vec<String> {
        let mut lines = Lines::new(BufReader::with_capacity(at_once, typed));
        let mut read = Vec::new();
        while let Some(line) = lines.next().await.unwrap() {
            read.push(line);
            assert!(read.len() <= typed.len(), "lines without end");
        }
        read
    }

    /// A line that is too long is no answer, however it arrives, and the next
    /// one is read as usual.
    #[tokio::test]
    async fn a_line_longer_than_an_answer_can_be_comes_as_an_empty_one() {
        let longest = "7".repeat(MAX_LINE);
        let typed = format!("{longest}\n{longest}7\ndeny\n");
        for at_once in [7, 40, 4096] {
            assert_eq!(
                lines(typed.as_bytes(), at_once).await,
                [longest.as_str(), "", "deny"],
                "{at_once} bytes at a time"
            );
        }
    }

    #[tokio::test]
    async fn what_the_input_ends_in_the_middle_of_is_no_line() {
        assert_eq!(lines(b"deny\n12345", 4096).await, ["deny"]);
    }
}
