//! Lightweight pure-std `tokio` runtime, timer, channel, and TCP/UDP I/O implementation.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
use std::thread::{self, Thread};

fn thread_waker() -> Waker {
    fn clone_fn(data: *const ()) -> RawWaker {
        let arc = unsafe { Arc::from_raw(data as *const Thread) };
        let cloned = arc.clone();
        std::mem::forget(arc);
        RawWaker::new(Arc::into_raw(cloned) as *const (), &VTABLE)
    }
    fn wake_fn(data: *const ()) {
        let arc = unsafe { Arc::from_raw(data as *const Thread) };
        arc.unpark();
    }
    fn wake_by_ref_fn(data: *const ()) {
        let arc = unsafe { Arc::from_raw(data as *const Thread) };
        arc.unpark();
        std::mem::forget(arc);
    }
    fn drop_fn(data: *const ()) {
        let _ = unsafe { Arc::from_raw(data as *const Thread) };
    }
    static VTABLE: RawWakerVTable =
        RawWakerVTable::new(clone_fn, wake_fn, wake_by_ref_fn, drop_fn);
    let ptr = Arc::into_raw(Arc::new(thread::current())) as *const ();
    unsafe { Waker::from_raw(RawWaker::new(ptr, &VTABLE)) }
}

pub fn block_on_future<F: Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    let waker = thread_waker();
    let mut cx = Context::from_waker(&waker);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => thread::park_timeout(std::time::Duration::from_millis(2)),
        }
    }
}

pub fn spawn<F>(fut: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let h = thread::spawn(move || block_on_future(fut));
    JoinHandle(Some(h))
}

#[derive(Debug)]
pub struct JoinHandle<T>(Option<thread::JoinHandle<T>>);

impl<T> JoinHandle<T> {
    pub fn abort(&self) {}
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;
    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.0.take() {
            Some(h) => match h.join() {
                Ok(v) => Poll::Ready(Ok(v)),
                Err(_) => Poll::Ready(Err(JoinError)),
            },
            None => Poll::Ready(Err(JoinError)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct JoinError;

impl std::fmt::Display for JoinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "task join error")
    }
}

impl std::error::Error for JoinError {}

pub mod runtime {
    use super::*;

    #[derive(Debug, Clone)]
    pub struct Builder {
        _workers: usize,
        _name: String,
    }

    impl Builder {
        pub fn new_multi_thread() -> Self {
            Self {
                _workers: 2,
                _name: "tokio-rt".to_string(),
            }
        }

        pub fn new_current_thread() -> Self {
            Self {
                _workers: 1,
                _name: "tokio-ct".to_string(),
            }
        }

        pub fn worker_threads(&mut self, val: usize) -> &mut Self {
            self._workers = val.max(1);
            self
        }

        pub fn thread_name(&mut self, name: impl Into<String>) -> &mut Self {
            self._name = name.into();
            self
        }

        pub fn enable_all(&mut self) -> &mut Self {
            self
        }

        pub fn build(&mut self) -> std::io::Result<Runtime> {
            Ok(Runtime)
        }
    }

    #[derive(Debug, Default)]
    pub struct Runtime;

    impl Runtime {
        pub fn block_on<F: Future>(&self, future: F) -> F::Output {
            super::block_on_future(future)
        }

        pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
        where
            F: Future + Send + 'static,
            F::Output: Send + 'static,
        {
            super::spawn(future)
        }
    }
}

pub mod time {
    use std::cell::Cell;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    pub use std::time::{Duration, Instant};

    thread_local! {
        static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    }

    pub(crate) fn effective_timeout(default: Duration) -> Duration {
        DEADLINE.with(|cell| match cell.get() {
            Some(dl) => dl.saturating_duration_since(Instant::now()).min(default),
            None => default,
        })
    }

    pub mod error {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Elapsed;

