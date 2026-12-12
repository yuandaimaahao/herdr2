//! `cron.*` RPC handlers with multi-device fan-out aggregation (`cron.list`, `cron.runs`)
//! and local device-alias normalization (`on: "local"`, `local/#1`).

use super::{Ctx, from_afar};
use crate::cron::types::*;
use crate::rpc::RpcError;
use serde_json::json;
use std::time::Duration;

fn is_explicit_local(core: Ctx<'_>, on: Option<&str>) -> bool {
    let Some(raw) = on.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let st = core.lock();
    crate::remote::cron::is_local_alias(core, &st, raw)
}

fn strip_local_prefix(core: Ctx<'_>, raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((prefix, rest)) = trimmed.split_once('/')
        && !rest.is_empty()
    {
        let st = core.lock();
        if crate::remote::cron::is_local_alias(core, &st, prefix) {
            return rest.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn strip_local_opt(core: Ctx<'_>, opt: Option<String>) -> Option<String> {
    opt.map(|s| strip_local_prefix(core, &s))
}

pub(super) async fn cron_list(core: Ctx<'_>, p: CronListParams) -> Result<CronListResult, RpcError> {
    let afar = from_afar(core);
    let explicit_local = is_explicit_local(core, p.on.as_deref());
    let mut local = core.cron.list(p.all);
    let remote_machines = if afar || p.here_only || explicit_local {
        Vec::new()
    } else {
        core.lock().machines.clone()
    };
    if remote_machines.is_empty() {
        return Ok(local);
    }

    let mut statuses = Vec::with_capacity(remote_machines.len() + 1);
    statuses.push(CronMachineStatus {
        name: None,
        online: true,
        scheduler_running: local.scheduler_running,
        job_count: local.jobs.len(),
        running_count: local.running_count,
        error: None,
    });

    let asks: Vec<_> = remote_machines
        .iter()
        .map(|m| {
            let core_arc = core.core.clone();
            let m = m.clone();
            let all = p.all;
            tokio::spawn(async move {
                let params = json!({ "all": all, "here_only": true });
                let ask = crate::remote::forward(&core_arc, &m, "cron.list", params);
                let res = match tokio::time::timeout(Duration::from_secs(3), ask).await {
                    Ok(Ok(v)) => Ok(v),
                    Ok(Err(e)) => Err(e.message),
                    Err(_) => Err("timed out querying remote tasks".into()),
                };
                (m.name, res)
            })
        })
        .collect();

    for ask in asks {
        let Ok((m_name, res)) = ask.await else { continue };
        match res {
            Ok(v) => match serde_json::from_value::<CronListResult>(v) {
                Ok(mut remote_res) => {
                    for job in &mut remote_res.jobs {
                        job.machine = Some(m_name.clone());
                    }
                    statuses.push(CronMachineStatus {
                        name: Some(m_name),
                        online: true,
                        scheduler_running: remote_res.scheduler_running,
                        job_count: remote_res.jobs.len(),
                        running_count: remote_res.running_count,
                        error: None,
                    });
                    local.running_count += remote_res.running_count;
                    local.jobs.extend(remote_res.jobs);
                }
                Err(err) => {
                    statuses.push(CronMachineStatus {
                        name: Some(m_name),
                        online: false,
                        scheduler_running: false,
                        job_count: 0,
                        running_count: 0,
                        error: Some(format!("invalid cron.list response: {err}")),
                    });
                }
            },
            Err(err) => {
                statuses.push(CronMachineStatus {
                    name: Some(m_name),
                    online: false,
                    scheduler_running: false,
                    job_count: 0,
                    running_count: 0,
                    error: Some(err),
                });
            }
        }
    }

    local.machines = statuses;
    Ok(local)
}

pub(super) async fn cron_get(core: Ctx<'_>, p: CronGetParams) -> Result<CronJob, RpcError> {
    core.cron.get(&strip_local_prefix(core, &p.job))
}

pub(super) async fn cron_create(core: Ctx<'_>, p: CronCreateParams) -> Result<CronJob, RpcError> {
    core.cron.create(core, p).await
}

pub(super) async fn cron_edit(core: Ctx<'_>, mut p: CronEditParams) -> Result<CronJob, RpcError> {
    p.job = strip_local_prefix(core, &p.job);
    core.cron.edit(core, p).await
}

pub(super) async fn cron_pause(core: Ctx<'_>, mut p: CronPauseParams) -> Result<CronJob, RpcError> {
    p.job = strip_local_prefix(core, &p.job);
    core.cron.pause(core, p)
}

pub(super) async fn cron_resume(core: Ctx<'_>, mut p: CronResumeParams) -> Result<CronJob, RpcError> {
    p.job = strip_local_prefix(core, &p.job);
    core.cron.resume(core, p)
}

pub(super) async fn cron_run(core: Ctx<'_>, mut p: CronRunParams) -> Result<CronRunResult, RpcError> {
    p.job = strip_local_prefix(core, &p.job);
    core.cron.run_manual(core.core, p).await
}

pub(super) async fn cron_cancel(core: Ctx<'_>, mut p: CronCancelParams) -> Result<CronCancelResult, RpcError> {
    p.job = strip_local_prefix(core, &p.job);
    core.cron.cancel(core, p)
}

pub(super) async fn cron_rm(core: Ctx<'_>, mut p: CronRemoveParams) -> Result<CronRemoveResult, RpcError> {
    p.job = strip_local_prefix(core, &p.job);
    core.cron.remove(core, p)
}

pub(super) async fn cron_runs(core: Ctx<'_>, mut p: CronRunsParams) -> Result<CronRunsResult, RpcError> {
    let afar = from_afar(core);
    let explicit_local = is_explicit_local(core, p.on.as_deref());
    p.job = strip_local_opt(core, p.job);
    let limit = p.limit.unwrap_or(20).clamp(1, 500);
    let trash = p.trash;
    let fan_out = !afar && !p.here_only && !explicit_local && p.job.as_deref().map(str::trim).is_none_or(str::is_empty);

    let mut local = core.cron.runs(p)?;
    if !fan_out {
        return Ok(local);
    }

    let remote_machines = core.lock().machines.clone();
    if remote_machines.is_empty() {
        return Ok(local);
    }

    let asks: Vec<_> = remote_machines
        .iter()
        .map(|m| {
            let core_arc = core.core.clone();
            let m = m.clone();
            tokio::spawn(async move {
                let params = json!({ "limit": limit, "trash": trash, "here_only": true });
                let ask = crate::remote::forward(&core_arc, &m, "cron.runs", params);
                let res = tokio::time::timeout(Duration::from_secs(3), ask).await.ok().and_then(Result::ok);
                (m.name, res)
            })
        })
        .collect();

    for ask in asks {
        let Ok((m_name, Some(v))) = ask.await else { continue };
        if let Ok(mut remote_res) = serde_json::from_value::<CronRunsResult>(v) {
            for run in &mut remote_res.runs {
                run.machine = Some(m_name.clone());
            }
            local.trashed_count += remote_res.trashed_count;
            local.runs.extend(remote_res.runs);
        }
    }

    if trash {
        local.runs.sort_by(|a, b| {
            b.trashed_at_ms
                .unwrap_or(0)
                .cmp(&a.trashed_at_ms.unwrap_or(0))
                .then_with(|| b.started_at_ms.cmp(&a.started_at_ms))
        });
    } else {
        local.runs.sort_by(|a, b| b.started_at_ms.cmp(&a.started_at_ms));
    }
    local.runs.truncate(limit);
    Ok(local)
}

pub(super) async fn cron_run_trash(
    core: Ctx<'_>,
    mut p: CronRunTrashParams,
) -> Result<CronRunMutationResult, RpcError> {
    p.run_id = strip_local_opt(core, p.run_id);
    p.job = strip_local_opt(core, p.job);
    core.cron.trash_runs(core.core, p).await
}

pub(super) async fn cron_run_restore(
    core: Ctx<'_>,
    mut p: CronRunRestoreParams,
) -> Result<CronRunMutationResult, RpcError> {
    p.run_id = strip_local_opt(core, p.run_id);
    p.job = strip_local_opt(core, p.job);
    core.cron.restore_runs(core, p)
}

pub(super) async fn cron_run_purge(
    core: Ctx<'_>,
    mut p: CronRunPurgeParams,
) -> Result<CronRunMutationResult, RpcError> {
    p.run_id = strip_local_prefix(core, &p.run_id);
    core.cron.purge_run(core.core, p).await
}

pub(super) async fn cron_runs_empty_trash(
    core: Ctx<'_>,
    mut p: CronRunsEmptyTrashParams,
) -> Result<CronRunMutationResult, RpcError> {
    p.job = strip_local_opt(core, p.job);
    core.cron.empty_runs_trash(core.core, p).await
}

pub(super) async fn cron_output(core: Ctx<'_>, mut p: CronOutputParams) -> Result<CronOutputResult, RpcError> {
    p.run_id = strip_local_opt(core, p.run_id);
    p.job = strip_local_opt(core, p.job);
    core.cron.read_output(p)
}

pub(super) async fn cron_status(core: Ctx<'_>, _: CronStatusParams) -> Result<CronStatusResult, RpcError> {
    Ok(core.cron.status())
}

pub(super) async fn cron_tick(core: Ctx<'_>, p: CronTickParams) -> Result<CronTickResult, RpcError> {
    core.cron.tick(core.core, p.wait).await
}

pub(super) async fn cron_optimize_schedule(
    core: Ctx<'_>,
    p: CronOptimizeScheduleParams,
) -> Result<CronOptimizeScheduleResult, RpcError> {
    crate::ai::optimize_cron_schedule(
        &core.ai,
        &p.schedule,
        p.timezone.as_deref(),
        p.language.as_deref(),
        crate::runtime::now_ms(),
    )
    .await
    .map_err(RpcError::invalid_params)
}
