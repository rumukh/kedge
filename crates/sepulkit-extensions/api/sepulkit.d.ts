//# Lines like this one say who needs what follows. See `src/guide.rs`.
//#
/**
 * Everything that an extension of Sepulkit can use. An extension is one TypeScript file with
 * `export default extension({ ... })`. All of it is optional, except for the name and description.
 *
 * There's no DOM and no Node: what isn't declared here or in ECMAScript 2026 doesn't exist.
 */
declare module "sepulkit" {
  export function extension<
    SessionState extends object = {},
    ProjectState extends object = {},
    SharedState extends object = {},
    const Tools extends Record<string, unknown> = {},
  >(definition: Definition<SessionState, ProjectState, SharedState, Tools>): Extension;

  export interface Definition<SessionState, ProjectState, SharedState, Tools> {
    /** Lower-case letters, digits and dashes. With another name, it's another extension. */
    name: string;
    /** For the user, in one sentence. */
    description: string;

    //# tool panel hook
    /**
     * What it remembers for each session, with the values that a new session starts with. Change it
     * directly, wherever you get it: Sepulkit saves it and draws the panels again.
     *
     * It survives restarts and new versions. New fields get their first value, and a field that has
     * become something else, such as a list instead of a number, starts again. It can hold what
     * JSON can.
     */
    sessionState?: SessionState & Plain<SessionState>;
    /**
     * The same for each project: all sessions in the same Git repository or folder have it together,
     * also later ones. Whatever the user would miss in the next session belongs here, such as todos,
     * notes and results.
     */
    projectState?: ProjectState & Plain<ProjectState>;
    /** The same, but one for all sessions everywhere, such as settings. */
    sharedState?: SharedState & Plain<SharedState>;
    /**
     * Makes what an older version has saved fit this one, for example by giving old items a new
     * field. Runs with each new version, before the new fields get their values, so look first
     * whether there's something to do. Each state comes alone, so nothing can go from one to another.
     */
    migrate?: (saved: { sessionState?: any; projectState?: any; sharedState?: any }) => void;

    /** What it needs beyond that. */
    needs?: Needs;

    //# tool
    /** For agents. They call them `extension.tool`, for example `todo.add`. */
    tools?: {
      [Name in keyof Tools]: Tool<Tools[Name], Context<SessionState, ProjectState, SharedState>>;
    };
    //# panel hook
    /** For the user, who runs them as `/extension.command` or with a key. */
    commands?: Record<string, Command<Context<SessionState, ProjectState, SharedState>>>;
    //# panel
    /** Shown next to a session. */
    panels?: Record<string, Panel<Context<SessionState, ProjectState, SharedState>>>;
    //# hook
    /** Follow what agents do. */
    hooks?: Hooks<Context<SessionState, ProjectState, SharedState>>;
    //# panel
    /**
     * Draw code blocks in replies, for example as a chart. The name is the language in lower case,
     * such as `csv`. If one returns nothing, the block stays as it is. Only links in there can be
     * clicked, and the user can always look at the code, too.
     */
    renderers?: Record<string, (code: string) => Node | undefined>;
    //# theme hook
    themes?: Record<string, Theme>;

    //# tool panel hook
    /**
     * Sepulkit runs them before a version goes live. Each gets its own copy of the extension, with
     * fresh state, with the same random numbers every time, and without the rest of the world:
     * `fake` says what's there.
     */
    tests?: Record<
      string,
      (test: Test<SessionState, ProjectState, SharedState, Tools>) => unknown
    >;
    //#
  }

  //# tool panel hook
  export interface Context<SessionState, ProjectState, SharedState> {
    /** Of this session, and of its project. */
    sessionState: SessionState;
    projectState: ProjectState;
    sharedState: SharedState;
    session: Session;
  }

