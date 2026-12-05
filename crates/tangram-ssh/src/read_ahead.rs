//! A transport wrapper that keeps reading while the SSH session writes.
//!
//! russh's session loop does not read its socket while it waits for a write to finish
//! (`client::Session::run_inner` awaits `flush_or_timeout` after every event). If the peer
//! behaves the same way (a russh server, a relay or proxy that stops reading while it cannot
//! write), both sides end up blocked in writing and the
//! connection stalls for good while still looking connected. OpenSSH's `sshd` always reads, so
//! plain TCP to it does not hit this.
//!
//! [`read_ahead`] moves the read side of the transport to its own task, which keeps reading into
//! a buffer while the session loop is busy, so the peer can always finish its writes. The buffer
//! is bounded in bytes: a peer that follows SSH flow control cannot send more than the windows
//! we granted (russh grants new window only while its loop runs), so the limit only matters for
//! a misbehaving peer; when it is reached the task stops reading (plain TCP backpressure, as
//! without this wrapper).

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf, ReadHalf, WriteHalf};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;

/// Bytes read ahead at most. 16 channels at russh's default window (2 MiB) fit.
pub(crate) const READ_AHEAD_LIMIT: usize = 32 * 1024 * 1024;

/// Largest single read from the transport.
const CHUNK: usize = 64 * 1024;

/// The transport with its read side drained by a background task. Dropping it stops the task
/// and closes the transport.
pub(crate) struct ReadAhead<S> {
    rx: mpsc::UnboundedReceiver<io::Result<Vec<u8>>>,
    budget: Arc<Semaphore>,
    cur: Vec<u8>,
    pos: usize,
    done: bool,
    write: WriteHalf<S>,
    task: JoinHandle<()>,
}

/// Wraps `stream`; must be called inside a Tokio runtime. `limit` is the read-ahead in bytes
/// (at least one chunk).
#[cfg(test)]
pub(crate) fn read_ahead<S>(stream: S, limit: usize) -> ReadAhead<S>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    read_ahead_counted(stream, limit, Arc::new(AtomicU64::new(0)))
}

/// Like `read_ahead`, and adds every byte read from the transport to `received` (a sign of life of the
/// connection for the check after waking up).
pub(crate) fn read_ahead_counted<S>(
    stream: S,
    limit: usize,
    received: Arc<AtomicU64>,
) -> ReadAhead<S>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (read, write) = tokio::io::split(stream);
    let (tx, rx) = mpsc::unbounded_channel();
    let budget = Arc::new(Semaphore::new(limit.max(CHUNK)));
    let task = tokio::spawn(pump(read, tx, budget.clone(), received));
    ReadAhead {
        rx,
        budget,
        cur: Vec::new(),
        pos: 0,
        done: false,
        write,
        task,
    }
}

async fn pump<S: AsyncRead>(
    mut read: ReadHalf<S>,
    tx: mpsc::UnboundedSender<io::Result<Vec<u8>>>,
    budget: Arc<Semaphore>,
    received: Arc<AtomicU64>,
) {
    let mut buf = vec![0u8; CHUNK];
    loop {
        // Reserve room for a full chunk before reading, so the buffer never exceeds the limit.
        let Ok(permit) = budget.acquire_many(CHUNK as u32).await else {
            return;
        };
        permit.forget();
        match read.read(&mut buf).await {
            Ok(0) => return,
            Ok(n) => {
                received.fetch_add(n as u64, Ordering::Relaxed);
                budget.add_permits(CHUNK - n);
                // Exact-size copy: the limit counts bytes, not allocations.
                if tx.send(Ok(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        }
    }
}

impl<S> Drop for ReadAhead<S> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl<S: AsyncRead> AsyncRead for ReadAhead<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        loop {
            if this.pos < this.cur.len() {
                let n = out.remaining().min(this.cur.len() - this.pos);
                out.put_slice(&this.cur[this.pos..this.pos + n]);
                this.pos += n;
                return Poll::Ready(Ok(()));
            }
            if this.done {
                return Poll::Ready(Ok(()));
            }
            match this.rx.poll_recv(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    this.budget.add_permits(chunk.len());
                    this.cur = chunk;
                    this.pos = 0;
                }
                Poll::Ready(Some(Err(e))) => {
                    this.done = true;
                    return Poll::Ready(Err(e));
                }
                // End of stream (all data before it has been delivered).
                Poll::Ready(None) => this.done = true,
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S: AsyncWrite> AsyncWrite for ReadAhead<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.write).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.write).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.write).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.write).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.write.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    }

    /// Data written by the peer arrives in order, then EOF.
    #[test]
    fn passes_data_through_in_order_then_eof() {
        rt().block_on(async {
            let (a, mut b) = tokio::io::duplex(1024);
            let mut r = read_ahead(a, 1 << 20);
            let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
            let p = payload.clone();
            let w = tokio::spawn(async move {
                b.write_all(&p).await.unwrap();
                b.shutdown().await.unwrap();
                b
            });
            let mut got = Vec::new();
            r.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, payload);
            drop(w.await.unwrap());
        });
    }

    /// The task keeps reading while nobody reads the wrapper: the peer can finish a write far
    /// larger than the transport's own buffer.
    #[test]
    fn peer_can_finish_writing_while_we_do_not_read() {
        rt().block_on(async {
            let (a, mut b) = tokio::io::duplex(4096);
            let mut r = read_ahead(a, 1 << 20);
            let write = b.write_all(&[7u8; 300_000]);
            tokio::time::timeout(Duration::from_secs(5), write)
                .await
                .expect("peer blocked although the wrapper reads ahead")
                .unwrap();
            let mut got = vec![0u8; 300_000];
            r.read_exact(&mut got).await.unwrap();
            assert!(got.iter().all(|&x| x == 7));
        });
    }

    /// Beyond the limit the task stops reading, so the peer is held back again.
    #[test]
    fn stops_reading_at_the_limit() {
        rt().block_on(async {
            let (a, mut b) = tokio::io::duplex(4096);
            let mut r = read_ahead(a, CHUNK);
            let write = b.write_all(&[1u8; 4 * CHUNK]);
            assert!(
                tokio::time::timeout(Duration::from_millis(300), write)
                    .await
                    .is_err(),
                "read ahead must be bounded"
            );
            // What was read ahead is still delivered.
            let mut got = [0u8; 1];
            r.read_exact(&mut got).await.unwrap();
            assert_eq!(got[0], 1);
        });
    }

    /// Writes go straight to the transport.
    #[test]
    fn writes_reach_the_peer() {
        rt().block_on(async {
            let (a, mut b) = tokio::io::duplex(1024);
            let mut r = read_ahead(a, 1 << 20);
            r.write_all(b"hello").await.unwrap();
            r.flush().await.unwrap();
            let mut got = [0u8; 5];
            b.read_exact(&mut got).await.unwrap();
            assert_eq!(&got, b"hello");
        });
    }

    /// Dropping the wrapper stops the reader task and closes the transport.
    #[test]
    fn drop_closes_the_transport() {
        rt().block_on(async {
            let (a, mut b) = tokio::io::duplex(1024);
            let r = read_ahead(a, 1 << 20);
            drop(r);
            let mut buf = [0u8; 1];
            let n = tokio::time::timeout(Duration::from_secs(2), b.read(&mut buf))
                .await
                .expect("transport still open after drop")
                .unwrap();
            assert_eq!(n, 0);
        });
    }
}
