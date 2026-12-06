//! Reading a streamed HTTP response, with cancellation and timing.

use crate::ProviderError;
use crate::sse::{SseEvent, SseParser};
use crate::types::Timing;
use futures_util::StreamExt;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

/// Feeds SSE events to `f` until it returns false, the stream ends, or `cancel` fires. Returns false
/// only when cancelled. Returning early drops the response, which closes the connection; llama-server
/// stops generating when its client goes away.
pub async fn collect_sse(
    resp: reqwest::Response,
    cancel: &CancellationToken,
    mut f: impl FnMut(SseEvent) -> bool,
) -> Result<bool, ProviderError> {
    let mut parser = SseParser::default();
    let mut body = resp.bytes_stream();
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Ok(false),
            c = body.next() => c,
        };
        let Some(chunk) = chunk else { break };
        for ev in parser.push(&chunk?) {
            if !f(ev) {
                return Ok(true);
            }
        }
    }
    if let Some(ev) = parser.finish() {
        f(ev);
    }
    Ok(true)
}

/// Times one request: send, first token, last token.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    start: Instant,
    first: Option<Instant>,
    last: Option<Instant>,
    chunks: u64,
}

impl Clock {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
            first: None,
            last: None,
            chunks: 0,
        }
    }

    pub fn token(&mut self) {
        let now = Instant::now();
        self.first.get_or_insert(now);
        self.last = Some(now);
        self.chunks += 1;
    }

    pub fn finish(&self) -> Timing {
        let end = Instant::now();
        let first = self.first.unwrap_or(end);
        Timing {
            ttft: first - self.start,
            decode: self.last.unwrap_or(first) - first,
            total: end - self.start,
            chunks: self.chunks,
        }
    }
}
