use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::task::JoinHandle;

use crate::MAX_FRAME_PAYLOAD_BYTES;
use crate::native::error::NativeError;
use crate::native::session::{FrameReader, FrameWriter};

pub const STREAM_BUFFER_BYTES: usize = 4 * MAX_FRAME_PAYLOAD_BYTES;

#[derive(Debug)]
pub enum PumpEnd {
    PeerClosed,
    StreamClosed,
    Carrier(NativeError),
    Stream(std::io::Error),
}

impl std::fmt::Display for PumpEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PumpEnd::PeerClosed => write!(f, "the peer closed the carrier"),
            PumpEnd::StreamClosed => write!(f, "the stream was closed locally"),
            PumpEnd::Carrier(error) => write!(f, "carrier failed: {error}"),
            PumpEnd::Stream(error) => write!(f, "stream failed: {error}"),
        }
    }
}

impl PumpEnd {
    pub fn is_clean(&self) -> bool {
        matches!(self, PumpEnd::PeerClosed | PumpEnd::StreamClosed)
    }
}

pub fn stream_over_frames(
    reader: FrameReader,
    writer: FrameWriter,
) -> (DuplexStream, JoinHandle<PumpEnd>) {
    stream_over_frames_with(reader, writer, STREAM_BUFFER_BYTES)
}

pub fn stream_over_frames_with(
    mut reader: FrameReader,
    writer: FrameWriter,
    buffer_bytes: usize,
) -> (DuplexStream, JoinHandle<PumpEnd>) {
    let (near, far) = tokio::io::duplex(buffer_bytes);
    let (mut far_read, mut far_write) = tokio::io::split(far);

    let pump = tokio::spawn(async move {
        let mut outbound = vec![0u8; MAX_FRAME_PAYLOAD_BYTES];
        loop {
            tokio::select! {
                frame = reader.recv_frame() => match frame {
                    Ok(Some(payload)) => {
                        if let Err(error) = far_write.write_all(&payload).await {
                            return stream_end(error);
                        }
                    }
                    Ok(None) => return PumpEnd::PeerClosed,
                    Err(error) => return PumpEnd::Carrier(error),
                },
                read = far_read.read(&mut outbound) => match read {
                    Ok(0) => return PumpEnd::StreamClosed,
                    Ok(n) => {
                        if let Err(error) = writer.send_frame(&outbound[..n]).await {
                            return PumpEnd::Carrier(error);
                        }
                    }
                    Err(error) => return stream_end(error),
                },
            }
        }
    });

    (near, pump)
}

fn stream_end(error: std::io::Error) -> PumpEnd {
    match error.kind() {
        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::UnexpectedEof => PumpEnd::StreamClosed,
        _ => PumpEnd::Stream(error),
    }
}
