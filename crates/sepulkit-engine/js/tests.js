// The tests of an extension. Each runs in an engine of its own, so that none can leave anything
// behind for the next one.
//
// Nothing gets out of here: `fake` answers instead of the host.

import { takeBreak } from "sepulkit:globals";
import {
  commandLine,
  contextOf,
  describe,
  draw,
  drawOnce,
  isReadable,
  obey,
  outcomeOf,
  placesIn,
  settleStates,
  takeLost,
  use,
  useWorld,
} from "sepulkit:live";
import { clean, show, visibleText } from "sepulkit:parts";
import { manifestOf } from "sepulkit:manifest";

const { parse, stringify } = JSON;

let definition;

export function load(exported) {
  definition = use(exported);
  return stringify(manifestOf(definition));
}

// --- What tests can check

export function assert(condition, message = "assert() failed") {
  if (!condition) throw new Error(message);
}

const sorted = (_, value) =>
  value !== null && typeof value === "object" && !Array.isArray(value)
    ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
    : value;

export function assertEqual(actual, expected, message) {
  if (Object.is(actual, expected)) return;
  const [left, right] = [stringify(actual, sorted), stringify(expected, sorted)];
  const isSame = left === right && typeof actual === typeof expected && typeof actual === "object";
  if (isSame) return;
  const difference = `expected ${show(expected)}, but it's ${show(actual)}`;
  throw new Error(message ? `${message}: ${difference}` : difference);
}

export async function assertThrows(action, part) {
  try {
    await action();
  } catch (error) {
    const { message } = describe(error);
    if (part === undefined || message.includes(part)) return;
    throw new Error(`expected an error with "${part}", but it says: ${message}`);
  }
  throw new Error("expected an error, but there was none");
}

// --- The fake world

const quote = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** `**` stands for any folders, `*` for a part of a name, and `{a,b}` for one of the two. */
function matcherOf(pattern) {
  const source = pattern.replace(
    /\*\*\/|\*\*|\*|\?|\{([^}]*)\}|[.+^$()|[\]\\]/g,
    (match, choices) => {
      if (match === "**/") return "(?:.*/)?";
      if (match === "**") return ".*";
      if (match === "*") return "[^/]*";
      if (match === "?") return "[^/]";
      if (choices !== undefined) return `(?:${choices.split(",").map(quote).join("|")})`;
      return quote(match);
    },
  );
  return new RegExp(`^${source}$`, "u");
}

