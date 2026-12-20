use std::time::Duration;

pub use insigne::document::PersonaError;
use insigne::document::persona::PersonaDocument;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{Directory, ListedDevice, Refused, Uuid, device};
use crate::PeerID;

const FRAME_VERSION: u8 = 2;
const KIND_DOCUMENTS: u8 = 1;
const KIND_PROOF: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presented {
    pub persona: String,
    pub device: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offered {
    Documents(Presented),
    Proof(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorLimits {
    pub max_document: usize,
    pub wait: Duration,
}

impl Default for DoorLimits {
    fn default() -> Self {
        Self {
            max_document: 64 * 1024,
            wait: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DoorError {
    #[error("the other end did not present in time")]
    TimedOut,
    #[error("the door exchange failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the presented frame is not one this build reads")]
    Malformed,
    #[error("a presented document is over the limit")]
    TooLarge,
    #[error("the presented persona is not accepted")]
    NotAccepted,
    #[error("a presented document does not verify: {0}")]
    Invalid(PersonaError),
    #[error(transparent)]
    Refused(#[from] Refused),
}

async fn within<T>(
    wait: Duration,
    work: impl Future<Output = std::io::Result<T>>,
) -> Result<T, DoorError> {
    match tokio::time::timeout(wait, work).await {
        Ok(done) => Ok(done?),
        Err(_) => Err(DoorError::TimedOut),
    }
}

fn part(frame: &mut Vec<u8>, bytes: &[u8], limits: &DoorLimits) -> Result<(), DoorError> {
    let length = u32::try_from(bytes.len()).map_err(|_| DoorError::TooLarge)?;
    if bytes.len() > limits.max_document {
        return Err(DoorError::TooLarge);
    }
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(bytes);
    Ok(())
}

pub async fn send_offered<S: AsyncWrite + Unpin>(
    stream: &mut S,
    ours: &Offered,
    limits: &DoorLimits,
) -> Result<(), DoorError> {
    let mut frame = vec![FRAME_VERSION];
    match ours {
        Offered::Documents(presented) => {
            frame.push(KIND_DOCUMENTS);
            part(&mut frame, presented.persona.as_bytes(), limits)?;
            part(&mut frame, presented.device.as_bytes(), limits)?;
        },
        Offered::Proof(proof) => {
            frame.push(KIND_PROOF);
            part(&mut frame, proof, limits)?;
        },
    }
    within(limits.wait, async {
        stream.write_all(&frame).await?;
        stream.flush().await
    })
    .await
}

async fn read_part<S: AsyncRead + Unpin>(
    stream: &mut S,
    limits: &DoorLimits,
) -> std::io::Result<Result<Vec<u8>, DoorError>> {
    let length = stream.read_u32().await? as usize;
    if length > limits.max_document {
        return Ok(Err(DoorError::TooLarge));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(Ok(bytes))
}

pub async fn read_offered<S: AsyncRead + Unpin>(
    stream: &mut S,
    limits: &DoorLimits,
) -> Result<Offered, DoorError> {
    let read = async {
        if stream.read_u8().await? != FRAME_VERSION {
            return Ok(Err(DoorError::Malformed));
        }
        match stream.read_u8().await? {
            KIND_DOCUMENTS => {},
            KIND_PROOF => return Ok(read_part(stream, limits).await?.map(Offered::Proof)),
            _ => return Ok(Err(DoorError::Malformed)),
        }
        let mut texts = Vec::with_capacity(2);
        for _ in 0..2 {
            let bytes = match read_part(stream, limits).await? {
                Ok(bytes) => bytes,
                Err(error) => return Ok(Err(error)),
            };
            match String::from_utf8(bytes) {
                Ok(text) => texts.push(text),
                Err(_) => return Ok(Err(DoorError::Malformed)),
            }
        }
        let device = texts.pop().unwrap_or_default();
        let persona = texts.pop().unwrap_or_default();
        Ok(Ok(Offered::Documents(Presented { persona, device })))
    };
    within(limits.wait, read).await?
}

pub fn take_presented(
    directory: &mut Directory,
    presented: &Presented,
    carrier: Option<PeerID>,
    accepts: impl FnOnce(&Uuid, &[u8; 32]) -> bool,
) -> Result<ListedDevice, DoorError> {
    let carrier = carrier.ok_or(Refused::Unauthenticated)?;
    let read = PersonaDocument::parse_signed(&presented.persona).map_err(DoorError::Invalid)?;
    let master = *read.document().controller();
    let persona = insigne::persona_uuid(&master);
    if !accepts(&persona, &master) {
        return Err(DoorError::NotAccepted);
    }
    directory
        .take_persona(&presented.persona)
        .map_err(DoorError::Invalid)?;
    directory
        .take_device(&presented.device)
        .map_err(DoorError::Invalid)?;
    Ok(device(directory.carrier_of(&persona, &carrier.to_bytes()))?)
}

pub async fn accept_at_door<S, T, F>(
    stream: &mut S,
    peer: Option<PeerID>,
    ours: &Offered,
    limits: &DoorLimits,
    admit: F,
) -> Result<T, DoorError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&Offered, Option<PeerID>) -> Result<T, DoorError>,
{
    let theirs = read_offered(stream, limits).await?;
    let admitted = admit(&theirs, peer)?;
    send_offered(stream, ours, limits).await?;
    Ok(admitted)
}

pub async fn dial_at_door<S, T, F>(
    stream: &mut S,
    carrier: PeerID,
    ours: &Offered,
    limits: &DoorLimits,
    admit: F,
) -> Result<T, DoorError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&Offered, Option<PeerID>) -> Result<T, DoorError>,
{
    send_offered(stream, ours, limits).await?;
    let theirs = read_offered(stream, limits).await?;
    admit(&theirs, Some(carrier))
}
