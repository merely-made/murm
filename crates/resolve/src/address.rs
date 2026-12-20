#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AddressHost {
    LogKey([u8; 32]),
    MootId([u8; 32]),
}

impl AddressHost {
    #[must_use]
    pub fn bytes(&self) -> &[u8; 32] {
        match self {
            Self::LogKey(bytes) | Self::MootId(bytes) => bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MootCollection {
    pub moot_id: [u8; 32],
    pub collection_id: [u8; 32],
    pub page: String,
}

pub trait ReleaseAddress {
    fn host(&self) -> AddressHost;

    fn collection(&self) -> Option<MootCollection>;

    fn pin(&self) -> Option<[u8; 32]>;

    fn path(&self) -> &str;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LogAddress {
    pub key: [u8; 32],
    pub path: String,
    pub pin: Option<[u8; 32]>,
}

impl LogAddress {
    #[must_use]
    pub fn new(key: [u8; 32], path: impl Into<String>) -> Self {
        Self {
            key,
            path: path.into(),
            pin: None,
        }
    }

    #[must_use]
    pub fn pinned(mut self, edition: [u8; 32]) -> Self {
        self.pin = Some(edition);
        self
    }
}

impl ReleaseAddress for LogAddress {
    fn host(&self) -> AddressHost {
        AddressHost::LogKey(self.key)
    }

    fn collection(&self) -> Option<MootCollection> {
        None
    }

    fn pin(&self) -> Option<[u8; 32]> {
        self.pin
    }

    fn path(&self) -> &str {
        &self.path
    }
}
