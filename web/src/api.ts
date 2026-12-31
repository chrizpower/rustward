type InputSchema<T, V> = {
  id: string;
  type: T;
  required: boolean;
  default: V | null;
  choices: V[] | null;
};

export type Input = InputSchema<'string', string> | InputSchema<'integer', string> |
  InputSchema<'boolean', boolean>;
export function inputChoices(input: Input): (string | boolean)[] | null {
  return input.choices ?? (input.type === 'boolean' ? [true, false] : null);
}

export type FormValue = { type: 'string' | 'integer'; value: string } |
  { type: 'boolean'; value: boolean };
export type Inputs = Record<string, FormValue>;

type TaskSummary = { id: string; label: string };
export type TaskCard = TaskSummary & {
  last_run?: RunRow | null;
  has_inputs: boolean;
  schedules: { count: number; enabled: number; next_ms: number | null };
};
export type Task = TaskSummary & { inputs: Input[] };
export type TaskTiming = { seconds: number; matches_default: boolean };
export type TaskDefinition = Task & {
  definition: {
    executable: string;
    working_directory: string | null;
    repository: { source: string; branch: string; directory?: string } | null;
    credential: { name: string; scope?: 'shared'; delivery: 'file' | 'stdin' } | null;
    python_environment?: string;
    arguments: ({ literal: string } | { input: string })[];
    timeout: TaskTiming;
    cleanup_grace: TaskTiming;
  };
};
type Phase = 'Queued' | 'Launching' | 'Running' | 'CleaningUp' | 'Completed';
type Result = 'Cancellation' | 'Success' | 'Failure' | 'Interruption' | 'Timeout';
type RunState = { phase: Phase; result: Result | null };
export type RunReference = { run_id: string; run_number: string };
type RunTimes = {
  observed_ms: number;
  admitted_ms: number | null;
  dispatched_ms: number | null;
  completed_ms: number | null;
};
export type RunRow = RunReference & RunTimes & {
  sequence: number;
  task_id: string;
  task_label: string;
  task_definition_available: boolean;
  phase: 'queued' | 'launching' | 'running' | 'cleaning_up' | 'completed';
  result: Lowercase<Result> | null;
  schedule_id: string | null;
  due_ms: number | null;
  review_required: boolean;
  runtime_id: string;
  repository_branch?: string;
  repository_commit?: string;
};
export type Admission =
  | (RunReference & { status: 'admitted' | 'already_admitted' })
  | { run_id: string; run_number: null; status: 'history_removed' };

export type StreamName = 'stdout' | 'stderr';
type StreamEvidence = {
  retained_bytes: number;
  observed_bytes: number | null;
  truncated: boolean | null;
};
type Launch = {
  supervisor?: "native" | "systemd";
  start_state: string;
  identity: { invocation: number[]; control_group: string } | null;
  exit: { Code: number } | { Signal: number } | null;
  cleanup_confirmed: boolean;
  review_required: boolean;
  log_bytes: number;
  stop_reason: string | null;
  output_failed: boolean;
  repository_commit?: string;
  repository_failure?: string;
  repository_diagnostic?: {
    stage: string;
    reason: string;
    storage?: string;
    errno?: string;
    cleanup?: string;
    retried?: boolean;
    reclaimed_bytes?: number;
  };
  python_environment_version?: string;
  launch_failure?: string;
  capture_setup_failure?: string;
  output_evidence?: Record<StreamName, StreamEvidence> & {
    synchronized: boolean;
    recovered: boolean;
  };
};
export type Chunk = { next: number; bytes: number[]; more: boolean; history?: number[] };
export type CleanupReason = 'preparation' | 'observation' | 'unit_exit' | 'local_processes' |
  'unit_stop' | 'local_cleanup' | 'unit_release' | 'output_capture' | 'output_recovery';
export type RunInfo = RunTimes & {
  run_number: string;
  task_id: string;
  repository_branch: string | null;
  state: RunState;
  record: Launch | null;
  cleanup?: { reason: CleanupReason; elapsed_ms: number; recovered: boolean } | null;
};
type Output = RunInfo & {
  submitted_inputs: string | null;
  streams: Record<StreamName, Chunk | null>;
};