const pathOf = (path) => path.replaceAll("\\", "/").replace(/^\.\//, "");

function fakeWorld() {
  const answers = new Map();
  const results = new Map();
  const starts = new Map();
  /** All that were started, by their IDs. */
  const programs = [];
  const prompts = [];
  const fake = {
    files: {},
    fetch: (url, answer) => void answers.set(url, answer),
    run: (command, result) => void results.set(command, result),
    start: (command, answer) => void starts.set(command, answer),
    prompts,
  };
  const known = (what, map) =>
    map.size === 0 ? "" : ` There are answers for: ${[...map.keys()].join(", ")}.`;
  /** How a test can name this command. Its program alone stands for all that have no answer. */
  const nameOf = (want) => stringify(isReadable(want) ? commandLine(want) : want.program);
  const world = {
    sleep: () => undefined,
    fetch({ url, method, headers, body }) {
      const answer = answers.get(url);
      if (answer === undefined) {
        throw new Error(
          `Tests have no network. Say what this one gets: fake.fetch(${stringify(url)}, { json: ` +
            `... }).${known("addresses", answers)}`,
        );
      }
      const { status = 200, text, json } =
        typeof answer === "function" ? answer({ method, headers, body }) : answer;
      return { status, headers: {}, text: text ?? (json === undefined ? "" : stringify(json)) };
    },
    run(want) {
      // Before there were quotes, it was written like the second one.
      const names = [commandLine(want), [want.program, ...want.args].join(" "), want.program];
      const result = results.get(names.find((name) => results.has(name)));
      if (result === undefined) {
        throw new Error(
          `Tests run no programs. Say what this one returns: fake.run(${nameOf(want)}, { stdout: ` +
            `"..." }).${known("commands", results)}`,
        );
      }
      return { exitCode: 0, stdout: "", stderr: "", ...result };
    },
    start(want) {
      const command = commandLine(want);
      const running = programs.findIndex((it) => it.command === command && it.exitCode === undefined);
      const folder = want.ownFolder ? "/own" : session.folder;
      if (running >= 0) return { id: running, isNew: false, folder };
      const answer = starts.get(command) ?? starts.get(want.program);
      if (answer === undefined) {
        throw new Error(
          `Tests start no programs. Say what this one answers when something is written to it: ` +
            `fake.start(${nameOf(want)}, (text) => "...\\n").${known("programs", starts)}`,
        );
      }
      const ends = typeof answer === "string";
      const program = { command, answer, output: ends ? answer : "", exitCode: ends ? 0 : undefined };
      return { id: programs.push(program) - 1, isNew: true, folder };
    },
    write({ id, text }) {
      const program = programs[id];
      const { command, exitCode, answer } = program;
      if (exitCode !== undefined) throw new Error(`${command} has ended with exit code ${exitCode}.`);
      program.output += answer(text) ?? "";
    },
    read({ id, line }) {
      const program = programs[id];
      const { command, output, exitCode } = program;
      if (line && output === "" && exitCode === undefined) {
        throw new Error(
          `${command} has nothing more to say in this test. It only answers when something is ` +
            `written to it.`,
        );
      }
      // Nothing more comes by itself, so the rest is a line, too.
      const end = line ? output.indexOf("\n") + 1 || output.length : output.length;
      const text = output.slice(0, end);
      program.output = output.slice(end);
      return {
        text: line ? text.replace(/\r?\n$/, "") : text,
        exitCode: program.output === "" ? exitCode : undefined,
        stderr: "",
        problem:
          line && output === "" ? `${command} has ended with exit code ${exitCode}.` : undefined,
      };
    },
    stop({ id }) {
      programs[id].exitCode ??= -1;
      programs[id].output = "";
    },
    readFile({ path }) {
      const text = fake.files[path] ?? fake.files[pathOf(path)];
      if (text === undefined) {
        throw new Error(
          `There's no file ${path}. Tests only have the ones in fake.files: ` +
            `fake.files[${stringify(pathOf(path))}] = "..."`,
        );
      }
      return text;
    },
    writeFile({ path, text }) {
      fake.files[pathOf(path)] = text;
    },
    findFiles({ pattern }) {
      const matcher = matcherOf(pathOf(pattern));
      return Object.keys(fake.files).filter((path) => matcher.test(path)).sort();
    },
    costs({ days }) {
      if (fake.costs === undefined) {
        throw new Error(
          "Tests know no costs. Say what there is: fake.costs = [{ time: Date.now(), model: " +
            '"gpt-6-sol", credits: 2.5, project: "/project", session: "test" }]',
        );
      }
      const start = Date.now() - days * 86_400_000;
      const missing = { isEstimate: false, cacheCredits: 0, dollars: 0 };
      const all = parse(stringify(fake.costs)).map((cost) => ({ ...missing, ...cost }));
      const costs = all.filter(({ time }) => time >= start);
      return costs.sort((a, b) => b.time - a.time);
    },
    prompt: ({ text }) => void prompts.push(text),
    progress: () => undefined,
  };
  // Live, everything that follows from an answer has its time for itself, too.
  const answer = (want) => {
    takeBreak();
    return world[want.want](want);
  };
  return { fake, answer };
}

// --- What a test gets

const session = { id: "test", folder: "/project", project: "project:test" };

/** Always the same numbers, so that a test which has passed once passes again. */
function useSameRandom() {
  let state = 0x9e3779b9;
  Math.random = () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), state | 1);
    mixed ^= mixed + Math.imul(mixed ^ (mixed >>> 7), mixed | 61);
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 2 ** 32;
  };
}

/** Runs a handler with the same limit as live. */
async function handle(run) {
  takeBreak();
  const result = await run();
  settleStates();
  takeBreak();
  return result;
}

const find = (kind, record, name) => {
  const found = record?.[name];
  if (found !== undefined) return found;
  const names = Object.keys(record ?? {}).join(", ") || "none";
  throw new Error(`There's no ${kind} "${name}". There is: ${names}.`);
};

/** The panels that a test has seen, by their names: the last tree, and the one with the most in it. */
const seen = new Map();

export function seenPanels() {
  const all = [];
  for (const [panel, { last, largest }] of seen) {
    all.push({ panel, tree: last, isLast: true });
    if (largest !== last) all.push({ panel, tree: largest, isLast: false });
  }
  return `[${all.map(({ panel, tree, isLast }) => `{"panel":${stringify(panel)},"tree":${tree},"isLast":${isLast}}`)}]`;
}

/** Where a key takes the cursor of a board. */
const MOVES = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] };
/** With these, the user gets around in the window. */
const NEVER_HEARD = /^(Escape|Esc|Tab|Home|End|PageUp|PageDown|F\d+|.*(Ctrl|Control|Alt|Meta|Cmd)\b.*)$/i;
/** Lists have these for themselves. */
const IN_LISTS = ["ArrowUp", "ArrowDown", "Enter", " "];

