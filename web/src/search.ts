import type { ListRows, PageRequest } from './api';

export type Kind = keyof ListRows;
export type TableSort = { key: string; desc: boolean; change: (key: string) => void };
export const states = {
  tasks: { scheduled: 'Scheduled', unscheduled: 'Unscheduled' },
  runs: { active: 'Active', failed: 'Failed', review: 'Review required' },
  schedules: { enabled: 'Enabled', paused: 'Paused', skipped: 'Skipped', gap: 'Gaps' },
  queue: {},
};
export const sorts = {
  tasks: { id: 'Task ID', last: 'Last run' },
  runs: { number: 'Run number', task: 'Task', latest: 'Latest event', completed: 'Completed', duration: 'Duration' },
  queue: { number: 'Run number', task: 'Task', latest: 'Admitted', duration: 'Queue time' },
  schedules: { id: 'Schedule', task: 'Task', last: 'Last occurrence', next: 'Next due' },
};
export const results = ['success', 'failure', 'timeout', 'interruption', 'cancellation'];
export const ranges = {
  today: 'Today', day: 'Last 24 hours', week: 'Last 7 days', month: 'Last 30 days', custom: 'Custom dates',
};
export const due = { day: 'Next 24 hours', week: 'Next 7 days' };
export const sizes = [25, 50, 100];

export function readFilters(kind: Kind, params = new URLSearchParams()) {
  const get = (key: string) => params.get(key) ?? '';
  const choice = (key: string, values: string[], fallback = '') =>
    values.includes(get(key)) ? get(key) : fallback;
  const fields = Object.keys(sorts[kind]);
  const period = kind === 'schedules' ? due : ranges;
  const page = Number(get('page'));
  const q = get('q').slice(0, 512);
  return {
    q, state: choice('state', Object.keys(states[kind])),
    task: kind === 'runs' ? get('task') : '',
    trigger: ['runs', 'queue'].includes(kind) ? choice('trigger', ['manual', 'scheduled']) : '',
    result: ['runs', 'tasks'].includes(kind) ? choice('result', results) : '',
    range: kind === 'tasks' ? '' : choice('range', Object.keys(period)),
    start: get('start'), end: get('end'),
    sort: choice('sort', fields, fields[0]),
    order: choice('order', ['asc', 'desc'], kind === 'runs' ? 'desc' : 'asc'),
    view: kind === 'tasks' ? choice('view', ['compact']) : '',
    size: sizes.includes(Number(get('size'))) ? Number(get('size')) : sizes[0],
    page: !exactRun(kind, q) && Number.isSafeInteger(page) && page > 0 && page <= 100000000 ? page : 1,
  };
}
export type Filters = ReturnType<typeof readFilters>;

export function listUrl(kind: Kind, fields: Filters) {
  const defaults = readFilters(kind);
  const params = new URLSearchParams();
  for (const key of Object.keys(fields) as (keyof Filters)[]) {
    if (fields[key] !== defaults[key]) params.set(key, String(fields[key]));
  }
  return '#' + kind + (params.size ? '?' + params : '');
}

export function exactRun(kind: Kind, q: string) {
  return (kind === 'runs' || kind === 'queue') && /^(#?\d+|[a-f0-9]{64})$/i.test(q.trim());
}

export function pageRequest(kind: Kind, fields: Filters, now = new Date()): PageRequest {
  const { size, page, q, state, sort, result, trigger, task, range, order } = fields;
  const request: PageRequest = {
    limit: size, offset: (page - 1) * size, sort, desc: order === 'desc', q: q.trim() || undefined,
  };
  if (exactRun(kind, q)) return { ...request, offset: 0 };
  Object.assign(request, {
    state: state || undefined, trigger: trigger || undefined, result: result || undefined, task: task || undefined,
  });
  if (range === 'custom') {
    const start = new Date(fields.start + 'T00:00');
    const end = new Date(fields.end + 'T00:00');
    if (!Number.isFinite(+start) || !Number.isFinite(+end)) throw new Error('Select both dates.');
    if (end < start) throw new Error('The end date must be on or after the start date.');
    request.from_ms = +start;
    request.until_ms = end.setDate(end.getDate() + 1);
  } else if (range === 'today') {
    request.from_ms = new Date(now).setHours(0, 0, 0, 0);
    request.until_ms = new Date(now).setHours(24, 0, 0, 0);
  } else if (range) {
    const span = (range === 'day' ? 1 : range === 'week' ? 7 : 30) * 86_400_000;
    if (kind === 'schedules') {
      request.from_ms = +now;
      request.until_ms = +now + span;
    } else {
      request.from_ms = +now - span;
      request.until_ms = +now + 1;
    }
  }
  return request;
}
