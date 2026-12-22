use identity::{Ed25519Keypair, Ed25519PublicKey, Ed25519Signature};

const DOMAIN: &[u8] = b"murm-holder/ack/v2";

pub const ACK_LEN: usize = 32 * 4 + 4 + 1 + 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AckError {
    #[error("malformed acknowledgement")]
    Malformed,
    #[error("acknowledgement is from a different holder")]
    WrongHolder,
    #[error("acknowledgement is for a different log")]
    WrongLog,
    #[error("acknowledgement does not answer this challenge")]
    WrongChallenge,
    #[error("acknowledgement signature does not verify")]
    BadSignature,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ack {
    pub holder: [u8; 32],
    pub log: [u8; 32],
    pub head: [u8; 32],
    pub seq: u32,
    pub challenge: [u8; 32],
    pub content: bool,
    signature: [u8; 64],
}

fn signing_bytes(
    holder: &[u8; 32],
    log: &[u8; 32],
    head: &[u8; 32],
    seq: u32,
    challenge: &[u8; 32],
    content: bool,
) -> Vec<u8> {
    let mut out = DOMAIN.to_vec();
    for part in [holder, log, head, challenge] {
        out.extend_from_slice(part);
    }
    out.extend_from_slice(&seq.to_be_bytes());
    out.push(u8::from(content));
    out
}

impl Ack {
    pub fn sign(
        holder: &Ed25519Keypair,
        log: [u8; 32],
        head: [u8; 32],
        seq: u32,
        challenge: [u8; 32],
        content: bool,
    ) -> Self {
        let key = holder.public_key().to_bytes();
        let signature = holder
            .sign(&signing_bytes(&key, &log, &head, seq, &challenge, content))
            .to_bytes();
        Self {
            holder: key,
            log,
            head,
            seq,
            challenge,
            content,
            signature,
        }
    }

    pub fn verify(
        &self,
        holder: &[u8; 32],
        log: &[u8; 32],
        challenge: &[u8; 32],
    ) -> Result<(), AckError> {
        if self.holder != *holder {
            return Err(AckError::WrongHolder);
        }
        if self.log != *log {
            return Err(AckError::WrongLog);
        }
        if self.challenge != *challenge {
            return Err(AckError::WrongChallenge);
        }
        let key = Ed25519PublicKey::from_bytes(&self.holder).map_err(|_| AckError::Malformed)?;
        let message = signing_bytes(
            &self.holder,
            &self.log,
            &self.head,
            self.seq,
            &self.challenge,
            self.content,
        );
        if key.verify(&message, &Ed25519Signature::from_bytes(&self.signature)) {
            Ok(())
        } else {
            Err(AckError::BadSignature)
        }
    }

    pub fn encode(&self) -> [u8; ACK_LEN] {
        let mut out = [0u8; ACK_LEN];
        let mut at = 0;
        for part in [&self.holder, &self.log, &self.head, &self.challenge] {
            out[at..at + 32].copy_from_slice(part);
            at += 32;
        }
        out[at..at + 4].copy_from_slice(&self.seq.to_be_bytes());
        out[at + 4] = u8::from(self.content);
        out[at + 5..].copy_from_slice(&self.signature);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, AckError> {
        if bytes.len() != ACK_LEN {
            return Err(AckError::Malformed);
        }
        if bytes[132] > 1 {
            return Err(AckError::Malformed);
        }
        let take = |from: usize| <[u8; 32]>::try_from(&bytes[from..from + 32]).expect("32 bytes");
        Ok(Self {
            holder: take(0),
            log: take(32),
            head: take(64),
            challenge: take(96),
            seq: u32::from_be_bytes(bytes[128..132].try_into().expect("4 bytes")),
            content: bytes[132] == 1,
            signature: bytes[133..].try_into().expect("64 bytes"),
        })
    }
}
