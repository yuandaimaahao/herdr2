use super::*;

async fn finish_delivery(
    core: Ctx<'_>,
    message: &MessageEnvelope,
    allow_queue: bool,
) -> Result<MessageResult, RpcError> {
    if let Err(err) = crate::communication::delivery::deliver_message_now(core.core, message, "core", allow_queue).await
    {
        if !allow_queue && err.kind == "session_unavailable" {
            let _ = core.communication.abandon_queued(&message.message_id);
        }
        return Err(err);
    }
    core.communication.message_result(&message.message_id)
}

pub(super) async fn message_send(core: Ctx<'_>, p: MessageSendParams) -> Result<MessageResult, RpcError> {
    let allow_queue = p.allow_queue;
    let result = core.communication.send(p)?;
    if result.duplicate {
        return Ok(result);
    }
    finish_delivery(core, &result.message, allow_queue).await
}

pub(super) async fn message_read(core: Ctx<'_>, p: MessageReadParams) -> Result<MessageReadResult, RpcError> {
    let _ = crate::communication::drain_inbox(core.core, &p.session_id).await;
    core.communication.read(p)
}

pub(super) async fn message_wait(core: Ctx<'_>, p: MessageWaitParams) -> Result<MessageReadResult, RpcError> {
    let core_arc = core.core.clone();
    let communication = core.communication.clone();
    let session_id = p.session_id.clone();
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    let drain = tokio::spawn(async move {
        loop {
            let core_changed = core_arc.changed.notified();
            tokio::pin!(core_changed);
            core_changed.as_mut().enable();
            let comm_changed = communication.changed_handle().notified();
            tokio::pin!(comm_changed);
            comm_changed.as_mut().enable();
            let _ = crate::communication::drain_inbox(&core_arc, &session_id).await;
            tokio::select! {
                _ = stop_rx.changed() => break,
                _ = &mut core_changed => {}
                _ = &mut comm_changed => {}
            }
        }
    });
    let result = core.communication.wait(p).await;
    let _ = stop_tx.send(true);
    let _ = drain.await;
    result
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

pub(super) async fn message_cancel(core: Ctx<'_>, p: MessageAcknowledgeParams) -> Result<MessageResult, RpcError> {
    crate::communication::delivery::cancel_or_interrupt(core.core, "cancel", &p.session_id, &p.message_id, &p.source)
        .await
}

pub(super) async fn message_interrupt(core: Ctx<'_>, p: MessageAcknowledgeParams) -> Result<MessageResult, RpcError> {
    crate::communication::delivery::cancel_or_interrupt(core.core, "interrupt", &p.session_id, &p.message_id, &p.source)
        .await
}

pub(super) async fn task_dispatch(core: Ctx<'_>, p: TaskDispatchParams) -> Result<TaskDispatchResult, RpcError> {
    let allow_queue = p.allow_queue;
    let (task, message) = core.communication.dispatch(p)?;
    if message.duplicate {
        return Ok(TaskDispatchResult { task, message });
    }
    let message = finish_delivery(core, &message.message, allow_queue).await?;
    Ok(TaskDispatchResult { task, message })
}

pub(super) async fn task_update(core: Ctx<'_>, p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    let session_id = p.session_id.clone();
    let actor = p.actor.clone();
    let payload = p.payload.clone();
    let idempotency_key = p.idempotency_key.clone();
    let record = core.communication.update_task(p)?;
    let _ = core.core.pair.bridge_worker_task_update(
        core.core,
        &record,
        &session_id,
        &actor,
        &payload,
        idempotency_key.as_deref(),
    );
    Ok(record)
}

pub(super) async fn task_steer(core: Ctx<'_>, p: TaskSteerParams) -> Result<TaskRecord, RpcError> {
    core.communication.steer_task(p)
}

pub(super) async fn task_ack(core: Ctx<'_>, mut p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    p.status = "acknowledged".into();
    task_update(core, p).await
}

pub(super) async fn task_progress(core: Ctx<'_>, mut p: TaskUpdateParams) -> Result<TaskRecord, RpcError> {
    p.status = "progress".into();
    task_update(core, p).await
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
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source: String,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct TaskDispatchResult {
    pub task: TaskRecord,
    pub message: MessageResult,
}