  /** The session that all of this is about. Paths start in its folder. */
  export interface Session {
    readonly id: string;
    /** Where its agent works. */
    readonly folder: string;
    /** Fails if there's no such file, or if it isn't text. */
    readFile(path: string): Promise<string>;
    /** Needs `needs.folders`. Creates the folders on the way. */
    writeFile(path: string, text: string): Promise<void>;
    /** The files that fit a pattern such as `src/*.rs`. `**` stands for any folders. Leaves out what Git ignores. */
    findFiles(pattern: string): Promise<string[]>;
    /**
     * Runs a program, without a shell. Needs `needs.programs`. Look at the exit code yourself. After
     * `seconds` it's stopped, and this fails. That's 60 if you leave it out, and 600 at most.
     */
    run(
      program: string,
      args?: readonly string[],
      options?: { input?: string; seconds?: number; env?: Record<string, string> },
    ): Promise<{ exitCode: number; stdout: string; stderr: string }>;
    /**
     * The same for one that keeps running, such as a language server or the shell of a database. If this
     * session already has it with the same arguments, you get that one. So just call this wherever you
     * need it.
     *
     * One tool, click or `refresh` uses it at a time, from its first `write` or read until its own end,
     * and the others wait. If the user stops that one, the program ends, too. It also ends when nobody
     * has used it for `minutes`, 10 if you leave it out, with the session, and with a new version.
     */
    start(
      program: string,
      args?: readonly string[],
      options?: {
        /** Runs each time that it was really started, for example for a handshake. */
        begin?: (program: Program) => unknown;
        minutes?: number;
        env?: Record<string, string>;
        /**
         * Starts it in a folder of this extension instead of the session's. For `npx` and the like, which
         * would rather run what they find in the project.
         */
        ownFolder?: boolean;
      },
    ): Promise<Program>;
  }

  /** A program that keeps running. */
  export interface Program {
    /** Most programs wait for the end of the line, which is `\n`. */
    write(text: string): Promise<void>;
    /**
     * The next line that it writes. Fails if it has ended. If there's none for `seconds`, it's stopped,
     * and this fails. That's 60 if you leave it out, and 600 at most.
     */
    readLine(options?: { seconds?: number }): Promise<string>;
    /**
     * All that it has written since, which may end in the middle of a line. If that's nothing, this waits
     * for `seconds`, 0 if you leave it out.
     */
    read(options?: { seconds?: number }): Promise<string>;
    stop(): Promise<void>;
    /** Only once it has ended and you've read everything. -1 if it was stopped. */
    readonly exitCode: number | undefined;
    /** The end of what it has written there. */
    readonly stderr: string;
    /** Where it was started. */
    readonly folder: string;
  }

  //# panel hook
  /** In handlers of commands and panels, because there the user has asked for something. */
  export interface Prompting {
    /** Sends a prompt to the agent of this session. It and the user see where that comes from. */
    prompt(text: string): void;
  }

  //# tool panel hook
  // --- What it needs

  /**
   * The user is asked before the extension goes live, and again when a new version needs more. With
   * `secrets` or `conversation`, they're asked for every version. So each one has a reason, in words
   * for someone who doesn't know the code.
   *
   * Works without: state, tools, commands, panels, themes, and reading files in the session's
   * folder.
   */
  export interface Needs {
    /** Servers for `fetch`: `{ "api.github.com": "Reads the state of the checks" }`. */
    network?: Record<string, string>;
    /**
     * Keys and passwords. The user enters them. Each is only for one server, see `secret`, or for one of
     * the `programs`, which has it as an environment variable.
     */
    secrets?: Record<string, { server: string; why: string } | { program: string; why: string }>;
    /**
     * For `session.run` and `start`: `{ git: "Finds out what has changed" }` allows any arguments, and
     * `{ "git log -20": "..." }` only these, which is easier to agree to. What's in `env` comes first, as
     * in `DEBUG=1 node server.js`.
     */
    programs?: Record<string, string>;
    /** Folders such as `~/notes`. `.` is the one of the session. */
    folders?: Record<string, { access: "read" | "write"; why: string }>;
    //# hook
    /**
     * For hooks. They hear what the user writes and what agents do, in all sessions, and what they
     * say reaches the agents there.
     */
    conversation?: string;
    //# tool panel hook
    /** For `costs`. */
    costs?: string;
  }

  //# tool panel hook mcp
  /**
   * Stands for a secret in `fetch`, such as `Bearer ${secret("GITHUB_TOKEN")}` in a header. Sepulkit
   * puts in the real one when the request leaves. The extension never gets to see it.
   */
  export function secret(name: string): string;

