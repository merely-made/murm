use std::fmt::Display;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MdnsDiscoveryMode {
    Active,
    #[default]
    Passive,
}

impl Display for MdnsDiscoveryMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = match self {
            MdnsDiscoveryMode::Active => "active",
            MdnsDiscoveryMode::Passive => "passive",
        };
        write!(f, "{value}")
    }
}

impl MdnsDiscoveryMode {
    pub fn is_active(&self) -> bool {
        self == &MdnsDiscoveryMode::Active
    }
}
