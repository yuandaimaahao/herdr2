export interface CheckpointFileStat {
  path: string;
  status?: string;
  added: number;
  deleted: number;
  binary?: boolean;
}

export interface CheckpointMeta {
  turn: number;
  session_turn?: number;
  ref_name: string;
  commit_oid: string;
  head_oid?: string;
  prompt?: string;
  label?: string;
  label_source?: "manual" | "ai" | string;
  files?: CheckpointFileStat[];
  ts_ms: number;
  synthetic?: boolean;
}

export interface WorkspaceBlocker {
  addr: string;
  kind: string;
  status: string;
  detail: string;
  cwd: string;
}

export type WorkspaceIsolation =
  | { level: "isolated_worktree" }
  | { level: "exclusive_confirm"; is_main_checkout: boolean; idle_shells: string[] }
  | { level: "shared_blocked"; blockers: WorkspaceBlocker[] };

export interface CheckpointListResult {
  target: string;
  cwd?: string;
  repo_root?: string;
  cli_kind?: string;
  isolation?: WorkspaceIsolation;
  checkpoints: CheckpointMeta[];
}

export interface CheckpointCaptureResult {
  target: string;
  checkpoint: CheckpointMeta;
}

export interface CheckpointDiff {
  from_turn: number;
  to_turn: number;
  from_ref: string;
  to_ref: string;
  files: CheckpointFileStat[];
  patch: string;
  truncated: boolean;
}

export interface CheckpointRollbackParams {
  target: string;
  to: number;
  restore_files: boolean;
  confirm?: boolean;
}

export interface CheckpointRollbackResult {
  target: string;
  turn: number;
  restored_files: boolean;
  rewound_session: boolean;
  restored_prompt?: string;
}

export interface BisectAlternative {
  turn: number;
  confidence: number;
  reason: string;
}

export interface CheckpointBisectResult {
  target: string;
  suspectTurn: number;
  recommendedRollbackTurn: number;
  confidence: number;
  reason: string;
  evidenceFiles: string[];
  alternatives?: BisectAlternative[];
  analyzedTurns: number[];
  fromCache: boolean;
}

export interface ReviewCommentPayload {
  path: string;
  side: "new" | "old" | "context";
  start_line: number;
  end_line?: number;
  hunk_header?: string;
  snippet?: string;
  body: string;
}

export interface ReviewParams {
  target: string;
  source?: "checkpoints" | "changes" | "files";
  checkpoint_turn?: number;
  repo_root?: string;
  note?: string;
  comments: ReviewCommentPayload[];
  steer?: boolean;
  language?: string;
}

export interface ReviewResult {
  target: string;
  target_kind: "agent" | "terminal" | string;
  comment_count: number;
  file_count: number;
  staged_path?: string;
  status?: string;
  turn: number;
  inbox_len: number;
}

export interface CommitMessageParams {
  cwd?: string;
  language?: string;
  includeAi?: boolean;
}

export interface CommitMessageResult {
  message: string;
  usedAi: boolean;
  fromCache?: boolean;
}

export interface H2TargetRecord {
  address: string;
  name?: string;
  cwd?: string;
  last_cwd?: string;
  state?: string;
  status?: { state?: string; detail?: string } | string | null;
  turn?: number;
  checkpoint_seq?: number;
  agent_type?: string;
  model?: string;
  effort?: string;
  argv?: string[];
  labels?: Record<string, string>;
  foreground?: { pid?: number; name?: string; cwd?: string } | null;
  title?: string;
  digest?: { title?: string; summary?: string } | null;
  lineage?: { parent?: string; kind?: string; worktree_path?: string } | null;
}

export interface SubscribeResult {
  seq: number;
  agents: H2TargetRecord[];
  terminals: H2TargetRecord[];
  channel?: number;
}

export interface PairDispatchSummary {
  dispatchId: string;
  title?: string;
  task?: string;
  status: string;
  summary?: string;
  files?: CheckpointFileStat[];
  preRef?: string;
  postRef?: string;
  checkpointSkipped?: boolean;
  tsMs?: number;
}

export interface PairBindingView {
  mainAddr: string;
  subAddr?: string;
  status?: string;
  recentDispatches?: PairDispatchSummary[];
  history?: PairDispatchSummary[];
}

export interface PairGetResult {
  mainAddr: string;
  bound: boolean;
  binding?: PairBindingView;
}

export interface PairDiffResult {
  dispatchId: string;
  mainAddr: string;
  preRef: string;
  postRef: string;
  files: CheckpointFileStat[];
  patch: string;
  truncated: boolean;
}

export interface PairRollbackResult {
  dispatchId: string;
  mainAddr: string;
  restoredRef: string;
  restoredFiles: boolean;
  surgical: boolean;
  status: string;
}