        impl std::fmt::Display for Elapsed {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "deadline has elapsed")
            }
        }

        impl std::error::Error for Elapsed {}
    }

    pub async fn sleep(duration: Duration) {
        let clamped = effective_timeout(duration);
        if !clamped.is_zero() {
            std::thread::sleep(clamped);
        }
    }

    pub struct Timeout<F> {
        future: F,
        deadline: Instant,
    }

    impl<F: Future> Future for Timeout<F> {
        type Output = Result<F::Output, error::Elapsed>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let this = unsafe { self.get_unchecked_mut() };
            let now = Instant::now();
            if now >= this.deadline {
                return Poll::Ready(Err(error::Elapsed));
            }
            let prev = DEADLINE.with(|c| {
                let old = c.get();
                let next = match old {
                    Some(o) if o < this.deadline => o,
                    _ => this.deadline,
                };
                c.set(Some(next));
                old
            });
            let pinned = unsafe { Pin::new_unchecked(&mut this.future) };
            let res = pinned.poll(cx);
            DEADLINE.with(|c| c.set(prev));
            match res {
                Poll::Ready(val) => Poll::Ready(Ok(val)),
                Poll::Pending => {
                    if Instant::now() >= this.deadline {
                        Poll::Ready(Err(error::Elapsed))
                    } else {
                        Poll::Pending
                    }
                }
            }
        }
    }

    pub fn timeout<F: Future>(duration: Duration, future: F) -> Timeout<F> {
        Timeout {
            future,
            deadline: Instant::now() + duration,
        }
    }

    pub struct Interval {
        period: Duration,
        next: Instant,
    }

    impl Interval {
        pub async fn tick(&mut self) -> Instant {
            let now = Instant::now();
            if self.next > now {
                sleep(self.next - now).await;
            }
            let fired = Instant::now();
            self.next = fired + self.period;
            fired
        }
    }

    pub fn interval(period: Duration) -> Interval {
        Interval {
            period,
            next: Instant::now(),
        }
    }
}

pub mod io {
    use std::future::Future;
    use std::io::{self, Read, Write};
    use std::pin::Pin;
    use std::task::{Context, Poll};

