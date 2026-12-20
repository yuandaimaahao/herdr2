use super::*;

pub(super) async fn message_send(core: Ctx<'_>, p: MessageSendParams) -> Result<MessageResult, RpcError> {
    core.communication.send(p)
}

pub(super) async fn message_read(core: Ctx<'_>, p: MessageReadParams) -> Result<MessageReadResult, RpcError> {
    core.communication.read(p)
}

pub(super) async fn message_wait(core: Ctx<'_>, p: MessageWaitParams) -> Result<MessageReadResult, RpcError> {
    core.communication.wait(p).await
}

pub(super) async fn communication_snapshot(
    core: Ctx<'_>,
    _p: crate::api::types::Empty,
) -> Result<CommunicationSnapshot, RpcError> {
    Ok(core.communication.snapshot())
}

pub(super) async fn message_delivered(core: Ctx<'_>, p: MessageAcknowledgeParams) -> Result<MessageResult, RpcError> {
    core.communication.acknowledge(&p.session_id, &p.message_id, &p.status, &p.source)
}

pub(super) async fn message_cancel(core: Ctx<'_>, mut p: MessageAcknowledgeParams) -> Result<MessageResult, RpcError> {
    p.status = "cancelled".into();
    core.communication.acknowledge(&p.session_id, &p.message_id, &p.status, &p.source)
}

pub(super) async fn message_interrupt(
    core: Ctx<'_>,
    mut p: MessageAcknowledgeParams,
) -> Result<MessageResult, RpcError> {
    p.status = "unknown".into();
    core.communication.acknowledge(&p.session_id, &p.message_id, &p.status, &p.source)
}

pub(super) async fn task_dispatch(core: Ctx<'_>, p: TaskDispatchParams) -> Result<TaskDispatchResult, RpcError> {
    let (task, message) = core.communication.dispatch(p)?;
    Ok(TaskDispatchResult { task, message })
}

pub(super) async fn task_update(core: Ctx<'_>, p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    core.communication.update_task(p)
}

pub(super) async fn task_steer(core: Ctx<'_>, p: TaskSteerParams) -> Result<TaskRecord, RpcError> {
    core.communication.steer_task(p)
}

pub(super) async fn task_ack(core: Ctx<'_>, mut p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    p.status = "acknowledged".into();
    core.communication.update_task(p)
}

pub(super) async fn task_progress(core: Ctx<'_>, mut p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    p.status = "progress".into();
    core.communication.update_task(p)
}

pub(super) async fn task_finish(core: Ctx<'_>, mut p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    p.status = "completed".into();
    core.communication.update_task(p)
}

pub(super) async fn task_cancel(core: Ctx<'_>, mut p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    p.status = "cancelled".into();
    core.communication.update_task(p)
}

pub(super) async fn artifact_read(
    core: Ctx<'_>,
    p: ArtifactReadParams,
) -> Result<crate::communication::ArtifactRecord, RpcError> {
    core.communication.artifact_read(p)
}

pub(super) async fn artifact_create(
    core: Ctx<'_>,
    p: ArtifactCreateParams,
) -> Result<crate::communication::ArtifactRecord, RpcError> {
    core.communication.artifact_create(p)
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct MessageAcknowledgeParams {
    pub session_id: String,
    pub message_id: String,
    pub status: String,
    #[serde(default)]
    pub source: String,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct TaskDispatchResult {
    pub task: TaskRecord,
    pub message: MessageResult,
}
