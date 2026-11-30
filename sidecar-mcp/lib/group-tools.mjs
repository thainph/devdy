// Tool definitions for skill groups and rule groups (skill_groups_*, rule_groups_*).
//
// A group bundles skills (or rules) so a project can switch the whole bundle on
// in the app. Every call goes through the broker (runs/broker/groups.rs), which
// runs the same code as the Skills / Rules screens: changing a group's members
// also updates every project that enabled the group, which this server could
// not do from SQLite alone. Groups and items are named by id or name.

import { askBroker } from './broker.mjs';

const COLORS = ['primary', 'info', 'success', 'warning', 'neutral', 'none'];

async function ask(op, kind, payload) {
  const resp = await askBroker({
    project_id: process.env.DEVDY_PROJECT_ID,
    run_id: process.env.DEVDY_RUN_ID || null,
    tool: 'groups',
    argv: [op, kind],
    host: null,
    payload,
  });
  if (!resp || resp.decision !== 'allow' || resp.data === undefined) throw new Error((resp && resp.reason) || 'request denied');
  return resp.data;
}

const text = (v, key, { required = false } = {}) => {
  if (v === undefined || v === null) {
    if (required) throw new Error(`${key} is required`);
    return undefined;
  }
  if (typeof v !== 'string') throw new Error(`${key} must be a string`);
  if (required && !v.trim()) throw new Error(`${key} is required`);
  return v;
};

const list = (v, key) => {
  if (v === undefined || v === null) return undefined;
  if (!Array.isArray(v) || v.some((x) => typeof x !== 'string')) throw new Error(`${key} must be a list of strings`);
  return v;
};

const color = (v) => {
  if (v === undefined) return undefined;
  if (v === null || v === 'none') return null;
  if (!COLORS.includes(v)) throw new Error(`color must be one of: ${COLORS.join(', ')}`);
  return v;
};

/** Drop undefined keys so "not given" and "cleared" (null) stay distinct. */
const defined = (o) => Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined));

export const groupLine = (g, noun) =>
  `- [${g.id}] ${g.name} · ${g.member_count} ${noun}(s)${g.color ? ` · ${g.color}` : ''}${g.description ? ` — ${g.description}` : ''}`;

export function membersText(r, noun) {
  const names = r.members.map((m) => m.name);
  return `${r.group.name} (${r.group.id}) has ${names.length} ${noun}(s)${names.length ? `: ${names.join(', ')}` : ''}.`;
}

export function outcomeText(o) {
  if (!o) return '';
  const lines = [];
  if (o.applied) lines.push(`Applied ${o.applied} newly added item link(s) to the projects that enabled this group.`);
  for (const f of o.failures || []) lines.push(`! ${f.item_name}: ${f.error}`);
  return lines.length ? `\n${lines.join('\n')}` : '';
}