    pub struct ReadBuf<'a> {
        buf: &'a mut [u8],
        filled: usize,
    }

    impl<'a> ReadBuf<'a> {
        pub fn new(buf: &'a mut [u8]) -> Self {
            Self { buf, filled: 0 }
        }

        pub fn put_slice(&mut self, src: &[u8]) {
            let n = src.len().min(self.buf.len() - self.filled);
            self.buf[self.filled..self.filled + n].copy_from_slice(&src[..n]);
            self.filled += n;
        }

        pub fn filled(&self) -> &[u8] {
            &self.buf[..self.filled]
        }

        pub fn unfilled_mut(&mut self) -> &mut [u8] {
            &mut self.buf[self.filled..]
        }

        pub fn advance(&mut self, n: usize) {
            self.filled = (self.filled + n).min(self.buf.len());
        }
    }

    pub trait AsyncRead {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>>;

        fn set_stream_nonblocking(&self, _nonblocking: bool) -> io::Result<()> {
            Ok(())
        }
    }

    pub trait AsyncWrite {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>>;
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    }

    impl<T: AsyncRead + Unpin + ?Sized> AsyncRead for &mut T {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut **self).poll_read(cx, buf)
        }

        fn set_stream_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            (**self).set_stream_nonblocking(nonblocking)
        }
    }

    impl<T: AsyncRead + Unpin + ?Sized> AsyncRead for Box<T> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut **self).poll_read(cx, buf)
        }

        fn set_stream_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            (**self).set_stream_nonblocking(nonblocking)
        }
    }

    impl<T: AsyncWrite + Unpin + ?Sized> AsyncWrite for &mut T {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut **self).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut **self).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut **self).poll_shutdown(cx)
        }
    }

    impl<T: AsyncWrite + Unpin + ?Sized> AsyncWrite for Box<T> {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut **self).poll_write(cx, buf)
        }
        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut **self).poll_flush(cx)
        }
        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut **self).poll_shutdown(cx)
        }
    }

    pub struct ReadFuture<'a, R: AsyncRead + Unpin + ?Sized> {
        reader: &'a mut R,
        buf: &'a mut [u8],
    }

    impl<'a, R: AsyncRead + Unpin + ?Sized> Future for ReadFuture<'a, R> {
        type Output = io::Result<usize>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let Self { reader, buf } = &mut *self;
            let mut rb = ReadBuf::new(buf);
            match Pin::new(&mut **reader).poll_read(cx, &mut rb) {
                Poll::Ready(Ok(())) => Poll::Ready(Ok(rb.filled().len())),
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                Poll::Pending => Poll::Pending,
            }
        }
    }

    pub struct ReadExactFuture<'a, R: AsyncRead + Unpin + ?Sized> {
        reader: &'a mut R,
        buf: &'a mut [u8],
        pos: usize,
    }

    impl<'a, R: AsyncRead + Unpin + ?Sized> Future for ReadExactFuture<'a, R> {
        type Output = io::Result<usize>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            while self.pos < self.buf.len() {
                let pos = self.pos;
                let Self { reader, buf, .. } = &mut *self;
                let mut rb = ReadBuf::new(&mut buf[pos..]);
                match Pin::new(&mut **reader).poll_read(cx, &mut rb) {
                    Poll::Ready(Ok(())) => {
                        let n = rb.filled().len();
                        if n == 0 {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "early eof",
                            )));
                        }
                        self.pos += n;
                    }
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => return Poll::Pending,
                }
            }
            Poll::Ready(Ok(self.buf.len()))
        }
    }

    pub struct WriteAllFuture<'a, W: AsyncWrite + Unpin + ?Sized> {
        writer: &'a mut W,
        buf: &'a [u8],
        pos: usize,
    }

    impl<'a, W: AsyncWrite + Unpin + ?Sized> Future for WriteAllFuture<'a, W> {
        type Output = io::Result<()>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            while self.pos < self.buf.len() {
                let pos = self.pos;
                let Self { writer, buf, .. } = &mut *self;
                match Pin::new(&mut **writer).poll_write(cx, &buf[pos..]) {
                    Poll::Ready(Ok(0)) => {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "write zero",
                        )));
                    }
                    Poll::Ready(Ok(n)) => self.pos += n,
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => return Poll::Pending,
                }
            }
            Poll::Ready(Ok(()))
        }
    }

    pub struct FlushFuture<'a, W: AsyncWrite + Unpin + ?Sized>(&'a mut W);
    impl<'a, W: AsyncWrite + Unpin + ?Sized> Future for FlushFuture<'a, W> {
        type Output = io::Result<()>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            Pin::new(&mut *self.0).poll_flush(cx)
        }
    }

    pub struct ShutdownFuture<'a, W: AsyncWrite + Unpin + ?Sized>(&'a mut W);
    impl<'a, W: AsyncWrite + Unpin + ?Sized> Future for ShutdownFuture<'a, W> {
        type Output = io::Result<()>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            Pin::new(&mut *self.0).poll_shutdown(cx)
        }
    }

    pub trait AsyncReadExt: AsyncRead {
        fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> ReadFuture<'a, Self>
        where
            Self: Unpin,
        {
            ReadFuture { reader: self, buf }
        }

        fn read_exact<'a>(&'a mut self, buf: &'a mut [u8]) -> ReadExactFuture<'a, Self>
        where
            Self: Unpin,
        {
            ReadExactFuture {
                reader: self,
                buf,
                pos: 0,
            }
        }
    }

    impl<T: AsyncRead + ?Sized> AsyncReadExt for T {}

    pub trait AsyncWriteExt: AsyncWrite {
        fn write_all<'a>(&'a mut self, buf: &'a [u8]) -> WriteAllFuture<'a, Self>
        where
            Self: Unpin,
        {
            WriteAllFuture {
                writer: self,
                buf,
                pos: 0,
            }
        }

        fn flush(&mut self) -> FlushFuture<'_, Self>
        where
            Self: Unpin,
        {
            FlushFuture(self)
        }

        fn shutdown(&mut self) -> ShutdownFuture<'_, Self>
        where
            Self: Unpin,
        {
            ShutdownFuture(self)
        }
    }

    impl<T: AsyncWrite + ?Sized> AsyncWriteExt for T {}

    impl AsyncRead for std::io::Cursor<Vec<u8>> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let n = Read::read(&mut *self, buf.unfilled_mut())?;
            buf.advance(n);
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for std::io::Cursor<Vec<u8>> {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Write::write(&mut *self, buf))
        }
        fn poll_flush(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Write::flush(&mut *self))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
}

pub mod net {
    use std::io::{self, Read, Write};
    use std::net::{SocketAddr, ToSocketAddrs};
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use crate::io::{AsyncRead, AsyncWrite, ReadBuf};

