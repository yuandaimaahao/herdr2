import { awarenessWarningKey, labeledToken } from "../governance";
import { useT } from "../i18n";
import type { CoordinatorAwareness } from "../types";

function labelFor(t: (key: string) => string, prefix: "aware.src" | "aware.evt", value?: string): string | null {
  if (!value) return null;
  const key = labeledToken(prefix, value);
  if (!key) return null;
  const text = t(key);
  return text === key ? value : text;
}

export function CoordinatorAwarenessBar({ awareness }: { awareness: CoordinatorAwareness }) {
  const { t } = useT();
  const warning = awarenessWarningKey(awareness);
  const chips = [
    ["aware.launch", labelFor(t, "aware.src", awareness.launchSource)],
    ["aware.cli", awareness.cliKind],
    ["aware.hook", awareness.lastHook],
    ["aware.context", labelFor(t, "aware.evt", awareness.lastContextEvent)],
  ] as const;
  return (
    <div className={`aware-bar${warning ? " aware-bar--warn" : ""}`}>
      {chips.map(([key, value]) => value && (
        <span key={key} className="aware-bar__chip">
          <span className="hint">{t(key)}</span>
          <strong>{value}</strong>
        </span>
      ))}
      {awareness.recoveryPending && <span className="daemon-pill daemon-pill--info">{t("aware.recoveryPending")}</span>}
      {awareness.pendingMidTurnNotice && <span className="daemon-pill daemon-pill--warn">{t("aware.midTurn")}</span>}
      {warning && <p className="aware-bar__note">{t(warning)}</p>}
    </div>
  );
}
