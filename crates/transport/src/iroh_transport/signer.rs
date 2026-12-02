// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! [`AddressSigner`]: signing through the key iroh already holds
//! (decision 2), so an overlay's address records never need a copy of it.

use std::sync::{Arc, Weak};

/// Signs bytes with an [`IrohTransport`](super::IrohTransport)'s endpoint
/// key, Ed25519.
///
/// Holds the endpoint weakly: an overlay that keeps one does not keep the
/// endpoint, or its key, alive, and an iroh address lookup holding it makes
/// no reference cycle with the endpoint it is registered on.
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

    /// The signature over `bytes`; `None` once the transport is gone.
    pub fn sign(&self, bytes: &[u8]) -> Option<[u8; 64]> {
        let endpoint = self.endpoint.upgrade()?;
        Some(endpoint.secret_key().sign(bytes).to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use crate::IrohTransport;

    /// Same key, same bytes, same signature as signing with the seed itself,
    /// and nothing once the transport has gone.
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