    #[derive(Debug)]
    pub struct TcpStream(pub std::net::TcpStream);

    impl TcpStream {
        pub async fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<Self> {
            let addrs: Vec<SocketAddr> = addr.to_socket_addrs()?.collect();
            let first = *addrs
                .first()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty address"))?;
            let timeout = crate::time::effective_timeout(Duration::from_millis(2500));
            let stream = std::net::TcpStream::connect_timeout(&first, timeout)?;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            Ok(Self(stream))
        }

        pub fn from_std(stream: std::net::TcpStream) -> io::Result<Self> {
            Ok(Self(stream))
        }

        pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
            self.0.set_nodelay(nodelay)
        }

        pub fn peer_addr(&self) -> io::Result<SocketAddr> {
            self.0.peer_addr()
        }

        pub fn local_addr(&self) -> io::Result<SocketAddr> {
            self.0.local_addr()
        }
    }

    #[cfg(windows)]
    impl std::os::windows::io::AsRawSocket for TcpStream {
        fn as_raw_socket(&self) -> std::os::windows::io::RawSocket {
            self.0.as_raw_socket()
        }
    }

    impl AsyncRead for TcpStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.0.read(buf.unfilled_mut()) {
                Ok(n) => {
                    buf.advance(n);
                    Poll::Ready(Ok(()))
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    Poll::Pending
                }
                Err(e) => Poll::Ready(Err(e)),
            }
        }

        fn set_stream_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            self.0.set_nonblocking(nonblocking)
        }
    }

    impl AsyncWrite for TcpStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.0.write(buf) {
                Ok(n) => Poll::Ready(Ok(n)),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    Poll::Pending
                }
                Err(e) => Poll::Ready(Err(e)),
            }
        }
        fn poll_flush(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(self.0.flush())
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let _ = self.0.shutdown(std::net::Shutdown::Write);
            Poll::Ready(Ok(()))
        }
    }
}

pub mod sync {
    pub mod mpsc {
        use std::sync::mpsc as std_mpsc;
        use std::sync::{Arc, Mutex};

        #[derive(Debug)]
        pub struct SendError<T>(pub T);

        #[derive(Clone, Debug)]
        pub struct UnboundedSender<T>(std_mpsc::Sender<T>);

        impl<T> UnboundedSender<T> {
            pub fn send(&self, value: T) -> Result<(), SendError<T>> {
                self.0.send(value).map_err(|e| SendError(e.0))
            }
        }

        #[derive(Debug)]
        pub struct UnboundedReceiver<T>(Arc<Mutex<std_mpsc::Receiver<T>>>);

        impl<T> UnboundedReceiver<T> {
            pub async fn recv(&mut self) -> Option<T> {
                self.0.lock().ok()?.recv().ok()
            }

            pub fn try_recv(&mut self) -> Result<T, std_mpsc::TryRecvError> {
                self.0
                    .lock()
                    .map_err(|_| std_mpsc::TryRecvError::Disconnected)?
                    .try_recv()
            }
        }

        pub fn unbounded_channel<T>() -> (UnboundedSender<T>, UnboundedReceiver<T>) {
            let (tx, rx) = std_mpsc::channel();
            (UnboundedSender(tx), UnboundedReceiver(Arc::new(Mutex::new(rx))))
        }

        #[derive(Clone, Debug)]
        pub struct Sender<T>(std_mpsc::SyncSender<T>);

        impl<T> Sender<T> {
            pub async fn send(&self, value: T) -> Result<(), SendError<T>> {
                self.0.send(value).map_err(|e| SendError(e.0))
            }
        }

        #[derive(Debug)]
        pub struct Receiver<T>(Arc<Mutex<std_mpsc::Receiver<T>>>);

        impl<T> Receiver<T> {
            pub async fn recv(&mut self) -> Option<T> {
                self.0.lock().ok()?.recv().ok()
            }
        }

        pub fn channel<T>(buffer: usize) -> (Sender<T>, Receiver<T>) {
            let (tx, rx) = std_mpsc::sync_channel(buffer.max(1));
            (Sender(tx), Receiver(Arc::new(Mutex::new(rx))))
        }
    }
}

pub mod fs {
    use std::io;
    use std::path::Path;

    pub async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    pub async fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
        std::fs::write(path, contents)
    }
}