  //# tool panel hook
  /**
   * What the user's agents have cost, in all sessions of the last `days`, 366 at most. One entry for
   * each prompt that is done, the newest first. If there are more than 10,000, the oldest are missing.
   */
  export function costs(options: { days: number }): Promise<Cost[]>;
  export interface Cost {
    /** When the agent began, as in `new Date(time)`. */
    time: number;
    model: string;
    /** AI credits. What was paid in dollars counts, too: a dollar is a hundred credits. */
    credits: number;
    /**
     * Whether `credits` is partly an estimate. If the user writes something while the model is
     * thinking, its reply ends early, and then Copilot doesn't say what it has cost.
     */
    isEstimate: boolean;
    /**
     * What came on top of `credits` afterwards: while the user was away, Sepulkit has kept the
     * conversation in the model's cache, so that it costs less to go on. Mostly 0.
     */
    cacheCredits: number;
    /**
     * How much of both was paid in dollars, because the model isn't from GitHub Copilot. So for those,
     * show this, and not the credits. Mostly 0.
     */
    dollars: number;
    /** The folder of the project. */
    project: string;
    /** The ID of the session. */
    session: string;
  }

  //# mcp
  // --- MCP servers

  /**
   * Makes an extension of an MCP server: `extension({ name: "linear", description: "...", ...mcp({ ... }) })`.
   * Its tool `tools` lists what the server can do, and `call` does it. The user is asked before an agent uses
   * something of it for the first time, and each time if it can destroy something.
   */
  export function mcp(server: McpServer): Mcp;
  /** `why` is for the user: what they get from it. The rest has the same names as in `.mcp.json`. */
  export type McpServer = { why: string } & (
    | {
        url: string;
        /** A key is `{ Authorization: `Bearer ${secret("LINEAR_KEY")}` }`. */
        headers?: Record<string, string>;
      }
    | {
        /** It starts in a folder of its own. So if it needs the project, give it the whole path. */
        command: string;
        args?: readonly string[];
        /** A key is `{ LINEAR_KEY: secret("LINEAR_KEY") }`. Both have the same name. */
        env?: Record<string, string>;
        /** It ends when nobody has used it for so long, 10 if you leave it out. Then it forgets everything. */
        minutes?: number;
      }
  );

  //# tool
  // --- Tools

  export interface Tool<P, Context> {
    /** For the agent: what it does, and when to use it. */
    description: string;
    /** By name. Sepulkit checks what the agent sends before `run` gets it. */
    parameters?: P & Checked<P>;
    /** It changes nothing, so it can run side by side with others. */
    readOnly?: boolean;
    /**
     * What the user is asked before a call. Return it for everything that can't be undone. This only
     * finds out what to ask, so it can't use servers and programs or change files.
     */
    confirm?: (args: Arguments<P>, context: Context) => string | undefined;
    /** The agent gets the text, or the message if this throws an error. */
    run(args: Arguments<P>, context: Context & Progress): Result | Promise<Result>;
  }

  /**
   * `view` is what the user sees of it, also later, for example a chart. Only links in there can be
   * clicked, and a list has its first 100 rows. If the agent calls the tool again in the same turn,
   * only the newest `view` is open. The agent just gets the text and the `images`, which the user sees,
   * too. They're in Base64, and there can be four.
   */
  export type Result = string | { text: string; view?: Node; images?: readonly string[] };

  export interface Progress {
    /** Tells the user how far it is. */
    progress(text: string): void;
  }

  /** An object without `properties` can have any. */
  export type Parameter = { description?: string; optional?: true } & (
    | { type: "string"; enum?: readonly string[] }
    | { type: "number" | "integer"; minimum?: number; maximum?: number }
    | { type: "boolean" }
    | { type: "array"; items: Parameter }
    | { type: "object"; properties?: Record<string, Parameter> }
  );

  //# panel hook
  // --- Commands

  export interface Command<Context> {
    /** Such as `Remove what's done`. */
    title: string;
    /**
     * Such as `ctrl-shift-t`. On a Mac, `ctrl` is the command key. Don't use `alt` with a character,
     * because that types something on a Mac, and together with `ctrl` on many other keyboards.
     * Without effect if the key is already taken.
     */
    key?: string;
    /** What the user is asked first. For everything that can't be undone. */
    confirm?: string;
    /** `text` is what the user has written after the name. They see what this returns. */
    run(text: string, context: Context & Prompting): void | string | Promise<void | string>;
  }

  //# hook
  // --- Hooks

