// Everything that a running extension has: its states, its panels, the work it's doing, and what it
// wants from the host.
//
// The host gives an order, and then everything runs that can. After that, `finish` collects what has
// followed from it. So nothing in here ever waits for the host. What does, such as `fetch`, is a
// promise that a later order settles.

import { Drawing, clean, show as asText } from "sepulkit:parts";

const { parse, stringify } = JSON;

/** In characters of JSON. Larger ones belong into a file. */
const LARGEST_STATE = 1_000_000;
/** For each order. */
const MOST_LINES = 200;
const LONGEST_LINE = 2_000;
/** How much can be on its way at once. The host does a few of them at a time. */
const MOST_WISHES = 1_000;
/** Without anyone asking for others, a list has these. */
const FIRST_ROWS = 100;

/**
 * Whose state it is: a session by its ID, or a project, which starts like this. All sessions share the
 * one without a name.
 */
const PROJECT = "project:";
const SHARED = "";

let definition;
/** The extension that's running, as its author has written it. */
export const itself = () => definition;
/** By their owner. */
const states = new Map();
/** The panels that the user sees. */
const panels = new Map();
/** The promises that wait for the host. */
const waiting = new Map();
let nextWish = 1;
/** The work that has led to what's running at the moment. */
let current;
/** Answers wishes instead of the host. Only in tests. */
let world;
let isDrawing = false;

/** What both versions have changed, so that the last order couldn't put them together. */
let refused;

let ended = [];
let wishes = [];
let log = [];
let lost = [];
/** An error after which nobody knows what's still right in here. */
let fatal;

export const extension = (made) => ({ ...made, kind: "extension" });

/** Takes over what the file exports. */
export function use(exported) {
  if (exported?.kind !== "extension") {
    throw new TypeError("The file has to end up with `export default extension({ ... })`.");
  }
  definition = exported;
  return definition;
}

export const useWorld = (answer) => {
  world = answer;
};

// --- Errors

/** Where in the author's code something has happened. */
export const placesIn = (stack) =>
  String(stack ?? "")
    .split("\n")
    .filter((line) => line.includes("extension:"))
    .map((line) => line.trim())
    .join("\n");

/** With no memory left at all, there isn't even an error, but only null. */
const isOutOfMemory = (error) =>
  error === null || (error?.name === "InternalError" && error.message.includes("out of memory"));

/** An error as data. One that the author throws on purpose needs no name and no position. */
export function describe(error) {
  if (isOutOfMemory(error)) {
    fatal = { error };
    return { message: "It needs more memory than it may have.", stack: "" };
  }
  if (!(error instanceof Error)) return { message: `${asText(error)} was thrown.`, stack: "" };
  const isPlain = error.name === "Error" && error.constructor === Error;
  return {
    message: clean(isPlain ? error.message : `${error.name}: ${error.message}`) || error.name,
    stack: isPlain && !error.isFromSepulkit ? "" : placesIn(error.stack),
  };
}

export function write(...values) {
  if (log.length === MOST_LINES) log.push("(The rest is missing, because it's too much.)");
  if (log.length > MOST_LINES) return;
  const describeAll = (value) => {
    if (!(value instanceof Error)) return asText(value);
    return [describe(value).message, placesIn(value.stack)].filter(Boolean).join("\n");
  };
  log.push(clean(values.map(describeAll).join(" ")).slice(0, LONGEST_LINE));
}

// --- States

const kindOf = (value) => (Array.isArray(value) ? "array" : typeof value);

/**
 * What was saved, as far as this version can use it. A field that's new, or that has become
 * something else, starts with its first value. One that this version doesn't know stays, because
 * the next one may want it again.
 */
function fit(first, saved) {
  const state = { ...first, ...saved };
  for (const [key, value] of Object.entries(first)) {
    const isFine =
      state[key] === null || value === null || kindOf(state[key]) === kindOf(value);
    if (!isFine) state[key] = value;
  }
  return state;
}

