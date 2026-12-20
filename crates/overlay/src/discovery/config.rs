#[derive(Clone, Debug)]
pub struct DiscoveryConfig {
    pub random_walkers_count: usize,

    pub reset_walk_probability: f64,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            random_walkers_count: 2,
            reset_walk_probability: 0.02,
        }
    }
}