  /**
   * What a hook returns goes to the agent as a note, after everything it already has. Hooks have
   * ten seconds. If one fails or takes longer, the agent goes on without it. All of them need
   * `needs.conversation`.
   */
  export interface Hooks<Context> {
    /** Before the agent gets a prompt. */
    beforePrompt?(event: { prompt: string }, context: Context): Note | Promise<Note>;
    /**
     * Before a call runs. The agent gets the reason if it's denied. `ask` lets the user decide. If
     * Sepulkit ends in the middle of this, it hears about the same call again.
     */
    beforeCall?(
      event: Call,
      context: Context,
    ):
      | { deny: string }
      | { ask: string }
      | void
      | Promise<{ deny: string } | { ask: string } | void>;
    /** After a call has ended, before the agent goes on. */
    afterCall?(
      event: Call & { output: string; failed: boolean },
      context: Context,
    ): Note | Promise<Note>;
    /**
     * When the agent thinks that it's done. With a note, it goes on. `notes` counts how many it has
     * got here already. After three, it may stop anyway.
     */
    beforeEnd?(event: { notes: number }, context: Context): Note | Promise<Note>;
  }

  export type Note = string | void;
  export interface Call {
    /** `shell`, `read`, `edit`, `write`, or one of an extension, such as `todo.add`. */
    tool: string;
    /**
     * For `shell`, that's `{ command }`. The others have a `path`. An `edit` also has `old_text` and
     * `new_text`. If it has many changes, hooks hear about each of them like this.
     */
    input: Record<string, any>;
  }

  //# panel
  // --- Panels

  export interface Panel<Context> {
    title: string;
    /**
     * Shows the panel and goes there, and hides it the next time. Write it as for a command. The
     * user can also open it without one.
     */
    key?: string;
    /**
     * Says what the user sees. It runs again after every change of the state, so it only looks at
     * the state and never changes it. Handlers in it, such as `onClick`, do that.
     */
    view(context: Context & Prompting): Node;
    /**
     * Gets data: when the panel opens, and then every so many seconds, at least 1, as long as it's
     * visible.
     */
    refresh?: { seconds: number; run(context: Context): unknown };
    /**
     * Hears each key while the keyboard is in the panel and not in a field. They're named as in a
     * browser: `5`, `a`, ` `, `Enter`, `Backspace`, `ArrowLeft`. The arrows and Enter belong to a
     * board or a list first, if something can be selected or clicked there. Tab, Escape, Home, End,
     * Page Up, Page Down and all with Ctrl or Alt never come here.
     */
    onKey?(key: string, context: Context & Prompting & Pressed): unknown;
  }
  export interface Pressed {
    /** Where the cursor is, if there's a board with one. */
    cell?: { board: string; row: number; column: number };
    /** What the key writes. On a Cyrillic keyboard, that's `т` where `key` is `n`. */
    typed: string;
  }

  //# tool panel
  /** Something to draw. The functions below make them. */
  export interface Node {
    readonly kind: string;
  }
  //# panel
  /** Empty ones are left out, so `isDone && text("Done")` works. */
  export type Child = Node | string | number | false | null | undefined;
  /** What it means. The theme has the colour for it. */
  export type Tone = "normal" | "muted" | "accent" | "good" | "warning" | "bad";
  export type Gap = "none" | "small" | "medium" | "large";

  /** Below each other. */
  export function column(children: readonly Child[], options?: { gap?: Gap }): Node;
  /** Side by side. */
  export function row(children: readonly Child[], options?: { gap?: Gap }): Node;
  /** Takes the rest of a row, so that what follows is on the right. */
  export function spacer(): Node;

  export function text(
    value: string | number,
    options?: { tone?: Tone; style?: "body" | "heading" | "small" | "code" },
  ): Node;
  //# tool panel
  export function markdown(value: string): Node;
  //# just tool
  // The part for panels has many more, such as tables and drawings.
  //# panel
  /** `language` is a name or a file ending, such as `rust` or `rs`. */
  export function code(value: string, options?: { language?: string }): Node;
  /** What has changed from one text to the other. */
  export function diff(before: string, after: string, options?: { path?: string }): Node;
  /**
   * Opens in the browser. The mouse shows where it leads. If the label looks like another address,
   * the real one is next to it.
   */
  export function link(label: string, url: string): Node;
  /** A GIF doesn't move. */
  export function image(options: {
    /** In Base64. */
    data: string;
    type: "image/png" | "image/jpeg" | "image/webp" | "image/gif";
    /** For people who can't see it. */
    label: string;
    /** In pixels. It gets smaller if there's less space. */
    width?: number;
  }): Node;