/** The six tools of one kind (`skill` or `rule`). */
export function groupTools(kind) {
  const noun = kind; // skill / rule
  const Noun = `${kind[0].toUpperCase()}${kind.slice(1)}`;
  const p = `${kind}_groups`;
  const GROUP = { type: 'string', description: `${Noun} group id or name (see ${p}_list)` };
  const ITEMS = (what) => ({ type: 'array', items: { type: 'string' }, description: `${Noun} ids or names (see ${kind}s_list) ${what}` });
  const COLOR = { type: 'string', enum: COLORS, description: 'Badge colour in the app; "none" clears it' };
  const propagation =
    `Projects that enabled the group follow at once: newly added ${noun}s are applied to them, and removed ${noun}s are taken ` +
    `out unless the project switched them on by hand or another enabled group still contains them.`;

  return {
    [`${p}_list`]: {
      description:
        `List Devdy ${noun} groups (bundles a project can switch on in one go on the ${Noun}s screen) with their member count, colour ` +
        `and description. Pass item to see which groups contain one ${noun}. Read-only.`,
      inputSchema: {
        type: 'object',
        properties: { item: { type: 'string', description: `Only groups containing this ${noun} (id or name)` } },
      },
      handler: async (a) => {
        const item = text(a.item, 'item');
        const rows = await ask('list', kind, defined({ item }));
        if (!rows.length) return item ? `No ${noun} group contains ${item}.` : `No ${noun} groups.`;
        return rows.map((g) => groupLine(g, noun)).join('\n');
      },
    },

    [`${p}_members`]: {
      description: `List the ${noun}s in one ${noun} group, in order (id and name). Read-only.`,
      inputSchema: { type: 'object', properties: { group: GROUP }, required: ['group'] },
      handler: async (a) => {
        const r = await ask('members', kind, { group: text(a.group, 'group', { required: true }) });
        const body = r.members.map((m) => `- [${m.id}] ${m.name}`).join('\n');
        return `# ${r.group.name} (${r.group.id}) — ${r.members.length} ${noun}(s)\n${body || '(empty)'}`;
      },
    },

    [`${p}_create`]: {
      description:
        `Create a ${noun} group. Names are unique per kind. Optionally pass items to fill it right away. A new group is not ` +
        `enabled for any project; the user enables groups per project in the app.`,
      inputSchema: {
        type: 'object',
        properties: {
          name: { type: 'string' },
          description: { type: 'string' },
          color: COLOR,
          items: ITEMS('to put in the group, in order'),
        },
        required: ['name'],
      },
      handler: async (a) => {
        const r = await ask(
          'create',
          kind,
          defined({
            name: text(a.name, 'name', { required: true }),
            description: text(a.description, 'description'),
            color: color(a.color),
            items: list(a.items, 'items'),
          }),
        );
        if (!r.group) return `Created ${noun} group '${r.name}' (${r.id}).`;
        return `Created ${noun} group '${r.group.name}' (${r.group.id}). ${membersText(r, noun)}`;
      },
    },

    [`${p}_update`]: {
      description: `Rename a ${noun} group or change its description / colour. Omitted fields are left unchanged. Members are not touched (use ${p}_set_members).`,
      inputSchema: {
        type: 'object',
        properties: { group: GROUP, name: { type: 'string' }, description: { type: 'string' }, color: COLOR },
        required: ['group'],
      },
      handler: async (a) => {
        const g = await ask(
          'update',
          kind,
          defined({
            group: text(a.group, 'group', { required: true }),
            name: text(a.name, 'name'),
            description: text(a.description, 'description'),
            color: color(a.color),
          }),
        );
        return `Updated ${noun} group:\n${groupLine(g, noun)}`;
      },
    },

    [`${p}_delete`]: {
      description:
        `Delete a ${noun} group. Its ${noun}s stay in the library, and whatever the group already applied to projects stays ` +
        `applied (the user can switch those ${noun}s off per project in the app).`,
      inputSchema: { type: 'object', properties: { group: GROUP }, required: ['group'] },
      handler: async (a) => {
        const g = await ask('delete', kind, { group: text(a.group, 'group', { required: true }) });
        return `Deleted ${noun} group '${g.name}' (${g.id}).`;
      },
    },

    [`${p}_set_members`]: {
      description:
        `Change which ${noun}s are in a ${noun} group: items replaces the whole list (in order); add / remove adjust it ` +
        `(applied after items). Unknown ${noun}s reject the whole change. ${propagation}`,
      inputSchema: {
        type: 'object',
        properties: {
          group: GROUP,
          items: ITEMS('— the full new member list'),
          add: ITEMS('to add (appended)'),
          remove: ITEMS('to remove'),
        },
        required: ['group'],
      },
      handler: async (a) => {
        const payload = defined({
          group: text(a.group, 'group', { required: true }),
          items: list(a.items, 'items'),
          add: list(a.add, 'add'),
          remove: list(a.remove, 'remove'),
        });
        if (!payload.items && !payload.add && !payload.remove) throw new Error('pass items, add or remove');
        const r = await ask('set_members', kind, payload);
        return `${membersText(r, noun)}${outcomeText(r.outcome)}`;
      },
    },
  };
}
