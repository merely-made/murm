use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use snow::TransportState;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

pub(super) const MAX_MESSAGE: usize = 65535;
pub(crate) const MAX_PLAINTEXT: usize = MAX_MESSAGE - 16;

pub(super) async fn read_frame_limited<S>(stream: &mut S, maximum: usize) -> io::Result<Vec<u8>>
where
    S: AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let mut length = [0u8; 2];
    stream.read_exact(&mut length).await?;
    let length = usize::from(u16::from_be_bytes(length));
    if length > maximum {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "noise frame limit",
        ));
    }
    let mut frame = vec![0u8; length];
    stream.read_exact(&mut frame).await?;
    Ok(frame)
}

pub(super) async fn write_frame<S>(stream: &mut S, message: &[u8]) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let length = u16::try_from(message.len())
        .map_err(|_| io::Error::other("noise message exceeds 65535"))?;
    stream.write_all(&length.to_be_bytes()).await?;
    stream.write_all(message).await?;
    stream.flush().await
}

pub struct NoiseStream<S> {
    inner: S,
    session: TransportState,
    plaintext: Vec<u8>,
    plaintext_at: usize,
    read_state: ReadState,
    pending_write: Vec<u8>,
    pending_at: usize,
}

enum ReadState {
    Length { buffer: [u8; 2], filled: usize },
    Body { buffer: Vec<u8>, filled: usize },
}

impl<S> NoiseStream<S> {
    pub(super) fn new(inner: S, session: TransportState) -> Self {
        Self {
            inner,
            session,
            plaintext: Vec::new(),
            plaintext_at: 0,
            read_state: ReadState::Length {
                buffer: [0u8; 2],
                filled: 0,
            },
            pending_write: Vec::new(),
            pending_at: 0,
        }
    }

    pub fn peer_static_key(&self) -> Option<&[u8]> {
        self.session.get_remote_static()
    }
}

impl<S> std::fmt::Debug for NoiseStream<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoiseStream").finish_non_exhaustive()
    }
}

impl<S> AsyncRead for NoiseStream<S>
where
    S: AsyncRead + Unpin,
{
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();

        loop {
            if this.plaintext_at < this.plaintext.len() {
                let available = &this.plaintext[this.plaintext_at..];
                let take = available.len().min(buf.remaining());
                buf.put_slice(&available[..take]);
                this.plaintext_at += take;
                if this.plaintext_at == this.plaintext.len() {
                    this.plaintext.clear();
                    this.plaintext_at = 0;
                }
                return Poll::Ready(Ok(()));
            }

            match &mut this.read_state {
                ReadState::Length { buffer, filled } => {
                    let mut read = ReadBuf::new(&mut buffer[*filled..]);
                    match Pin::new(&mut this.inner).poll_read(cx, &mut read) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(())) => {
                            let got = read.filled().len();
                            if got == 0 {
                                return Poll::Ready(if *filled == 0 {
                                    Ok(())
                                } else {
                                    Err(io::ErrorKind::UnexpectedEof.into())
                                });
                            }
                            *filled += got;
                            if *filled == 2 {
                                let length = usize::from(u16::from_be_bytes(*buffer));
                                this.read_state = ReadState::Body {
                                    buffer: vec![0u8; length],
                                    filled: 0,
                                };
                            }
                        },
                    }
                },
                ReadState::Body { buffer, filled } => {
                    if *filled < buffer.len() {
                        let mut read = ReadBuf::new(&mut buffer[*filled..]);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut read) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(())) => {
                                let got = read.filled().len();
                                if got == 0 {
                                    return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                                }
                                *filled += got;
                            },
                        }
                    }
                    if *filled == buffer.len() {
                        let mut plaintext = vec![0u8; buffer.len()];
                        let written = this
                            .session
                            .read_message(buffer, &mut plaintext)
                            .map_err(|e| io::Error::other(format!("noise decrypt: {e}")))?;
                        plaintext.truncate(written);
                        this.plaintext = plaintext;
                        this.plaintext_at = 0;
                        this.read_state = ReadState::Length {
                            buffer: [0u8; 2],
                            filled: 0,
                        };
                    }
                },
            }
        }
    }
}

impl<S> AsyncWrite for NoiseStream<S>
where
    S: AsyncWrite + Unpin,
{
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();

        while this.pending_at < this.pending_write.len() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.pending_write[this.pending_at..]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => this.pending_at += n,
            }
        }
        this.pending_write.clear();
        this.pending_at = 0;

        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        let take = buf.len().min(MAX_PLAINTEXT);
        let mut ciphertext = vec![0u8; take + 16];
        let written = this
            .session
            .write_message(&buf[..take], &mut ciphertext)
            .map_err(|e| io::Error::other(format!("noise encrypt: {e}")))?;

        let length =
            u16::try_from(written).map_err(|_| io::Error::other("noise message exceeds 65535"))?;
        this.pending_write.reserve(2 + written);
        this.pending_write.extend_from_slice(&length.to_be_bytes());
        this.pending_write.extend_from_slice(&ciphertext[..written]);

        while this.pending_at < this.pending_write.len() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.pending_write[this.pending_at..]) {
                Poll::Pending => break,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => this.pending_at += n,
            }
        }
        Poll::Ready(Ok(take))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while this.pending_at < this.pending_write.len() {
            match Pin::new(&mut this.inner).poll_write(cx, &this.pending_write[this.pending_at..]) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => this.pending_at += n,
            }
        }
        this.pending_write.clear();
        this.pending_at = 0;
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut *this).poll_flush(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => Pin::new(&mut this.inner).poll_shutdown(cx),
        }
    }
}
