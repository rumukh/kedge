// Runs inside QuickJS next to every extension. `sepulkit` re-exports the public part. The rest is
// called by the extension process and can't be imported by an extension.

export const column = (children, options) => ({ kind: "column", children, ...options });
export const row = (children, options) => ({ kind: "row", children, ...options });
export const text = (value, options) => ({ kind: "text", value: String(value), ...options });
export const button = (options) => ({ kind: "button", ...options });
export const input = (options) => ({ kind: "input", ...options });
export const list = (options) => ({ kind: "list", ...options, renderRow: options.row });
export const panel = (definition) => definition;

export function assert(condition, message = "assertion failed") {
  if (!condition) throw new Error(message);
}

// The engine has no language data. Without it these would return something, only not the right
// thing: `"ä".localeCompare("z")` says that ä comes last.
for (const [owner, names] of [
  [String, ["localeCompare", "toLocaleLowerCase", "toLocaleUpperCase"]],
  [Number, ["toLocaleString"]],
  [BigInt, ["toLocaleString"]],
  [Date, ["toLocaleString", "toLocaleDateString", "toLocaleTimeString"]],
]) {
  for (const name of names) {
    owner.prototype[name] = () => {
      throw new Error(`${name} isn't available, because extensions have no language data`);
    };
  }
}

/** Text cut in the middle of an emoji isn't valid. Replaces the broken half. */
const clean = (text) => (text === undefined || text === null ? undefined : String(text).toWellFormed());

/** Changing state without `set` would go unnoticed, so it throws instead. */
function freeze(value) {
  if (typeof value !== "object" || value === null || Object.isFrozen(value)) return value;
  for (const part of Object.values(value)) freeze(part);
  return Object.freeze(value);
}

const kind = (value) => (Array.isArray(value) ? "array" : typeof value);

/**
 * The state of the last version, as far as this one can use it. A field that is new, or that has
 * become something else, starts with its default.
 */
function carryOver(initial, saved) {
  const state = { ...initial, ...saved };
  for (const [key, value] of Object.entries(initial)) {
    const fits = state[key] === null || value === null || kind(state[key]) === kind(value);
    if (!fits) state[key] = value;
  }
  return state;
}

/** One loaded copy of a panel: its state, its handlers and the last tree it described. */
class Instance {
  #definition;
  #state;
  #edits;
  #handlers = new Map();
  #dirty = true;
  #tree;

  constructor(definition, saved) {
    if (typeof definition?.view !== "function") {
      throw new TypeError("the default export must be a panel, made with panel({ ... })");
    }
    this.#definition = definition;
    // A copy, so that tests can't change the state the live panel starts with.
    const initial = JSON.parse(JSON.stringify(definition.state));
    this.#state = freeze(carryOver(initial, saved?.state));
    this.#edits = { ...saved?.edits };
  }

  /** Describes the panel again if something changed. Returns undefined when nothing did. */
  render() {
    if (!this.#dirty) return undefined;
    this.#dirty = false;
    const handlers = new Map();
    const root = this.#definition.view({
      state: this.#state,
      set: (change) => {
        this.#state = freeze({ ...this.#state, ...change });
        this.#dirty = true;
      },
    });
    const sealed = this.#seal(root, "", handlers);
    if (!sealed) throw new TypeError("view() must return something to draw");
    if (this.#dirty) throw new Error("view() must not call set()");
    this.#handlers = handlers;
    this.#tree = { title: clean(this.#definition.title), root: sealed };
    return this.#tree;
  }

  get tree() {
    return this.#tree;
  }

  /** What the next version starts with. */
  save() {
    return { state: this.#state, edits: this.#edits };
  }

  /** Runs a handler. Events for something that is no longer on screen are ignored. */
  dispatch(event) {
    const [name, details] = Object.entries(event)[0];
    if (details.edit !== undefined) this.#edits[details.id] = details.edit;
    const handler = this.#handlers.get(details.id)?.[name];
    return handler?.(details.value ?? details.key);
  }

  #register(scope, id, handlers, entry) {
    if (typeof id !== "string" || id === "") throw new TypeError("id must be a non-empty string");
    const full = clean(scope + id);
    if (handlers.has(full)) throw new Error(`two controls have the id "${full}"`);
    handlers.set(full, entry);
    return full;
  }