export type Schedule = {
  skipped?: boolean;
  gap?: boolean;
  id: string;
  task_id: string;
  cron: string;
  paused: boolean;
  individually_paused: boolean;
  last_ms: number | null;
  next_ms: number | null;
};
export type Occurrence = { due_ms: number; revision: string; decision: string; run_id: string | null; run_number: string | null };
export type Gap = { id: number; after_ms: number | null; through_ms: number; reason: string; missed_count: number | null };
export type ScheduleHistory = {
  active: boolean;
  paused: boolean;
  global_paused: boolean;
  checkpoint_ms: number;
  occurrences: Occurrence[];
  gaps: Gap[];
};

export type Review = {
  task_label?: string;
  run_id: string;
  evidence_version: number;
  task_id: string;
  runtime_id: string;
  task_revision: number[];
  config_revision: number[];
  state: RunState;
  launch: Launch;
  times: { dispatched_at_ms: number | null; completed_at_ms: number | null };
};
type Acknowledgement = {
  acknowledgement_id: string;
  review: Review;
  note: string;
  acknowledged_at_ms: number;
};
export type ServiceStatus = {
  version: string;
  paused: boolean;
  scheduling_paused?: boolean;
  draining: boolean;
  failed: boolean;
  active_runs: number;
  dispatch_block: string | null;
};

export type ListRows = { tasks: TaskCard; schedules: Schedule; runs: RunRow; queue: RunRow };
export type PageRequest = {
  limit: number; offset: number; q?: string; task?: string; state?: string; result?: string;
  trigger?: string; from_ms?: number; until_ms?: number; sort: string; desc: boolean;
};

export function searchPage<K extends keyof ListRows>(kind: K, page: PageRequest, signal: AbortSignal) {
  const target = kind === 'queue' ? { operation: 'runs', queued: true } : { operation: kind };
  return request<{ items: ListRows[K][]; total: number }>({ ...target, page }, signal);
}

type Operations = {
  tasks: [{ after?: string }, TaskCard[]];
  task: [{ task_id: string }, Task];
  task_definition: [{ task_id: string }, TaskDefinition];
  run_task_definition: [{ run_id: string }, string];
  submit: [{ key: string; task_id: string; inputs: Inputs }, Admission];
  runs: [{ queued?: boolean; unfinished?: boolean; before?: number }, RunRow[]];
  schedules: [{ after?: string; task_id?: string }, Schedule[]];
  output: [{
    run_id: string; include_inputs?: boolean; stdout_tail?: boolean; stdout_history?: [number, number];
  } & Record<StreamName, number>, Output];
};
type Commands = {
  issue_key: [Record<never, never>, { key: string }];
  service_status: [Record<never, never>, ServiceStatus];
  pause: [Record<never, never>, null];
  resume: [Record<never, never>, null];
  status: [{ run_id: string }, RunState | null];
  cancel: [{ run_id: string }, { status: string }];
  reviews: [{ after: string | null }, (Review & RunReference)[]];
  acknowledge: [{ acknowledgement_id: string; review: Review; note: string }, Acknowledgement];
  schedule_pause: [{ schedule_id?: string }, null];
  schedule_resume: [{ schedule_id?: string }, null];
  schedule_history: [{ schedule_id: string; after_due_ms?: number; after_gap_id?: number }, ScheduleHistory];
};
export type ApiRequest = {
  [K in keyof Operations]: { operation: K } & Operations[K][0] &
    (K extends 'runs' | 'schedules' | 'tasks' ? { page?: PageRequest } : object);
}[keyof Operations] | {
  operation: 'control';
  request: { [K in keyof Commands]: { command: K } & Commands[K][0] }[keyof Commands];
};
export type ApiResponse<T> = { ok: T } | { error: string; fields?: Record<string, string> };

export class ApiError extends Error {
  constructor(message: string, readonly serviceError = false, readonly fields?: Record<string, string>) {
    super(message);
  }
}

async function request<T>(body: object, signal?: AbortSignal): Promise<T> {
  const response = await fetch('/api', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Rustward-CSRF': '1' },
    body: JSON.stringify(body),
    signal,
  });
  if (response.headers.get('content-type')?.startsWith('application/json')) {
    const value: ApiResponse<T> = await response.json();
    if ('error' in value) throw new ApiError(value.error, true, value.fields);
    return value.ok;
  }
  throw new ApiError(await response.text() || `Request failed (${response.status})`);
}

export function api<K extends keyof Operations>(operation: K, fields: Operations[K][0], signal?: AbortSignal) {
  return request<Operations[K][1]>({ operation, ...fields }, signal);
}

export function control<K extends keyof Commands>(command: K, fields: Commands[K][0], signal?: AbortSignal) {
  return request<Commands[K][1]>({ operation: 'control', request: { command, ...fields } }, signal);
}