  // Everything that the user can touch has an `id`, unique in its panel or in its row of a list. Keep
  // it in new versions, so that clicks and half-written texts find their way there.

  export function button(options: {
    id: string;
    label: string;
    tone?: Tone;
    disabled?: boolean;
    /** What the user is asked first. For everything that can't be undone. */
    confirm?: string;
    onClick: () => unknown;
  }): Node;
  export function checkbox(options: {
    id: string;
    label: string;
    checked: boolean;
    disabled?: boolean;
    onChange: (checked: boolean) => unknown;
  }): Node;
  export function select<Choice extends string>(options: {
    id: string;
    label: string;
    value: Choice;
    /** 200 at most. Or an object with a label for each. */
    choices: readonly Choice[] | Readonly<Record<Choice, string>>;
    disabled?: boolean;
    onChange: (value: Choice) => unknown;
  }): Node;
  /** A field for text. The user's typing never waits for the extension. */
  export function input(options: {
    id: string;
    label: string;
    /**
     * What's in there. If you don't listen with `onChange`, it's there again after Enter, so an
     * empty one makes the field empty. Without a value, the text stays and is selected.
     */
    value?: string;
    placeholder?: string;
    multiline?: boolean;
    disabled?: boolean;
    /** Keep the text in a state here, and it's still there when the user starts the app again. */
    onChange?: (value: string) => unknown;
    /**
     * The user has pressed Enter, or Ctrl+Enter if it's `multiline`. If `onChange` doesn't know the
     * text yet, that runs first.
     */
    onSubmit?: (value: string) => unknown;
  }): Node;

  /** For everything that can get long. Only what's visible is drawn. */
  export function list<Item>(options: {
    id: string;
    items: readonly Item[];
    /** Tells the items apart when the list changes. */
    key: (item: Item) => string | number;
    row: (item: Item) => Child;
    /** What's there if there are no items. */
    empty?: string;
    onSelect?: (item: Item) => unknown;
  }): Node;
  /** A list with columns. */
  export function table<Item>(options: {
    id: string;
    items: readonly Item[];
    key: (item: Item) => string | number;
    columns: readonly { title: string; cell: (item: Item) => Child; align?: "left" | "right" }[];
    empty?: string;
    onSelect?: (item: Item) => unknown;
  }): Node;

  /**
   * Equal cells, for games, calendars, heatmaps and the like. It fills the width and can have 2,500
   * cells, with any numbers and about 200 different other texts. The user goes from cell to cell with
   * the mouse or the arrows, and clicks with the mouse or Enter.
   */
  export function board(options: {
    id: string;
    /** For people who can't see it. */
    label: string;
    rows: number;
    columns: number;
    /** What's in a cell. Rows and columns count from 0. */
    cell: (row: number, column: number) => Cell | string | number | null | undefined;
    /** `none` for a chessboard. `gaps` for single tiles, such as those of a heatmap. */
    lines?: "thin" | "none" | "gaps";
    /** A strong line after so many rows and columns, such as `[3, 3]` for a sudoku. */
    groups?: readonly [rows: number, columns: number];
    /** Beside the rows and above the columns. A long one goes on where the next ones are empty. */
    rowLabels?: readonly string[];
    columnLabels?: readonly string[];
    /** Of a cell, as a multiple of its width. 1 if you leave it out, so that it's a square. */
    height?: number;
    /**
     * The cell with the cursor, always together with `onSelect`. If you leave out both, Sepulkit keeps
     * the cursor itself, and `onKey` hears where it is. A board with both also keeps the keys when the
     * user clicks on one without, such as a row of digits to choose from.
     */
    selected?: readonly [row: number, column: number] | null;
    /** The user has gone to this cell, with a click or with the arrows, so `selected` has to follow. */
    onSelect?: (row: number, column: number) => unknown;
    onClick?: (row: number, column: number) => unknown;
    onRightClick?: (row: number, column: number) => unknown;
  }): Node;
  export interface Cell {
    /** As large as fits, also with several lines. */
    text?: string | number;
    bold?: boolean;
    /** Of the text. */
    color?: Color;
    fill?: Color;
    /** Of the fill, from 0 to 1. If you leave it out, a tone is so light that text stays readable. */
    strength?: number;
    /** Nine small ones at most, three in a row, if there's no text. An empty one keeps its place. */
    notes?: readonly (string | number)[];
    /** A small one at the top left. */
    corner?: string | number;
    /** What the mouse shows. */
    title?: string;
  }

