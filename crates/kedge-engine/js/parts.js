// What panels are made of: the functions that make parts, and the plain data that becomes of them.

const { stringify } = JSON;

/** The most levels that parts can have. */
const DEEPEST = 16;

// A `kind` in the options would win otherwise.
const part = (kind) => (options) => ({ ...options, kind });

export const column = (children, options) => ({ ...options, children, kind: "column" });
export const row = (children, options) => ({ ...options, children, kind: "row" });
export const spacer = () => ({ kind: "spacer" });
export const text = (value, options) => ({ ...options, value, kind: "text" });
export const markdown = (value) => ({ value, kind: "markdown" });
export const code = (value, options) => ({ ...options, value, kind: "code" });
export const diff = (before, after, options) => ({ ...options, before, after, kind: "diff" });
export const link = (label, url) => ({ label, url, kind: "link" });
export const image = part("image");
export const button = part("button");
export const checkbox = part("checkbox");
export const select = part("select");
export const input = part("input");
export const list = part("list");
export const table = part("table");
export const drawing = part("drawing");

/** A text that was cut in the middle of an emoji isn't valid. This replaces the broken half. */
export const clean = (text) => String(text).toWellFormed();

const maybe = (text) => (text === undefined || text === null ? undefined : clean(text));

/** Anything as text, for a message. */
export function show(value) {
  if (typeof value === "string") return value;
  if (value instanceof Error) return `${value}`;
  try {
    return stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
}

/** Something's wrong with a part, so the author has to know which one. */
const fail = (message) => {
  throw new TypeError(message);
};

/**
 * Turns parts into data. The handlers stay here: `handlers` gets them by the ID of their part. If
 * there's no such map, nothing in there may have any.
 *
 * `wanted(id)` says which rows of a list somebody wants to see, as an array of numbers. Without, all
 * are there.
 */
export class Drawing {
  #handlers;
  #wanted;

  constructor(handlers, wanted) {
    this.#handlers = handlers;
    this.#wanted = wanted;
  }

  /** The data for a part, or undefined if there's nothing to draw. */
  draw(part, scope = "", depth = 0) {
    if (part === null || part === undefined || typeof part === "boolean") return undefined;
    if (typeof part === "string" || typeof part === "number") {
      return { kind: "text", value: clean(part) };
    }
    if (depth === DEEPEST) fail(`The parts are nested more than ${DEEPEST} levels deep.`);
    const draw = this[`_${part.kind}`];
    if (typeof draw !== "function") {
      fail(
        `This can't be drawn: ${show(part).slice(0, 200)}. Parts are made with the functions from ` +
          `"kedge", such as text().`,
      );
    }
    return draw.call(this, part, scope, depth);
  }

  #children(part, scope, depth) {
    if (!Array.isArray(part.children)) fail(`${part.kind}() needs an array of parts.`);
    const drawn = part.children.map((child) => this.draw(child, scope, depth + 1));
    return drawn.filter((child) => child !== undefined);
  }

  /** Makes the ID of a part unique in its panel. */
  #register(part, scope, handlers) {
    if (typeof part.id !== "string" || part.id === "") {
      fail(`Every ${part.kind} needs an \`id\`, and it has to be a text.`);
    }
    const id = clean(scope + part.id);
    if (!this.#handlers) {
      // A list is fine as long as there's nothing to select.
      if ("select" in handlers && !handlers.select) return id;
      fail(
        `A ${part.kind} that does something can't be in here, because nothing can be clicked in ` +
          `what a tool or a renderer shows. Use a panel for that.`,
      );
    }
    if (this.#handlers.has(id)) fail(`Two parts have the ID "${id}".`);
    this.#handlers.set(id, { ...handlers, kind: part.kind, disabled: Boolean(part.disabled) });
    return id;
  }

  _column(part, scope, depth) {
    return { kind: "column", gap: part.gap, children: this.#children(part, scope, depth) };
  }

  _row(part, scope, depth) {
    return { kind: "row", gap: part.gap, children: this.#children(part, scope, depth) };
  }

  _spacer() {
    return { kind: "spacer" };
  }

  _text({ value, tone, style }) {
    return { kind: "text", value: clean(value), tone, style };
  }

  _markdown({ value }) {
    return { kind: "markdown", value: clean(value) };
  }

  _code({ value, language }) {
    return { kind: "code", value: clean(value), language: maybe(language) };
  }

  _diff({ before, after, path }) {
    return { kind: "diff", before: clean(before), after: clean(after), path: maybe(path) };
  }

  _link({ label, url }) {
    if (!/^https?:\/\//i.test(url)) fail(`A link has to start with https:// or http://, not ${url}`);
    return { kind: "link", label: clean(label), url: clean(url) };
  }

  _image({ data, type, label, width }) {
    return { kind: "image", data: clean(data), type, label: clean(label), width };
  }

  _button(part, scope) {
    const id = this.#register(part, scope, { click: part.onClick });
    const { tone, disabled, confirm } = part;
    return { kind: "button", id, label: clean(part.label), tone, disabled, confirm: maybe(confirm) };
  }

  _checkbox(part, scope) {
    const fits = (value) => typeof value === "boolean";
    const id = this.#register(part, scope, { change: part.onChange, fits });
    const { checked, disabled } = part;
    return {
      kind: "checkbox",
      id,
      label: clean(part.label),
      checked: Boolean(checked),
      disabled,
    };
  }

  _select(part, scope) {
    const choices = Array.isArray(part.choices)
      ? part.choices.map((value) => ({ value: clean(value), label: clean(value) }))
      : Object.entries(part.choices).map(([value, label]) => ({ value, label: clean(label) }));
    const fits = (value) => choices.some((choice) => choice.value === value);
    const id = this.#register(part, scope, { change: part.onChange, fits });
    const { disabled } = part;
    return { kind: "select", id, label: clean(part.label), value: clean(part.value), choices, disabled };
  }

  _input(part, scope) {
    const { onChange: change, onSubmit: submit, value } = part;
    const fits = (value) => typeof value === "string";
    const id = this.#register(part, scope, { change, submit, value, fits });
    return {
      kind: "input",
      id,
      label: clean(part.label),
      value: maybe(part.value),
      placeholder: maybe(part.placeholder),
      multiline: part.multiline,
      disabled: part.disabled,
      listens: Boolean(part.onChange) || undefined,
    };
  }

  /** The rows of a list or a table that somebody wants to see. `draw` makes the content of one. */
  #rows(part, scope, draw) {
    if (!Array.isArray(part.items)) fail(`The items of "${part.id}" have to be an array.`);
    const items = new Map();
    const select = part.onSelect && ((key) => part.onSelect(items.get(key)));
    const id = this.#register(part, scope, { select, has: (key) => items.has(key) });
    const all = part.items.length;
    const wanted = this.#wanted?.(id) ?? Array.from({ length: all }, (_, index) => index);
    const rows = [];
    for (const index of wanted) {
      if (index >= all) continue;
      const item = part.items[index];
      const key = clean(part.key(item));
      if (items.has(key)) fail(`Two items of "${id}" have the key "${key}".`);
      items.set(key, item);
      rows.push({ index, key, ...draw(item, `${id}/${key}/`) });
    }
    return { id, total: all, rows, empty: maybe(part.empty), selectable: Boolean(select) || undefined };
  }

  _list(part, scope, depth) {
    const draw = (item, scope) => ({ content: this.draw(part.row(item), scope, depth + 1) });
    return { kind: "list", ...this.#rows(part, scope, draw) };
  }

  _table(part, scope, depth) {
    const { columns } = part;
    // A cell can be empty, but it still needs its place.
    const cell = (column, item, scope) => this.draw(column.cell(item), scope, depth + 1) ?? null;
    const draw = (item, scope) => ({ cells: columns.map((column) => cell(column, item, scope)) });
    const heads = columns.map(({ title, align }) => ({ title: clean(title), align }));
    return { kind: "table", columns: heads, ...this.#rows(part, scope, draw) };
  }

  _drawing({ width, height, label, shapes }) {
    const drawn = shapes.map((shape) => {
      const text = shape.kind === "text" ? { text: clean(shape.text) } : undefined;
      return { ...shape, ...text };
    });
    return { kind: "drawing", width, height, label: clean(label), shapes: drawn };
  }
}

/** Everything that can be read in a tree, with a line for each text, label and value. */
export function visibleText(tree) {
  const lines = [];
  const look = (part) => {
    if (!part) return;
    if (part.label !== undefined) lines.push(part.label);
    if (part.kind === "select") {
      const chosen = part.choices.find(({ value }) => value === part.value);
      lines.push(chosen?.label ?? part.value);
    } else if (part.value) {
      lines.push(part.value);
    }
    if (part.kind === "diff") lines.push(part.before, part.after);
    if (part.kind === "drawing") {
      lines.push(...part.shapes.filter(({ kind }) => kind === "text").map(({ text }) => text));
    }
    if (part.total === 0 && part.empty) lines.push(part.empty);
    for (const { title } of part.columns ?? []) lines.push(title);
    for (const child of part.children ?? []) look(child);
    for (const { content, cells } of part.rows ?? []) [content, ...(cells ?? [])].forEach(look);
  };
  look(tree);
  return lines.join("\n");
}
