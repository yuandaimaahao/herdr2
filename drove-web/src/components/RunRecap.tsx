import { useEffect, useState } from "react";
import { fetchRunRecap } from "../api";
import { useT } from "../i18n";
import { isMock } from "../mock";
import type { Run, RunRecapSnapshot } from "../types";
import { StatusBadge } from "./WorkbenchShell";

export function RunRecap({ run, onOpenTask }: { run: Run; onOpenTask: (id: string) => void }) {
  const { t } = useT();
  const [request, setRequest] = useState(0);
  const [data, setData] = useState<RunRecapSnapshot | null>(null);
  const [error, setError] = useState(false);
  const loading = request > 0 && !data && !error;
  useEffect(() => {
    if (!request) return;
    const ctl = new AbortController();
    fetchRunRecap(run.id, ctl.signal).then((result) => {
      if (!ctl.signal.aborted) setData(result);
    }).catch(() => {
      if (!ctl.signal.aborted) setError(true);
    });
    return () => ctl.abort();
  }, [run.id, request]);
  if (isMock()) return null;

  return (
    <div className="wb-card">
      <div className="wb-subcard__head">
        <h3 className="wb-card__title">{t("recap.title")}</h3>
        <button type="button" className="btn btn--ghost btn--sm" disabled={loading} onClick={() => {
          setError(false);
          setData(null);
          setRequest((n) => n + 1);
        }}>
          {loading ? t("panel.loading") : request ? t("wb.refresh") : t("recap.show")}
        </button>
      </div>
      <p className="hint">{t(run.goal?.batchApproval === "medium" ? "recap.medium"
        : run.goal?.batchApproval === "low" ? "recap.low" : "recap.off")}</p>
      <code className="mono hint">h2 drove candidates {run.id}</code>
      {error && <p role="alert">{t("recap.error")}</p>}
      {data?.metrics && (
        <div className="wb-subcard">
          <p>{t("recap.queue", { running: data.metrics.running, max: data.metrics.maxConcurrency,
            ready: data.metrics.ready, retries: data.metrics.retries, total: data.metrics.attempts })}</p>
          <p className="hint">{t("recap.usage", { tokens: data.metrics.tokens, cost: data.metrics.cost?.toFixed(4) ?? "—",
            priced: data.metrics.pricedAttempts, p95: data.metrics.p95AttemptMs ?? "—" })}</p>
          {data.metrics.bottleneck && <button type="button" className="btn btn--ghost btn--sm"
            onClick={() => onOpenTask(data.metrics!.bottleneck!.taskId)}>
            {t("recap.bottleneck", { count: data.metrics.bottleneck.waiting, task: data.metrics.bottleneck.taskId })}
          </button>}
          {data.notice && !data.notice.acknowledgedAt &&
            <p><code className="mono hint">h2 drove ack-notice {run.id} {data.notice.id}</code></p>}
          {data.batches?.map((b) => <p className="hint" key={b.id}>
            {t("recap.batch", { id: b.id, done: b.completed, total: b.items.length, state: b.state })}
          </p>)}
        </div>
      )}
      {data && (
        <>
          {data.tasks.map((task) => {
            const action = data.nextActions.find((a) => a.taskId === task.id);
            return (
              <div key={task.id} className="wb-subcard">
                <div className="wb-subcard__head">
                  <button type="button" className="btn btn--ghost btn--sm" onClick={() => onOpenTask(task.id)}>
                    {task.key}
                  </button>
                  <StatusBadge token={task.status}>{t(`status.${task.status}`)}</StatusBadge>
                </div>
                {action?.kind === "inspect_integration" && <strong>{t("recap.interrupted")}</strong>}
                {action?.recommendation && <strong>{t(`recap.${action.recommendation}`)}</strong>}
                {(action?.failureSummary || task.summary) && <p className="hint">{action?.failureSummary || task.summary}</p>}
              </div>
            );
          })}
          <p className="hint">{t("recap.more", { count: data.omitted.tasks })}</p>
          <code className="mono hint">h2 drove wait {run.id} --now --json</code>
        </>
      )}
    </div>
  );
}