  /** For everything else, such as charts. Nothing in there can be clicked. */
  export function drawing(options: {
    /**
     * In pixels. A panel usually has about 350, and what a tool shows about 700. If there's less
     * space than this, everything in it gets smaller, also the text.
     */
    width: number;
    height: number;
    /** For people who can't see it. */
    label: string;
    shapes: readonly Shape[];
  }): Node;
  /** Without a colour, it has the one of text. */
  export type Shape = { fill?: Color; stroke?: Color; strokeWidth?: number } & (
    | { kind: "rectangle"; x: number; y: number; width: number; height: number; radius?: number }
    | { kind: "circle"; x: number; y: number; radius: number }
    | { kind: "line"; points: readonly (readonly [x: number, y: number])[]; closed?: boolean }
    | {
        /** A letter is about `size * 0.55` wide. Leave out labels that would touch each other. */
        kind: "text";
        x: number;
        /** The line on which the letters stand. */
        y: number;
        text: string;
        /** 12 if you leave it out. */
        size?: number;
        align?: "left" | "center" | "right";
      }
  );
  /** A tone fits every theme. */
  export type Color = Tone | Hex;
  //# panel theme hook
  /** Such as `#ff8800`. */
  export type Hex = `#${string}`;

  //# theme hook
  // --- Themes

  export interface Theme {
    title: string;
    dark: boolean;
    /** What's missing comes from Sepulkit's own theme. */
    colors: {
      background?: Hex;
      /** What lies on top of it, such as menus and cards. */
      surface?: Hex;
      /** Behind the list of sessions. */
      sidebar?: Hex;
      border?: Hex;
      text?: Hex;
      /** Less important text. */
      muted?: Hex;
      accent?: Hex;
      /** On top of the accent. */
      accentText?: Hex;
      link?: Hex;
      selection?: Hex;
      good?: Hex;
      warning?: Hex;
      bad?: Hex;
    };
    /** For code. */
    syntax?: {
      comment?: Hex;
      keyword?: Hex;
      string?: Hex;
      number?: Hex;
      constant?: Hex;
      function?: Hex;
      type?: Hex;
      property?: Hex;
      variable?: Hex;
    };
  }

  //# tool panel hook
  // --- Tests

  export interface Test<SessionState, ProjectState, SharedState, Tools> {
    sessionState: SessionState;
    projectState: ProjectState;
    sharedState: SharedState;
    //# tool
    /** Calls a tool the way an agent does. Returns what the agent gets, or fails like the tool. */
    call<Name extends keyof Tools>(tool: Name, args: Arguments<Tools[Name]>): Promise<string>;
    //# panel hook
    /** Returns what the user sees. */
    command(name: string, text?: string): Promise<string | undefined>;
    //# panel
    panel(name: string): TestPanel;
    //# hook
    /** Runs a hook. Returns what it returns. */
    hooks: {
      beforePrompt(event: { prompt: string }): Promise<string | undefined>;
      beforeCall(event: Call): Promise<{ deny?: string; ask?: string } | undefined>;
      afterCall(event: Call & { output: string; failed: boolean }): Promise<string | undefined>;
      beforeEnd(event: { notes: number }): Promise<string | undefined>;
    };
    //# panel
    /** Draws a code block. Returns its text. */
    render(language: string, code: string): string | undefined;
    //# tool panel hook
    fake: {
      /** What there is to read, by path. `writeFile` changes it. */
      files: Record<string, string>;
      /** What `fetch` gets for this address. */
      fetch(
        url: string,
        answer: Answer | ((request: { method: string; body?: string }) => Answer),
      ): void;
      /**
       * What a command such as `git status --short` returns. The name of a program stands for all of
       * its other commands.
       */
      run(command: string, result: { exitCode?: number; stdout?: string; stderr?: string }): void;
      /**
       * The same for `session.start`: what it answers to each text that's written to it. Or a text that
       * it writes before it ends.
       */
      start(command: string, answer: string | ((text: string) => string | void)): void;
      /** What `costs` has to choose from. What's missing in `cacheCredits`, `dollars` and `isEstimate` is 0 or false. */
      costs?: (Omit<Cost, "cacheCredits" | "dollars" | "isEstimate"> &
        Partial<Pick<Cost, "cacheCredits" | "dollars" | "isEstimate">>)[];
      /** What the extension has sent with `prompt`. */
      readonly prompts: readonly string[];
    };
  }
  export interface Answer {
    status?: number;
    text?: string;
    json?: unknown;
  }