function testPanel(name, fake) {
  const panel = find("panel", definition.panels, name);
  const typed = new Map();
  /** Where the cursors of boards are, as far as the extension doesn't say that itself. */
  const cursors = new Map();
  /** The board that the user has touched last. */
  let active;
  const look = () => {
    const before = stringify(contextOf(session));
    const drawn = draw({ session, panel: name });
    if (stringify(contextOf(session)) !== before) {
      throw new Error(
        `\`view\` of the panel "${name}" changes the state. It only says what the user sees, so ` +
          `do that in a handler such as \`onClick\`.`,
      );
    }
    const tree = stringify(drawn.tree);
    const largest = seen.get(name)?.largest ?? "";
    seen.set(name, { last: tree, largest: tree.length > largest.length ? tree : largest });
    return drawn;
  };
  /** Does to a cell what the window does. `events` are the names of the handlers that hear of it. */
  const touch = async (board, place, events) => {
    active = board;
    cursors.set(board, place);
    for (const event of events) {
      const part = look().handlers.get(board);
      if (part?.[event]) await handle(() => part[event](place));
    }
    look();
  };
  /** The board and the cell that an ID such as `grid/3/4` means. */
  const cellOf = (id, handlers) => {
    const [, board, row, column] = /^(.+)\/(\d+)\/(\d+)$/.exec(id) ?? [];
    const part = handlers.get(board);
    return part?.size && { board, part, place: [Number(row), Number(column)] };
  };
  const click = async (id, event) => {
    const { handlers } = look();
    const cell = cellOf(id, handlers);
    if (!cell) {
      const part = handlers.get(id);
      if (part?.size) throw new Error(`"${id}" is a board. Say which cell, such as "${id}/0/0".`);
      if (part?.kind === "checkbox" && event === "click") return act(id, "change", !part.checked);
      return act(id, event);
    }
    const { board, part, place } = cell;
    if (!part.fits(place)) {
      const [rows, columns] = part.size;
      throw new Error(`"${board}" has ${rows} × ${columns} cells, so there's no "${id}".`);
    }
    if (!part[event] && !(event === "click" && part.change)) {
      throw new Error(`Nothing happens on a ${event} on "${board}", because it has no handler for it.`);
    }
    await touch(board, place, event === "click" ? ["change", "click"] : ["change", event]);
  };
  const press = async (key) => {
    if (NEVER_HEARD.test(key)) {
      throw new Error(`No panel hears "${key}", because Sepulkit's window has that key for itself.`);
    }
    const { handlers } = look();
    // The keys stay with a game when the user clicks on something like a row of digits.
    const claim = ([, part]) => (part.change ? 2 : Number(part.fixed));
    const all = [...handlers].filter(([, part]) => part.hasCursor);
    const most = Math.max(...all.map(claim));
    const boards = all.filter((board) => claim(board) === most);
    const [board, part] = boards.find(([id]) => id === active) ?? boards[0] ?? [];
    const place = part && (part.selected ?? (part.fixed ? undefined : cursors.get(board)));
    const move = MOVES[key];
    if (part && move && !part.fixed) {
      const next = place ? place.map((at, axis) => at + move[axis]) : [0, 0];
      if (part.fits(next) && next.every((at) => at >= 0)) await touch(board, next, ["change"]);
      return;
    }
    if (part?.click && place && (key === "Enter" || key === " ")) {
      return touch(board, place, ["click"]);
    }
    const [list] = [...handlers].find(([, part]) => part.select) ?? [];
    if (!part && list !== undefined && IN_LISTS.includes(key)) {
      throw new Error(`"${key}" is for the list "${list}". Use select("${list}", ...) instead.`);
    }
    if (!panel.onKey) {
      const why = move && part ? ` The board "${board}" has \`selected\` without \`onSelect\`.` : "";
      throw new Error(`The panel "${name}" has no \`onKey\`, so nothing happens on "${key}".${why}`);
    }
    const cell = place && { board, row: place[0], column: place[1] };
    const prompt = (text) => void fake.prompts.push(text);
    await handle(() => panel.onKey(key, contextOf(session, { prompt, typed: key, cell })));
    look();
  };
  const act = async (id, event, value) => {
    const { handlers } = look();
    const part = handlers.get(id);
    if (!part) {
      const ids = [...handlers.keys()].join(", ") || "nothing";
      throw new Error(`The panel "${name}" has nothing with the ID "${id}". It has: ${ids}.`);
    }
    if (part.disabled) throw new Error(`"${id}" is disabled, so the user can't touch it.`);
    if (event === "change") typed.set(id, value);
    const isIgnored = event === "change" && part.kind === "input";
    if (event === "select" && part.has && !part.has(value)) {
      throw new Error(`"${id}" has no row with the key ${stringify(value)}.`);
    }
    if (!part[event] && !isIgnored) {
      throw new Error(`"${id}" is a ${part.kind}, and nothing happens on "${event}".`);
    }
    const given = event === "submit" ? (typed.get(id) ?? part.value ?? "") : value;
    if (part.fits && !part.fits(given)) {
      const why = part.values
        ? `because its choices are ${part.values.map((value) => stringify(value)).join(", ")}`
        : `because it's a ${part.kind}`;
      throw new Error(`The user can't make ${stringify(given)} of "${id}", ${why}.`);
    }
    await handle(() => part[event]?.(given));
    look();
  };
  look();
  return {
    get text() {
      return visibleText(look().tree);
    },
    click: (id) => click(id, "click"),
    rightClick: (id) => click(id, "rightClick"),
    key: press,
    change: (id, value) => act(id, "change", value),
    submit: async (id, value) => {
      if (value !== undefined) await act(id, "change", value);
      await act(id, "submit");
    },
    select: (id, key) => {
      const isChoice = look().handlers.get(id)?.kind === "select";
      return act(id, isChoice ? "change" : "select", clean(key));
    },
    refresh: async () => {
      if (!panel.refresh) throw new Error(`The panel "${name}" has no \`refresh\`.`);
      await handle(() => panel.refresh.run(contextOf(session)));
      look();
    },
  };
}

