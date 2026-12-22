import {
  type AgentId,
  type AgentLink,
  type IslandConfig,
  type IslandPatch,
  backupDate,
  isAgentName,
} from "./config";
import { Group, Row, Select, SubRow, TextField, Toggle } from "./controls";
import { ToggleRow } from "./rows";
import type { Texts } from "./i18n";

export interface AgentsSectionProps {
  texts: Texts;
  island: IslandConfig;
  /** What each agent's file says; `null` while it is being read. */
  links: AgentLink[] | null;
  /** The name typed for a new own agent. */
  draft: string;
  /** What a click on Connect or Disconnect failed with. */
  linkError: string | null;
  onDraft: (text: string) => void;
  onChange: (patch: IslandPatch) => void;
  onConnect: (agent: AgentId, connect: boolean) => void;
  /** Puts the saved copy called `name` back as the agent's file. */
  onRestore: (agent: AgentId, name: string) => void;
  /** The copy picked for each agent (the newest if none). */
  picked: Partial<Record<AgentId, string>>;
  onPick: (agent: AgentId, name: string) => void;
}

/** AI agents: what the island shows, the hooks of each agent and the user's own agents. */
export function AgentsSection({
  texts: t,
  island,
  links,
  draft,
  linkError,
  onDraft,
  onChange,
  onConnect,
  onRestore,
  picked,
  onPick,
}: AgentsSectionProps) {
  const agents: readonly { id: AgentId; name: string }[] = [
    { id: "claude", name: t.agentClaude },
    { id: "codex", name: t.agentCodex },
    { id: "antigravity", name: t.agentAntigravity },
  ];
  const hints: Record<AgentId, string> = {
    claude: t.agentClaudeHint,
    codex: t.agentCodexHint,
    antigravity: t.agentAntigravityHint,
  };
  const customs = island.agents.customAgents;
  const name = draft.trim();
  const canAdd = isAgentName(name)
    && !customs.some((existing) => existing.toLowerCase() === name.toLowerCase());
  const add = () => {
    if (!canAdd) return;
    onChange({ agents: { customAgents: [...customs, name] } });
    onDraft("");
  };
  const line = (agent: string) =>
    `curl.exe -s -m 2 --data-binary "@-" "http://127.0.0.1:${island.api.port}/agent?source=${encodeURIComponent(agent)}"`;
  return (
    <>
      <Group title={t.groupAgentsIsland}>
        <Row label={t.agentsEnabled} hint={t.agentsEnabledHint}>
          <Toggle
            label={t.agentsEnabled}
            checked={island.agents.enabled}
            onChange={(enabled) => onChange({ agents: { enabled } })}
          />
        </Row>
        <SubRow label={t.agentsNotifyDone} hint={t.agentsNotifyDoneHint} open={island.agents.enabled}>
          <Toggle
            label={t.agentsNotifyDone}
            checked={island.agents.notifyDone}
            onChange={(notifyDone) => onChange({ agents: { notifyDone } })}
          />
        </SubRow>
      </Group>

      <Group title={t.groupAgentsConnect}>
        {agents.map(({ id, name: agentName }) => {
          const link = links?.find((item) => item.agent === id);
          const state = link?.state ?? "notConnected";
          const connected = state === "connected";
          const backups = link?.backups ?? [];
          const chosen = backups.find((copy) => copy.name === picked[id]) ?? backups[0];
          return (
            <Row key={id} label={agentName} hint={hints[id]} detail={link?.path}>
              <div className="agent-link">
                <button
                  type="button"
                  className="push"
                  disabled={links === null || (!connected && (state === "notFound" || state === "unreadable"))}
                  onClick={() => onConnect(id, !connected)}
                >
                  {connected ? t.agentDisconnect : t.agentConnect}
                </button>
                <span className="row-hint">
                  {links === null
                    ? t.agentReading
                    : connected
                      ? t.agentConnected
                      : state === "notFound"
                        ? t.agentNotFound
                        : state === "unreadable"
                          ? t.agentUnreadable
                          : t.agentNotConnected}
                </span>
              </div>
              {chosen ? (
                <div className="agent-link">
                  <Select
                    label={`${agentName}: ${t.agentBackupPick}`}
                    value={chosen.name}
                    options={backups.map((copy) => ({
                      value: copy.name,
                      label: copy.stamp ? backupDate(copy.stamp) : copy.name,
                    }))}
                    onChange={(name) => onPick(id, name)}
                  />
                  <button type="button" className="push" onClick={() => onRestore(id, chosen.name)}>
                    {t.agentRestore}
                  </button>
                </div>
              ) : null}
            </Row>
          );
        })}
        <Row label={t.agentHermes} hint={t.agentHermesHint}>
          <div className="agent-link">
            <button type="button" className="push" disabled>
              {t.agentConnect}
            </button>
            <span className="row-hint">{t.agentHermesState}</span>
          </div>
        </Row>
        {linkError ? <p className="error" role="alert">{linkError}</p> : null}
        <p className="group-note row-hint">{t.agentsConnectNote}</p>
      </Group>

      <Group title={t.groupExtras}>
        <ToggleRow label={t.islandAiLimits} hint={t.islandAiLimitsHint} checked={island.aiLimits}
          onChange={(aiLimits) => onChange({ aiLimits })} />
      </Group>

      <Group title={t.groupAgentsCustom}>
        <p className="group-note row-hint">{t.agentsCustomHint}</p>
        <Row label={t.agentsCustomAdd} hint={t.agentsCustomAddHint}>
          <div className="agent-link">
            <TextField
              label={t.agentsCustomAdd}
              value={draft}
              placeholder={t.agentsCustomPlaceholder}
              onChange={onDraft}
            />
            <button type="button" className="push" disabled={!canAdd} onClick={add}>
              {t.agentsCustomButton}
            </button>
          </div>
        </Row>
        {customs.length === 0 ? (
          <p className="group-note row-hint">{t.agentsCustomNone}</p>
        ) : (
          customs.map((custom) => (
            <p key={custom} className="group-note row-hint api-example">
              <strong>{custom}</strong>
              <button
                type="button"
                className="push"
                onClick={() =>
                  onChange({ agents: { customAgents: customs.filter((item) => item !== custom) } })
                }
              >
                {t.agentsCustomRemove}
              </button>
              <br />
              <code dir="ltr">{line(custom)}</code>
            </p>
          ))
        )}
      </Group>
    </>
  );
}
