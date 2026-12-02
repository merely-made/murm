// SPDX-License-Identifier: MIT OR Apache-2.0

use ractor::thread_local::{ThreadLocalActor, ThreadLocalActorSpawner};

use crate::address_book::actor::AddressBookActor;
use crate::address_book::store::AddressBookStoreHandle;
use crate::address_book::{AddressBook, AddressBookError};

pub struct Builder {
    pub(crate) store: Option<AddressBookStoreHandle>,
}

impl Builder {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self { store: None }
    }

    pub fn store(mut self, store: AddressBookStoreHandle) -> Self {
        self.store = Some(store);
        self
    }

    pub async fn spawn(self) -> Result<AddressBook, AddressBookError> {
        // No default backend: the host supplies the store.
        let store = self.store.ok_or(AddressBookError::NoStore)?;

        let (actor_ref, _) = {
            let thread_pool = ThreadLocalActorSpawner::new();
            let args = (store,);
            AddressBookActor::spawn(None, args, thread_pool).await?
        };

        Ok(AddressBook::new(Some(actor_ref)))
    }
}
