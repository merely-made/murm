use std::future::Future;

use muniment::Backend;
use stickleback::{
    GROUP_KEY_LANE, GroupKeyAdmission, GroupKeyExt, GroupKeyLane, GroupKeyLaneError,
    GroupSessionDispatch, JoinError, Operation, group_key_sync_topic, lane_id,
};

use crate::{JoinedSpace, PeerSource, SpaceHost};

pub trait GroupKeySync {
    fn join(
        &self,
        host: &SpaceHost,
        peers: &impl PeerSource,
    ) -> impl Future<Output = Result<JoinedSpace<GroupKeyExt>, JoinError>> + Send;

    fn publish(
        &self,
        joined: &JoinedSpace<GroupKeyExt>,
        dispatch: &GroupSessionDispatch,
    ) -> impl Future<Output = Result<Operation<GroupKeyExt>, GroupKeyLaneError>> + Send;
}

impl<B: Backend + Clone + Send + Sync + 'static> GroupKeySync for GroupKeyLane<B> {
    async fn join(
        &self,
        host: &SpaceHost,
        peers: &impl PeerSource,
    ) -> Result<JoinedSpace<GroupKeyExt>, JoinError> {
        let receiver = self.receiver();
        JoinedSpace::join::<_, u64, _, _>(
            host,
            peers,
            lane_id(GROUP_KEY_LANE, self.group().0),
            self.sync_store(),
            group_key_sync_topic(self.group()),
            move |operation: Operation<GroupKeyExt>| {
                let receiver = receiver.clone();
                async move {
                    matches!(
                        receiver.accept(&operation).await,
                        Ok(GroupKeyAdmission::Inserted { .. })
                    )
                }
            },
        )
        .await
    }

    async fn publish(
        &self,
        joined: &JoinedSpace<GroupKeyExt>,
        dispatch: &GroupSessionDispatch,
    ) -> Result<Operation<GroupKeyExt>, GroupKeyLaneError> {
        let operation = self.author_dispatch(dispatch).await?;
        joined.publish(operation.clone())?;
        Ok(operation)
    }
}