function nameOf(owner) {
  if (owner === SHARED) return "sharedState";
  return owner.startsWith(PROJECT) ? "projectState" : "sessionState";
}

/** A state as this version needs it. */
function read(owner, saved, isForeign) {
  const name = nameOf(owner);
  // Handlers change it, so it has to be a copy.
  const first = parse(stringify(definition[name] ?? {}));
  if (saved === null || saved === undefined) return first;
  const box = { [name]: saved };
  if (isForeign) definition.migrate?.(box);
  return fit(first, box[name]);
}

function open({ owner, state: saved, isForeign }) {
  const json = saved === null || saved === undefined ? undefined : stringify(saved);
  const value = read(owner, saved, isForeign);
  states.set(owner, { value, json: json ?? stringify(value) });
}

/**
 * Another version was still busy with something, and that has changed states in the meantime. If this
 * one has changed the same thing, nothing happens except that the reply says so: somebody was already
 * told that it's saved.
 */
function merge({ late, isForeign }) {
  try {
    const joined = late.map(({ owner, before, after }) => {
      const { value } = states.get(owner);
      const [old, fresh] = [before, after].map((saved) => read(owner, saved, isForeign));
      return [value, join(value, old, fresh, nameOf(owner))];
    });
    for (const [value, fresh] of joined) become(value, fresh);
  } catch (error) {
    if (!(error instanceof Clash)) throw error;
    refused = error.message;
  }
}

class Clash extends Error {}

const isSame = (one, other) => stringify(one) === stringify(other);
const isObject = (value) => value !== null && typeof value === "object";
const isPlain = (value) => isObject(value) && !Array.isArray(value);
const idOf = (item) => item?.id ?? item?.key;

/**
 * Two versions have started with `before`. One has made `after` of it, and the other one `now`.
 * Returns what has both changes, or throws if they get in each other's way.
 */
function join(now, before, after, path) {
  if (isSame(before, after)) return now;
  if (isSame(before, now)) return after;
  const all = [now, before, after];
  if (all.every(isPlain)) {
    const keys = new Set(all.flatMap((it) => Object.keys(it)));
    const pairs = [...keys].map((key) => [
      key,
      join(now[key], before[key], after[key], `${path}.${key}`),
    ]);
    return Object.fromEntries(pairs.filter(([, value]) => value !== undefined));
  }
  if (all.every(Array.isArray)) {
    // It's enough if one of them has only added something at the start or at the end.
    for (const [longer, other] of [[after, now], [now, after]]) {
      const count = longer.length - before.length;
      const [first, last] = [longer.slice(0, count), longer.slice(before.length)];
      if (count <= 0) continue;
      const isAtEnd = isSame(longer.slice(0, before.length), before);
      if (!isAtEnd && !isSame(longer.slice(count), before)) continue;
      const ids = new Set(other.map(idOf).filter((id) => id !== undefined));
      if ((isAtEnd ? last : first).some((item) => ids.has(idOf(item)))) break;
      return isAtEnd ? [...other, ...last] : [...first, ...other];
    }
  }
  // Both have chosen the same, such as `isLoading = false`. But with numbers, both may have counted.
  if (now === after && typeof now !== "number") return now;
  throw new Clash(path);
}

/**
 * Makes an object or a list look like another one. Whoever still has a part of it in a variable, such
 * as a handler that waits for something, goes on with the right one.
 */