function testContext(fake) {
  const more = {
    prompt: (text) => void fake.prompts.push(text),
    progress: () => undefined,
  };
  const { sessionState, projectState, sharedState } = contextOf(session);
  const hook = (name) => async (event) => {
    const run = find("hook", definition.hooks, name);
    const result = await handle(() => run.call(definition.hooks, event, contextOf(session)));
    return result ?? undefined;
  };
  return {
    sessionState,
    projectState,
    sharedState,
    async call(name, input) {
      const tool = find("tool", definition.tools, name);
      // The agent sends JSON, so nothing else gets through.
      const given = parse(stringify(input ?? {}));
      const result = await handle(() => tool.run(given, contextOf(session, more)));
      return outcomeOf(result).text;
    },
    async command(name, text = "") {
      const command = find("command", definition.commands, name);
      const result = await handle(() => command.run(text, contextOf(session, more)));
      return result ?? undefined;
    },
    panel: (name) => testPanel(name, fake),
    hooks: {
      beforePrompt: hook("beforePrompt"),
      beforeCall: hook("beforeCall"),
      afterCall: hook("afterCall"),
      beforeEnd: hook("beforeEnd"),
    },
    render(language, code) {
      const tree = drawOnce(find("renderer", definition.renderers, language)(code));
      return tree && visibleText(tree);
    },
    fake,
  };
}

const openStates = (saved) => {
  for (const state of saved) obey(stringify({ order: "open", ...state }));
};
const fresh = ["", session.project, session.id].map((owner) => ({
  owner,
  state: null,
  isForeign: false,
}));

export const testNames = () => stringify(Object.keys(definition.tests ?? {}));

/** Returns undefined if it's fine, and otherwise the error as JSON. */
export async function runTest(name) {
  useSameRandom();
  openStates(fresh);
  const { fake, answer } = fakeWorld();
  useWorld(answer);
  try {
    await definition.tests[name](testContext(fake));
    return undefined;
  } catch (error) {
    // Here, a position always helps, because it says which check has failed.
    const { message, stack } = describe(error);
    return stringify({ message, stack: stack || placesIn(error?.stack) });
  }
}

/** In what has run until now. As JSON, like the others. */
export const lostErrors = () => {
  const lost = takeLost().map(describe);
  if (lost.length === 0) return undefined;
  const messages = lost.map(({ message }) => message).join("\n");
  return stringify({ message: `Nobody has handled an error: ${messages}`, stack: lost[0].stack });
};

/**
 * Draws all panels: with fresh states, or for some sessions with those that were saved. Returns the
 * trees or the errors by panel, as JSON.
 */
export function drawAll(json) {
  const { saved, sessions } = parse(json);
  openStates(fresh);
  openStates(saved);
  const drawn = {};
  for (const { id, project } of sessions.length > 0 ? sessions : [session]) {
    for (const panel of Object.keys(definition.panels ?? {})) {
      // The first error is enough.
      if (drawn[panel]?.threw) continue;
      try {
        const { tree } = draw({ session: { ...session, id, project }, panel, rows: {} });
        drawn[panel] ??= { done: tree };
      } catch (error) {
        drawn[panel] = { threw: describe(error) };
      }
    }
  }
  return stringify(drawn);
}
