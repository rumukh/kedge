// The tests of an extension. Each runs in an engine of its own, so that none can leave anything
// behind for the next one.
//
// Nothing gets out of here: `fake` answers instead of the host.

import { takeBreak } from "kedge:globals";
import {
  contextOf,
  describe,
  draw,
  drawOnce,
  obey,
  outcomeOf,
  placesIn,
  settleStates,
  takeLost,
  use,
  useWorld,
} from "kedge:live";
import { clean, show, visibleText } from "kedge:parts";
import { manifestOf } from "kedge:manifest";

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
  const prompts = [];
  const fake = {
    files: {},
    fetch: (url, answer) => void answers.set(url, answer),
    run: (command, result) => void results.set(command, result),
    prompts,
  };
  const known = (what, map) =>
    map.size === 0 ? "" : ` There are answers for: ${[...map.keys()].join(", ")}.`;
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
    run({ program, args }) {
      const command = [program, ...args].join(" ");
      const result = results.get(command);
      if (result === undefined) {
        throw new Error(
          `Tests run no programs. Say what this one returns: fake.run(${stringify(command)}, { ` +
            `stdout: "..." }).${known("commands", results)}`,
        );
      }
      return { exitCode: 0, stdout: "", stderr: "", ...result };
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
      const all = parse(stringify(fake.costs)).map((cost) => ({ cacheCredits: 0, ...cost }));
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

function testPanel(name) {
  const panel = find("panel", definition.panels, name);
  const typed = new Map();
  const look = () => {
    const before = stringify(contextOf(session));
    const drawn = draw({ session, panel: name });
    if (stringify(contextOf(session)) !== before) {
      throw new Error(
        `\`view\` of the panel "${name}" changes the state. It only says what the user sees, so ` +
          `do that in a handler such as \`onClick\`.`,
      );
    }
    return drawn;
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
      throw new Error(`The user can't make ${stringify(given)} of "${id}", because it's a ${part.kind}.`);
    }
    await handle(() => part[event]?.(given));
    look();
  };
  look();
  return {
    get text() {
      return visibleText(look().tree);
    },
    click: (id) => act(id, "click"),
    change: (id, value) => act(id, "change", value),
    submit: (id) => act(id, "submit"),
    select: (id, key) => act(id, "select", clean(key)),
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
    panel: testPanel,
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