function become(old, fresh) {
  const adopt = (known, value) => {
    const isKnown = known !== value && isObject(known) && isObject(value);
    return isKnown && isPlain(known) === isPlain(value) ? become(known, value) : value;
  };
  if (isPlain(old)) {
    for (const key of Object.keys(old)) if (!(key in fresh)) delete old[key];
    for (const [key, value] of Object.entries(fresh)) old[key] = adopt(old[key], value);
    return old;
  }
  const nameOfItem = (item) => idOf(item) ?? stringify(item);
  const [own, kept] = [new Set(old), new Set(fresh)];
  const known = new Map(old.filter((it) => !kept.has(it)).map((it) => [nameOfItem(it), it]));
  const items = fresh.map((item) => {
    if (own.has(item)) return item;
    const name = nameOfItem(item);
    const before = known.get(name);
    // No two items may be the same object.
    known.delete(name);
    return adopt(before, item);
  });
  old.length = 0;
  for (const item of items) old.push(item);
  return old;
}

/** The states that have changed, as pairs of an owner and JSON. */
function changedStates(problems) {
  const changed = [];
  for (const [owner, state] of states) {
    try {
      const json = stringify(state.value);
      if (json === state.json) continue;
      if (json.length > LARGEST_STATE) {
        throw new RangeError(
          `The state has ${json.length} characters as JSON, and ${LARGEST_STATE} is the limit. ` +
            `Nothing was changed.`,
        );
      }
      state.json = json;
      changed.push([owner, json]);
    } catch (error) {
      // It goes on as if the last handler hadn't changed anything.
      for (const key of Object.keys(state.value)) delete state.value[key];
      Object.assign(state.value, parse(state.json));
      problems.push(error);
    }
  }
  return changed;
}

// --- Wishes