  #seal(node, scope, handlers) {
    if (node === null || node === undefined || typeof node === "boolean") return undefined;
    if (typeof node === "string" || typeof node === "number") {
      return { text: { value: clean(node) } };
    }
    switch (node.kind) {
      case "column":
      case "row": {
        const children = [];
        for (const child of node.children) {
          const sealed = this.#seal(child, scope, handlers);
          if (sealed) children.push(sealed);
        }
        return { [node.kind]: { gap: node.gap, children } };
      }
      case "text":
        return { text: { value: clean(node.value), tone: node.tone, style: node.style } };
      case "button": {
        const id = this.#register(scope, node.id, handlers, { click: node.onClick });
        const { tone, disabled } = node;
        return { button: { id, label: clean(node.label), tone, disabled } };
      }
      case "input": {
        const id = this.#register(scope, node.id, handlers, {
          change: node.onChange,
          submit: node.onSubmit,
        });
        return {
          input: {
            id,
            label: clean(node.label),
            value: clean(node.value),
            placeholder: clean(node.placeholder),
            disabled: node.disabled,
            edit: this.#edits[id],
          },
        };
      }
      case "list": {
        const byKey = new Map();
        const id = this.#register(scope, node.id, handlers, {
          select: node.onSelect && ((key) => byKey.has(key) && node.onSelect(byKey.get(key))),
        });
        const items = node.items.map((item) => {
          const key = clean(node.key(item));
          if (byKey.has(key)) throw new Error(`two items in "${id}" have the key "${key}"`);
          byKey.set(key, item);
          return { key, content: this.#seal(node.renderRow(item), `${id}/${key}/`, handlers) };
        });
        return { list: { id, items, empty: clean(node.empty), selectable: Boolean(node.onSelect) } };
      }
      default:
        throw new TypeError(`not something the app can draw: ${JSON.stringify(node)}`);
    }
  }
}

function visibleText(node, lines = []) {
  const [kind, details] = Object.entries(node)[0];
  if (kind === "text") lines.push(details.value);
  if (kind === "button") lines.push(details.label);
  if (kind === "input" && details.value) lines.push(details.value);
  for (const child of details.children ?? []) visibleText(child, lines);
  for (const item of details.items ?? []) if (item.content) visibleText(item.content, lines);
  if (kind === "list" && details.items.length === 0 && details.empty) lines.push(details.empty);
  return lines;
}

/** Runs every test on its own fresh copy of the panel. */
export async function runTests(definition) {
  let passed = 0;
  for (const [name, test] of Object.entries(definition.tests ?? {})) {
    const instance = new Instance(definition);
    const edits = new Map();
    instance.render();
    const send = (event) => {
      instance.dispatch(event);
      instance.render();
    };
    const values = new Map();
    const type = (id, value) => {
      edits.set(id, (edits.get(id) ?? 0) + 1);
      values.set(id, value);
      send({ change: { id, value, edit: edits.get(id) } });
    };
    try {
      await test({
        get text() {
          return visibleText(instance.tree.root).join("\n");
        },
        click: (id) => send({ click: { id } }),
        type,
        submit: (id) => send({ submit: { id, value: values.get(id) ?? "", edit: edits.get(id) } }),
        select: (id, key) => send({ select: { id, key } }),
      });
    } catch (error) {
      const where = String(error?.stack).split("\n").find((line) => line.includes("extension:"));
      const reason = `${error?.message ?? error}${where ? ` (${where.trim()})` : ""}`;
      throw new Error(`test "${name}" failed: ${reason}`, { cause: error });
    }
    passed += 1;
  }
  return passed;
}

const describe = (value) => {
  if (typeof value === "string") return value;
  if (value instanceof Error) return `${value}\n${value.stack}`;
  return JSON.stringify(value) ?? String(value);
};

export function installConsole(write) {
  const log = (...values) => write(clean(values.map(describe).join(" ")));
  globalThis.console = { debug: log, error: log, info: log, log, warn: log };
}

let live;

export function start(definition, saved) {
  live = new Instance(definition, saved ? JSON.parse(saved) : undefined);
}

export const dispatch = (event) => live.dispatch(JSON.parse(event));

/** The new tree as JSON, or undefined if nothing changed. */
export function render() {
  const tree = live.render();
  return tree && JSON.stringify(tree);
}

export const save = () => JSON.stringify(live.save());
