import { useState } from "react";
import {
  effectiveChangePreview,
  priorEvidenceRows,
  rebaseCommand,
  showSpecMeta,
  unconfirmedRevisions,
} from "../governance";
import { useT } from "../i18n";
import type { Attempt, Task } from "../types";

export function DeliveryMetaSection({
  task,
  attempts,
  variant = "panel",
}: {
  task: Task;
  attempts: readonly Attempt[];
  variant?: "panel" | "attempt";
}) {
  const { t } = useT();
  const [copied, setCopied] = useState(false);
  const unconfirmed = variant === "attempt"
    ? (attempts[0]?.unconfirmedRevisions ?? [])
    : unconfirmedRevisions(attempts);
  const prior = variant === "panel" ? priorEvidenceRows(task.delivery?.priorEvidence ?? []) : [];
  const spec = showSpecMeta(task, variant === "attempt" ? attempts : attempts);
  const command = variant === "panel" ? rebaseCommand(task, attempts) : null;
  if (prior.length === 0 && !spec && !command && unconfirmed.length === 0) return null;
  return (
    <section className="del-meta">
      {prior.length > 0 && (
        <div>
          <div className="panel-field__key">{t("del.prior", { n: prior.length })}</div>
          <ul className="del-meta__list">
            {prior.map((row) => (
              <li key={`${row.sha}:${row.recoveryRef}`}>
                <span className="mono">{row.sha}</span>
                {row.superseded && <span className="micro-badge">{t("del.superseded")}</span>}
                {row.hadVerify && <span className="micro-badge">{t("del.verify")}</span>}
                {row.hadReview && <span className="micro-badge">{t("del.review")}</span>}
                <span className="mono hint">{row.recoveryRef}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {(spec || unconfirmed.length > 0) && (
        <div>
          <div className="del-meta__head">
            {(task.specVersion ?? 0) > 0 && <span className="micro-badge">{t("del.spec", { n: task.specVersion ?? 0 })}</span>}
            {unconfirmed.length > 0 && <span className="daemon-pill daemon-pill--warn">{t("del.unconfirmed")}</span>}
          </div>
          {variant === "panel" && <p className="del-meta__change">{effectiveChangePreview(task)}</p>}
        </div>
      )}
      {command && (
        <div className="gov-cmd">
          <span className="gov-cmd__label">{t("del.rebase")}</span>
          <code className="mono">{command}</code>
          <button
            type="button"
            className="btn btn--ghost btn--xs"
            onClick={() => {
              void navigator.clipboard?.writeText(command).then(() => {
                setCopied(true);
                window.setTimeout(() => setCopied(false), 1200);
              });
            }}
          >
            {copied ? t("gov.copied") : t("gov.copy")}
          </button>
        </div>
      )}
    </section>
  );
}
