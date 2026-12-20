use crate::dial::HolderTarget;

pub use transport::Resolution;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataVisible {
    Plain,
    Sealed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivacyTier {
    pub data: DataVisible,
    pub resolution: Resolution,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarrierClass {
    InProcess,
    Iroh,
    NoiseTcp,
    Reticulum,
    I2p,
    Onion,
}

impl CarrierClass {
    pub fn resolution(self) -> Resolution {
        match self {
            Self::Iroh | Self::NoiseTcp => Resolution::NetworkAddress,
            Self::Reticulum => Resolution::MeshPseudonym,
            Self::I2p | Self::Onion | Self::InProcess => Resolution::Hidden,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PoolId {
    PersonalMesh,
    Named(String),
}

#[derive(Clone, Copy, Debug)]
pub struct PoolRoute {
    pub target: HolderTarget,
    pub class: CarrierClass,
}

#[derive(Clone, Debug)]
pub struct Pool {
    pub id: PoolId,
    pub routes: Vec<PoolRoute>,
}

#[derive(Clone, Debug)]
pub struct PoolSetting {
    pub pools: Vec<Pool>,
    pub selected: Vec<PoolId>,
    pub floor: Resolution,
}

#[derive(Clone, Copy, Debug)]
pub struct Planned<'a> {
    pub pool: &'a PoolId,
    pub route: &'a PoolRoute,
    pub tier: PrivacyTier,
}

#[derive(Clone, Copy, Debug)]
pub struct Refused<'a> {
    pub pool: &'a PoolId,
    pub route: &'a PoolRoute,
    pub tier: PrivacyTier,
}

#[derive(Debug, Default)]
pub struct Plan<'a> {
    pub routes: Vec<Planned<'a>>,
    pub below_floor: Vec<Refused<'a>>,
    pub unknown_pools: Vec<&'a PoolId>,
}

impl Plan<'_> {
    pub fn targets(&self) -> Vec<HolderTarget> {
        self.routes
            .iter()
            .map(|planned| planned.route.target)
            .collect()
    }
}

impl PoolSetting {
    pub fn plan(&self, sealed: bool) -> Plan<'_> {
        let data = if sealed {
            DataVisible::Sealed
        } else {
            DataVisible::Plain
        };
        let mut plan = Plan::default();
        for id in &self.selected {
            let Some(pool) = self.pools.iter().find(|pool| pool.id == *id) else {
                plan.unknown_pools.push(id);
                continue;
            };
            for route in &pool.routes {
                let tier = PrivacyTier {
                    data,
                    resolution: route.class.resolution(),
                };
                if tier.resolution >= self.floor {
                    plan.routes.push(Planned {
                        pool: &pool.id,
                        route,
                        tier,
                    });
                } else {
                    plan.below_floor.push(Refused {
                        pool: &pool.id,
                        route,
                        tier,
                    });
                }
            }
        }
        plan
    }
}
