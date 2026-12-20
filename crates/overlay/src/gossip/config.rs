pub const DEFAULT_MAX_MESSAGE_SIZE: usize = 4096;

pub type MembershipConfig = iroh_gossip::MembershipConfig;

pub type BroadcastConfig = iroh_gossip::BroadcastConfig;

#[derive(Clone, Debug)]
pub struct GossipConfig {
    pub membership: MembershipConfig,

    pub broadcast: BroadcastConfig,

    pub max_message_size: usize,
}

impl Default for GossipConfig {
    fn default() -> Self {
        Self {
            membership: Default::default(),
            broadcast: Default::default(),
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
        }
    }
}