/** `api.github.com` or `localhost:8080`. */
export function serverOf(url) {
  const [, server, port] = /^https?:\/\/(?:[^/?#]*@)?([^/?#:]+)(?::(\d+))?/i.exec(url) ?? [];
  if (!server) throw new TypeError(`An address starts with https:// or http://, not ${url}`);
  return server.toLowerCase() + (port ? `:${port}` : "");
}

const isServer = (server, known) =>
  known.startsWith("*.") ? server.endsWith(known.slice(1)) : server === known;

/** Whether a path or a pattern starts in one of these folders. */
const isIn = (path, [folder, { access }], isWrite) => {
  if (isWrite && access !== "write") return false;
  const isAbsolute = /^(?:[/\\~]|[a-z]:)/i.test(path);
  return folder === "." ? !isAbsolute : path.replaceAll("\\", "/").startsWith(folder.replaceAll("\\", "/"));
};

/** The words of a command, with its variables first. */
const wordsOf = ({ program, args, env = {} }) => {
  const names = Object.keys(env).sort();
  return [...names.map((name) => `${name}=${env[name]}`), program, ...args];
};

/** A command as it's written in `needs.programs`. The host does the same, see `command_line.rs`. */
export const commandLine = (want) =>
  wordsOf(want).map((word) => (word === "" || word.includes(" ") ? `"${word}"` : word)).join(" ");

/** Whether somebody could read it there. */
export const isReadable = (want) => !wordsOf(want).some((word) => /["`\p{Cc}]/u.test(word));

/**
 * Says what's missing in `needs`. The host checks it again, but tests run without a host, and
 * that's when the author should hear about it.
 */
function checkNeeds(want) {
  const { network = {}, secrets = {}, programs = {}, folders = {}, costs } = definition?.needs ?? {};
  const fail = (what, example) => {
    throw new Error(`${what} Add ${example}, with a reason that the user reads.`);
  };
  const { program, path, pattern } = want;
  if (want.want === "fetch") {
    const server = serverOf(want.url);
    if (!Object.keys(network).some((known) => isServer(server, known))) {
      fail(`\`needs.network\` doesn't have ${server}.`, `{ ${stringify(server)}: "..." }`);
    }
    const texts = [want.url, want.body ?? "", ...Object.values(want.headers)].join("\n");
    for (const [, name] of texts.matchAll(/\{\{secret:(.*?)\}\}/g)) {
      const known = secrets[name];
      if (!known) {
        const example = `{ ${name}: { server: ${stringify(server)}, why: "..." } }`;
        fail(`\`needs.secrets\` doesn't have ${name}.`, example);
      }
      if (!isServer(server, known.server ?? "")) {
        const receiver = known.server ?? known.program;
        throw new Error(`The secret ${name} is for ${receiver}, so ${server} can't get it.`);
      }
    }
  } else if (want.want === "run" || want.want === "start") {
    const line = commandLine(want);
    if (Object.hasOwn(programs, program) || Object.hasOwn(programs, line)) return;
    const isWhole = line !== program && isReadable(want);
    const only = isWhole ? `{ ${stringify(line)}: "..." } for only this, or ` : "";
    const example = `${only}{ ${stringify(program)}: "..." } for any arguments`;
    fail(`\`needs.programs\` doesn't have ${program}.`, example);
  } else if (want.want === "writeFile" && !Object.entries(folders).some((it) => isIn(path, it, true))) {
    fail(
      `\`needs.folders\` has no folder where ${path} could be written.`,
      `{ ".": { access: "write", why: "..." } } for the folder of the session`,
    );
  } else if (want.want === "readFile" || want.want === "findFiles") {
    const all = [[".", { access: "read" }], ...Object.entries(folders)];
    const where = path ?? pattern;
    if (!all.some((it) => isIn(where, it, false))) {
      const example = `{ "~/notes": { access: "read", why: "..." } } with the right folder`;
      fail(`${where} isn't in the folder of the session, and not in \`needs.folders\`.`, example);
    }
  } else if (want.want === "costs" && !costs) {
    fail("`costs` is a privilege.", "`costs` to `needs`");
  }
}

/** Asks the host for something that only it can do. */
export function wish(want) {
  if (isDrawing) {
    throw new Error(
      "`view` only says what the user sees. It runs again and again, so other things belong into a " +
        "handler such as `onClick`, or into `refresh`.",
    );
  }
  if (!world && current === undefined) {
    throw new Error("This only works in handlers, and not while the file is loaded.");
  }
  checkNeeds(want);
  if (world) return Promise.resolve().then(() => world(want));
  if (waiting.size >= MOST_WISHES) {
    throw new Error(
      `This waits for ${MOST_WISHES} things already. Use \`await\` for some of them before you ` +
        `start more.`,
    );
  }
  const id = nextWish++;
  const work = current;
  wishes.push({ id, work, want });
  // Otherwise nobody could see where an error comes from.
  const { stack } = new Error();
  return new Promise((resolve, reject) => waiting.set(id, { resolve, reject, work, stack }));
}

/** The same for something that has no answer. */
function tell(want) {
  if (isDrawing || world || current === undefined) return void wish(want);
  // Nobody can read more than that.
  if (wishes.length >= MOST_WISHES) return;
  wishes.push({ id: nextWish++, work: current, want });
}

function answer({ wish, answer }) {
  const waits = waiting.get(wish);
  if (!waits) return;
  waiting.delete(wish);
  current = waits.work;
  if (answer.failed === undefined) return waits.resolve(answer.done);
  const error = new Error(answer.failed);
  error.stack = waits.stack;
  error.isFromSepulkit = true;
  waits.reject(error);
}

export const sleep = async (milliseconds) => {
  await wish({ want: "sleep", ms: Math.max(0, Math.round(Number(milliseconds) || 0)) });
};
export const costs = async ({ days } = {}) => {
  const wanted = Number(days);
  if (!(wanted > 0 && wanted <= 366)) {
    throw new RangeError(`\`days\` can be anything up to 366, but not ${asText(days)}.`);
  }
  return wish({ want: "costs", days: wanted });
};
/** The host recognises this and puts in the real one. */
export const secret = (name) => `{{secret:${name}}}`;

const textsOf = (record = {}) =>
  Object.fromEntries(Object.entries(record).map(([name, value]) => [name, clean(value)]));

/** A program that keeps running. The host makes sure that only one piece of work uses it at a time. */
function programFor({ id, folder }) {
  let heard = { stderr: "" };
  const read = async (line, { seconds } = {}) => {
    const { stack } = new Error();
    heard = await wish({ want: "read", id, line, seconds });
    if (heard.problem === undefined) return heard.text;
    const error = new Error(heard.problem);
    error.stack = stack;
    error.isFromSepulkit = true;
    throw error;
  };
  return {
    folder,
    write: async (text) => {
      await wish({ want: "write", id, text: clean(text) });
    },
    readLine: (options) => read(true, options),
    read: (options) => read(false, options),
    stop: async () => {
      await wish({ want: "stop", id });
      heard = { ...heard, exitCode: heard.exitCode ?? -1 };
    },
    get exitCode() {
      return heard.exitCode;
    },
    get stderr() {
      return heard.stderr;
    },
  };
}

async function startProgram(program, args, { begin, minutes, env, ownFolder } = {}) {
  const started = await wish({
    want: "start",
    program: String(program),
    args: args.map(String),
    env: textsOf(env),
    ownFolder: Boolean(ownFolder),
    minutes,
  });
  const running = programFor(started);
  if (!started.isNew || !begin) return running;
  try {
    await begin(running);
  } catch (error) {
    // The next one shouldn't get a program that isn't ready.
    await running.stop().catch(() => {});
    throw error;
  }
  return running;
}

const sessionFor = ({ id, folder }) => ({
  id,
  folder,
  readFile: async (path) => wish({ want: "readFile", path: String(path) }),
  writeFile: async (path, text) => {
    await wish({ want: "writeFile", path: String(path), text: clean(text) });
  },
  findFiles: async (pattern) => wish({ want: "findFiles", pattern: String(pattern) }),
  run: async (program, args = [], { input, seconds, env } = {}) =>
    wish({
      want: "run",
      program: String(program),
      args: args.map(String),
      env: textsOf(env),
      input,
      seconds,
    }),
  start: async (program, args = [], options) => startProgram(program, args, options),
});

const prompt = (text) => tell({ want: "prompt", text: clean(text) });
const progress = (text) => tell({ want: "progress", text: clean(text) });

/** What every handler gets. */
export function contextOf(session, more) {
  return {
    sessionState: states.get(session.id).value,
    projectState: states.get(session.project).value,
    sharedState: states.get(SHARED).value,
    session: sessionFor(session),
    ...more,
  };
}

// --- Panels

const keyOf = (session, panel) => `${session}\n${panel}`;

function show({ session, panel, rows }) {
  const key = keyOf(session.id, panel);
  const known = panels.get(key);
  const fresh = { handlers: new Map(), typed: new Map() };
  panels.set(key, { ...fresh, ...known, session, panel, rows, isOld: true });
}

/** Describes a panel anew. Its handlers belong to what the user sees then. */
export function draw({ session, panel, rows }) {
  const wanted = rows
    ? (id) => rows[id] ?? Array.from({ length: FIRST_ROWS }, (_, index) => index)
    : undefined;
  const handlers = new Map();
  isDrawing = true;
  try {
    const part = definition.panels[panel].view(contextOf(session, { prompt }));
    if (!part && part !== 0) throw new TypeError("`view` has to return something to draw.");
    // A board can have no cells at the moment.
    const tree = new Drawing(handlers, wanted).draw(part) ?? { kind: "column", children: [] };
    return { tree, handlers };
  } finally {
    isDrawing = false;
  }
}

/** The same for something that never changes and has no handlers. */
export function drawOnce(part) {
  return part === undefined || part === null ? undefined : new Drawing().draw(part);
}

/** The panels that look different now, as pairs of a panel and JSON. */
function changedPanels(changed) {
  const isAffected = ({ session: { id, project }, isOld }) =>
    isOld || changed.some(([owner]) => owner === SHARED || owner === id || owner === project);
  const drawn = [];
  for (const panel of panels.values()) {
    if (!isAffected(panel)) continue;
    let result;
    try {
      const { tree, handlers } = draw(panel);
      panel.handlers = handlers;
      result = { done: tree };
    } catch (error) {
      result = { threw: describe(error) };
    }
    const json = stringify(result);
    if (json !== panel.json || panel.isOld) drawn.push([panel, json]);
    panel.json = json;
    panel.isOld = false;
  }
  return drawn;
}

// --- Work

/** What a tool returns, as data. */
export function outcomeOf(result) {
  if (typeof result === "string") return { text: clean(result) };
  if (typeof result?.text !== "string") {
    throw new TypeError(
      `The tool has returned ${asText(result)?.slice(0, 200)}. The agent needs a text, or ` +
        `{ text, view, images }.`,
    );
  }
  const { text, view, images = [] } = result;
  if (!Array.isArray(images) || images.some((image) => typeof image !== "string")) {
    throw new TypeError("`images` of a result is an array of texts, each an image in Base64.");
  }
  return { text: clean(text), view: drawOnce(view), images: images.length > 0 ? images : undefined };
}

const textOrNothing = (value) => {
  if (value === undefined || value === null || value === "") return null;
  if (typeof value !== "string") throw new TypeError(`This has to be a text: ${asText(value)}`);
  return clean(value);
};

function verdictOf(value) {
  if (value === undefined || value === null) return null;
  const { deny, ask } = value;
  if (typeof (deny ?? ask) === "string") return deny === undefined ? { ask } : { deny };
  throw new TypeError(`A hook has to return { deny } or { ask } with a text, not ${asText(value)}`);
}

/**
 * Whether the user has submitted something that `onChange` hasn't heard of. That happens, because a
 * window can be late with telling, and others only tell at the end.
 */
function isNews({ handlers, typed }, id, value) {
  const part = handlers.get(id);
  return Boolean(part?.change) && value !== clean(part.value ?? typed.get(id) ?? "");
}

/** What each kind of work runs, and what it makes of the result. */
const tasks = {
  tool: {
    run: ({ name, input }, session) =>
      definition.tools[name].run(input, contextOf(session, { progress })),
    read: outcomeOf,
  },
  confirm: {
    run: ({ name, input }, session) => definition.tools[name].confirm?.(input, contextOf(session)),
    read: textOrNothing,
  },
  command: {
    run: ({ name, text }, session) =>
      definition.commands[name].run(text, contextOf(session, { prompt })),
    read: textOrNothing,
  },
  hook: {
    run: ({ name, event }, session) => definition.hooks?.[name]?.(event, contextOf(session)),
    read: (value, { name }) => (name === "beforeCall" ? verdictOf(value) : textOrNothing(value)),
  },
  event: {
    run({ panel, event }, session) {
      const shown = panels.get(keyOf(session.id, panel));
      const [[kind, { id, key, typed, at, cell, right, ...more }]] = Object.entries(event);
      if (kind === "key") {
        const place = at && { board: at[0], row: at[1][0], column: at[1][1] };
        return definition.panels[panel].onKey?.(
          key,
          contextOf(session, { prompt, typed: typed ?? key, cell: place }),
        );
      }
      const name = kind === "cell" ? (right ? "rightClick" : "click") : kind;
      const value = more.value ?? cell;
      const act = (name) => {
        const part = shown?.handlers.get(id);
        // Whoever sends this may have an older panel. A text that nobody needs any more is one
        // thing, but nobody may believe that a click has done something if it hasn't.
        const isThere = part && (name !== "select" || !part.has || part.has(key));
        if (!isThere) {
          if (name === "change" && typeof value === "string") return undefined;
          throw new Error("That isn't there any more, so nothing has happened.");
        }
        if (part.size && !part.fits(value)) {
          throw new Error(`"${id}" has no cell ${value}, so nothing has happened.`);
        }
        const isFine = !part.disabled && (!part.fits || part.fits(value));
        if (isFine) return part[name]?.(value ?? key);
      };
      if (!shown || name !== "submit" || !isNews(shown, id, value)) {
        if (name === "change") shown?.typed.set(id, value);
        return act(name);
      }
      shown.typed.set(id, value);
      const submit = () => {
        // What it does may depend on what it has just heard, so the next `view` counts.
        shown.handlers = draw(shown).handlers;
        return act("submit");
      };
      const heard = act("change");
      return typeof heard?.then === "function" ? heard.then(submit) : submit();
    },
    read: () => null,
  },
  refresh: {
    run: ({ panel }, session) => definition.panels[panel].refresh?.run(contextOf(session)),
    read(_, { panel }, session) {
      // It may show the time or something else that isn't in the state.
      const shown = panels.get(keyOf(session.id, panel));
      if (shown) shown.isOld = true;
      return null;
    },
  },
  render: {
    run: ({ language, code }) => definition.renderers[language]?.(code),
    read: (part) => drawOnce(part) ?? null,
  },
};

function start({ work, session, task }) {
  current = work;
  const { run, read } = tasks[task.task];
  const done = (value) => ended.push({ work, result: { done: read(value, task, session) ?? null } });
  const threw = (error) => ended.push({ work, result: { threw: describe(error) } });
  try {
    const value = run(task, session);
    if (typeof value?.then !== "function") return done(value);
    Promise.resolve(value).then(done).catch(threw);
  } catch (error) {
    threw(error);
  }
}

/** Nobody answers what these pieces of work still wait for. */
function forget({ works }) {
  for (const [id, { work }] of waiting) if (works.includes(work)) waiting.delete(id);
}

const orders = {
  forget,
  open,
  merge,
  close: ({ owner }) => states.delete(owner),
  start,
  answer,
  show,
  hide: ({ session, panel }) => panels.delete(keyOf(session, panel)),
};

export function obey(json) {
  const order = parse(json);
  current = undefined;
  orders[order.order](order);
}

/** Checks the states after a handler has run. Only for tests. */
export function settleStates() {
  const problems = [];
  changedStates(problems);
  if (problems.length > 0) throw problems[0];
}

/** Everything that has followed from the last order, as JSON. */
export function finish() {
  if (fatal) throw fatal.error;
  // The author has to know about them.
  for (const error of takeLost()) write("Nobody has handled an error:", error);
  const problems = [];
  const changed = changedStates(problems);
  for (const problem of problems) {
    write(problem);
    // Whoever waits for it would think that it's saved, also if it only ends later.
    const works = new Set(ended.map(({ work }) => work));
    if (current !== undefined) works.add(current);
    ended = [...works].map((work) => ({ work, result: { threw: describe(problem) } }));
  }
  const drawn = changedPanels(changed);
  if (fatal) throw fatal.error;
  const fields = [
    `"states":[${changed.map(([owner, json]) => `{"owner":${stringify(owner)},"state":${json}}`)}]`,
    `"panels":[${drawn.map(([{ session, panel }, json]) => `{"session":${stringify(session.id)},"panel":${stringify(panel)},"tree":${json}}`)}]`,
    `"ended":${stringify(ended)}`,
    `"wishes":${stringify(wishes)}`,
    `"log":${stringify(log)}`,
  ];
  if (refused !== undefined) fields.push(`"refused":${stringify(refused)}`);
  ended = [];
  wishes = [];
  log = [];
  refused = undefined;
  return `{${fields.join(",")}}`;
}

/** An error that no code has caught. */
export function noteLost(error) {
  // Something is missing in here then, and nobody knows what.
  if (isOutOfMemory(error)) fatal = { error };
  lost.push(error);
}

export const takeLost = () => {
  const errors = lost;
  lost = [];
  return errors;
};

export const takeLog = () => {
  const lines = log;
  log = [];
  return lines;
};
