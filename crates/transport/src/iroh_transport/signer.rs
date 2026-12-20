use std::sync::{Arc, Weak};

#[derive(Clone)]
pub struct AddressSigner {
    endpoint: Weak<iroh::Endpoint>,
}

impl std::fmt::Debug for AddressSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressSigner").finish_non_exhaustive()
    }
}

impl AddressSigner {
    pub(super) fn new(endpoint: &Arc<iroh::Endpoint>) -> Self {
        Self {
            endpoint: Arc::downgrade(endpoint),
        }
    }

    pub fn sign(&self, bytes: &[u8]) -> Option<[u8; 64]> {
        let endpoint = self.endpoint.upgrade()?;
        Some(endpoint.secret_key().sign(bytes).to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use crate::IrohTransport;

    #[tokio::test]
    async fn signs_with_the_endpoint_key_until_the_transport_goes() {
        let seed = [9u8; 32];
        let transport = IrohTransport::builder_from_seed_ref(&seed)
            .loopback()
            .bind()
            .await
            .unwrap();
        let signer = transport.address_signer();
        let expected = iroh::SecretKey::from_bytes(&seed)
            .sign(b"record")
            .to_bytes();
        assert_eq!(signer.sign(b"record"), Some(expected));
        transport.close().await.unwrap();
        drop(transport);
        assert_eq!(signer.sign(b"record"), None);
    }
}
