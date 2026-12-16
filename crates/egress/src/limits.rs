//! Idle and total timeouts for connections and tunnels, and their byte counts.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// When a stream last moved bytes, and how many it moved each way.
#[derive(Debug)]
pub struct Activity {
    started: Instant,
    /// Milliseconds since `started`, at the last read or write.
    last_ms: AtomicU64,
    read: AtomicU64,
    written: AtomicU64,
}

impl Activity {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Instant::now(),
            last_ms: AtomicU64::new(0),
            read: AtomicU64::new(0),
            written: AtomicU64::new(0),
        })
    }

    fn touch(&self) {
        let now = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_ms.store(now, Ordering::Relaxed);
    }

    fn idle_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_ms.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last)
    }

    /// Bytes read from the tracked stream.
    pub fn read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }

    /// Bytes written to the tracked stream.
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }
}

/// A stream that records its traffic in an [`Activity`].
pub struct Tracked<S> {
    inner: S,
    activity: Arc<Activity>,
    /// Whether this stream's bytes count in `read`/`written` (the guest's side does; an
    /// upstream sharing the activity only keeps the tunnel from idling).
    counted: bool,
}

impl<S> Tracked<S> {
    /// Tracks `inner`, counting its bytes.
    pub fn counted(inner: S, activity: Arc<Activity>) -> Self {
        Self {
            inner,
            activity,
            counted: true,
        }
    }

    /// Tracks `inner` for idleness only.
    pub fn uncounted(inner: S, activity: Arc<Activity>) -> Self {
        Self {
            inner,
            activity,
            counted: false,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Tracked<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        let n = (buf.filled().len() - before) as u64;
        if n > 0 {
            self.activity.touch();
            if self.counted {
                self.activity.read.fetch_add(n, Ordering::Relaxed);
            }
        }
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tracked<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = polled
            && n > 0
        {
            self.activity.touch();
            if self.counted {
                self.activity.written.fetch_add(n as u64, Ordering::Relaxed);
            }
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Why [`limited`] ended a future early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cutoff {
    /// No traffic for the idle timeout.
    Idle,
    /// The total timeout passed.
    Total,
}

impl Cutoff {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Idle => "closed: idle",
            Self::Total => "closed: too long",
        }
    }
}

/// Runs `fut` until it ends, `activity` has been idle for `idle`, or `total` has passed.
pub async fn limited<F: Future>(
    activity: &Activity,
    idle: Duration,
    total: Duration,
    fut: F,
) -> Result<F::Output, Cutoff> {
    let watchdog = async {
        loop {
            let idle_for = activity.idle_for();
            if idle_for >= idle {
                return;
            }
            tokio::time::sleep(idle - idle_for).await;
        }
    };
    tokio::select! {
        out = fut => Ok(out),
        () = watchdog => Err(Cutoff::Idle),
        () = tokio::time::sleep(total) => Err(Cutoff::Total),
    }
}
