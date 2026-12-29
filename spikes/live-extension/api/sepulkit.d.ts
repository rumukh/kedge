/**
 * Everything an extension can import. There is no DOM, no Node and no network:
 * what isn't declared here or in the ECMAScript library doesn't exist.
 */
declare module "sepulkit" {
  /** Something the app can draw. Made by the functions below, never by hand. */
  export interface Node {
    readonly kind: "column" | "row" | "text" | "button" | "input" | "list";
  }

  /** Strings and numbers become text. Empty values are skipped, so `ready && button(...)` works. */
  export type Child = Node | string | number | false | null | undefined;

  export type Tone = "normal" | "muted" | "accent" | "good" | "warning" | "bad";
  export type Gap = "none" | "small" | "medium" | "large";

  export function column(children: readonly Child[], options?: { gap?: Gap }): Node;
  export function row(children: readonly Child[], options?: { gap?: Gap }): Node;

  export function text(
    value: string | number,
    options?: { tone?: Tone; style?: "body" | "heading" | "code" },
  ): Node;

  export function button(options: {
    /** Unique in the panel, or in its row when the button is inside a list. */
    id: string;
    label: string;
    tone?: Tone;
    disabled?: boolean;
    onClick: () => void | Promise<void>;
  }): Node;

  /**
   * A single-line text field. The app owns the text while the user types, so typing never waits
   * for the extension. `value` is applied only if the extension has already seen the latest edit.
   */
  export function input(options: {
    id: string;
    /** Read out by screen readers. */
    label: string;
    value?: string;
    placeholder?: string;
    disabled?: boolean;
    onChange?: (value: string) => void | Promise<void>;
    onSubmit?: (value: string) => void | Promise<void>;
  }): Node;

  /** A scrolling list. Only the visible rows are drawn. */
  export function list<Item>(options: {
    id: string;
    items: readonly Item[];
    /** Identifies an item when the list changes. */
    key: (item: Item) => string;
    row: (item: Item) => Child;
    /** Shown when there are no items. */
    empty?: string;
    onSelect?: (item: Item) => void | Promise<void>;
  }): Node;

  /** What JSON can't carry. */
  type Lossy =
    | bigint
    | symbol
    | ((...args: never[]) => unknown)
    | Date
    | RegExp
    | Promise<unknown>
    | ReadonlyMap<unknown, unknown>
    | ReadonlySet<unknown>
    | ArrayBuffer
    | ArrayBufferView;

  /** Only values that survive JSON. The text is what shows up in the error for anything else. */
  export type Plain<T> = T extends string | number | boolean | null | undefined
    ? T
    : T extends Lossy
      ? "State can only hold plain values, arrays and objects"
      : { [Key in keyof T]: Plain<T[Key]> };

  export interface PanelTest {
    /** All visible text, one line per text, label or value. */
    readonly text: string;
    click(id: string): void;
    type(id: string, value: string): void;
    submit(id: string): void;
    select(id: string, key: string): void;
  }

  export interface Panel<State> {
    title: string;
    /** Carried over when a new version replaces this one. */
    state: State & Plain<State>;
    /** Describes the panel. Runs again after every `set`. */
    view: (context: { state: Readonly<State>; set: (change: Partial<State>) => void }) => Node;
    /** Run in a throwaway process before the version goes live. */
    tests?: Record<string, (panel: PanelTest) => void | Promise<void>>;
  }

  export function panel<State extends object>(definition: Panel<State>): Panel<State>;

  export function assert(condition: unknown, message?: string): asserts condition;
}

/** Goes to the extension's log. */
declare const console: {
  log(...values: unknown[]): void;
  warn(...values: unknown[]): void;
  error(...values: unknown[]): void;
};
