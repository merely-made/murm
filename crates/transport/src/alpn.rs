#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Alpn(Vec<u8>);

impl Alpn {
    pub fn new(s: &str) -> Self {
        Self(s.as_bytes().to_vec())
    }

    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl AsRef<[u8]> for Alpn {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