  //# panel
  export interface TestPanel {
    /** All it shows, with a line for each text, label and value. */
    readonly text: string;
    /** In a list, an ID is `list/key/id`. A cell of a board is `board/row/column`. */
    click(id: string): Promise<void>;
    rightClick(id: string): Promise<void>;
    /** Presses a key as the user would. The arrows move the cursor of a board. */
    key(key: string): Promise<void>;
    /** Of a field, a checkbox or a `select`. */
    change(id: string, value: string | boolean): Promise<void>;
    /** Presses Enter in a field, after writing `text` if there's one. */
    submit(id: string, text?: string): Promise<void>;
    /** A row of a list by its key, or a choice of a `select` by its value. */
    select(id: string, key: string | number): Promise<void>;
    refresh(): Promise<void>;
  }

  //# tool panel hook
  export function assert(condition: unknown, message?: string): asserts condition;
  /** Also compares what's in objects and arrays. */
  export function assertEqual<T>(actual: T, expected: T, message?: string): void;
  /** Wants an error with this in its message: `await assertThrows(() => call("add", {}), "text")`. */
  export function assertThrows(action: () => unknown, part?: string): Promise<void>;

  /** With 0, it's a break. Without one, code can run for 2 s until Sepulkit stops it. */
  export function sleep(milliseconds: number): Promise<void>;

  //# whole
  // --- How the types above work. There's nothing to use in here.

  export interface Extension {
    readonly kind: "extension";
  }

  export interface Mcp {
    needs: Needs;
    sharedState: { allowed: string[]; asksAlways: string[] };
    commands: { ask: Command<any> };
    tools: {
      tools: Tool<{ names: { type: "array"; items: { type: "string" }; optional: true } }, any>;
      call: Tool<
        {
          tool: { type: "string" };
          arguments: { type: "object"; optional: true };
          answers: { type: "object"; optional: true };
        },
        any
      >;
    };
  }

  /** What `run` gets for these parameters. */
  export type Arguments<P> = {
    -readonly [Name in keyof P as P[Name] extends { optional: true } ? never : Name]: Value<
      P[Name]
    >;
  } & {
    -readonly [Name in keyof P as P[Name] extends { optional: true } ? Name : never]?: Value<
      P[Name]
    >;
  } extends infer All
    ? { [Name in keyof All]: All[Name] }
    : never;
  type Value<P> = P extends { enum: readonly (infer Choice)[] }
    ? Choice
    : P extends { type: "string" }
      ? string
      : P extends { type: "number" | "integer" }
        ? number
        : P extends { type: "boolean" }
          ? boolean
          : P extends { type: "array"; items: infer Item }
            ? Value<Item>[]
            : P extends { type: "object"; properties: infer Properties }
              ? Arguments<Properties>
              : any;
  type Checked<P> = P extends { type: "object"; properties: object }
    ? "Name the parameters directly, without type, properties and required. Others are optional: true"
    : {
        [Name in keyof P]: P[Name] extends Parameter
          ? P[Name]
          : 'A parameter looks like { type: "string", description: "..." }. The types are string, number, integer, boolean, array and object';
      };

  type Plain<T> = T extends string | number | boolean | null | undefined
    ? T
    : T extends Lossy
      ? "State can only hold plain values, arrays and objects"
      : { [Key in keyof T]: Plain<T[Key]> };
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
//#
}

//# tool panel hook
/**
 * Only reaches the servers in `needs.network`. The answer has up to 10 MB and `seconds` of time, 30 if
 * you leave it out, and 600 at most.
 */
declare function fetch(
  url: string,
  options?: { method?: string; headers?: Record<string, string>; body?: string; seconds?: number },
): Promise<{
  /** Whether the status is from 200 to 299. */
  readonly ok: boolean;
  readonly status: number;
  readonly headers: { get(name: string): string | null };
  text(): Promise<string>;
  json(): Promise<any>;
  /** For an `image`. */
  base64(): Promise<string>;
}>;

/** Goes into the log of the extension. */
declare const console: {
  log(...values: unknown[]): void;
  warn(...values: unknown[]): void;
  error(...values: unknown[]): void;
};
