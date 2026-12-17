import { useState } from "react";
import { GOVERNANCE_COMMANDS, governanceNeedsWarning } from "../governance";
import { useT } from "../i18n";
import type { WorktreeGovernanceSummary } from "../types";

const CHIPS = ["occupied", "retired", "quarantined", "retry", "unverified", "orphans"] as const;

function CopyLine({ label, command }: { label: string; command: string }) {
  const { t } = useT();
  const [copied, setCopied] = useState(false);
  return (
    <div className="gov-cmd">
      <span className="gov-cmd__label">{label}</span>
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
  );
}

export function WorktreeGovernanceCard({ summary }: { summary: WorktreeGovernanceSummary }) {
  const { t } = useT();
  const warn = governanceNeedsWarning(summary);
  return (
    <section className={`wb-card daemon-card gov-card${warn ? " gov-card--warn" : ""}`}>
      <div className="daemon-card__head">
        <h4 className="wb-card__title">{t("gov.title")}</h4>
        <span className={`daemon-pill ${warn ? "daemon-pill--warn" : "daemon-pill--ok"}`}>
          {warn ? t("gov.warn") : t("gov.ok")}
        </span>
      </div>
      <div className="gov-chips">
        {CHIPS.map((key) => (
          <span key={key} className={`gov-chip${summary[key] > 0 && key !== "occupied" && key !== "retired" ? " gov-chip--hot" : ""}`}>
            <span>{t(`gov.${key}`)}</span>
            <strong className="mono">{summary[key]}</strong>
          </span>
        ))}
      </div>
      {summary.attentionItems.length > 0 && (
        <ul className="gov-list">
          {summary.attentionItems.map((item, index) => (
            <li key={`${item.state}:${item.runId}:${index}`}>
              <span className="micro-badge">{item.state}</span>
              <span className="mono">{item.runId}</span>
              <span>{item.reason}</span>
              <span className="hint">{t("gov.uncovered", { n: item.uncoveredCount })}</span>
              {item.recoveryRefs.length > 0 && (
                <span className="mono hint">{item.recoveryRefs.join(" ")}</span>
              )}
            </li>
          ))}
        </ul>
      )}
      <div className="gov-cmds">
        {GOVERNANCE_COMMANDS.map((item) => (
          <CopyLine key={item.command} label={t(item.key)} command={item.command} />
        ))}
      </div>
    </section>
  );
}
