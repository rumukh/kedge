import { assert, column, panel, text, type Child } from "sepulkit";

// Syntax that TypeScript adds or that is new in JavaScript. All of it has to survive the way from
// the type check to the engine.

enum Level {
  Low = 1,
  High = Low << 2,
}

const enum Direction {
  Up = "up",
  Down = "down",
}

namespace Shapes {
  export const sides = { triangle: 3, square: 4 } as const;
  export type Name = keyof typeof sides;
}

abstract class Counter<Key extends string> {
  static #made = 0;
  readonly #counts = new Map<Key, number>();
  static {
    Counter.#made = 0;
  }

  constructor(protected readonly step: number = 1) {
    Counter.#made += 1;
  }

  static get made(): number {
    return Counter.#made;
  }

  abstract label(key: Key): string;

  add(key: Key): this {
    this.#counts.set(key, this.#counts.getOrInsert(key, 0) + this.step);
    return this;
  }

  *[Symbol.iterator](): Generator<string, void> {
    for (const [key, count] of this.#counts) yield `${this.label(key)}: ${count}`;
  }
}

class Sides extends Counter<Shapes.Name> {
  override label(key: Shapes.Name): `${Shapes.Name} (${number})` {
    return `${key} (${Shapes.sides[key]})`;
  }
}

class Log implements Disposable {
  constructor(readonly lines: string[]) {}
  [Symbol.dispose](): void {
    this.lines.push("closed");
  }
}

function first<const Items extends readonly unknown[]>(items: Items): Items[0] {
  return items[0];
}

function isText(value: unknown): value is string {
  return typeof value === "string";
}

function lines(): string[] {
  const log: string[] = [];
  {
    using file = new Log(log);
    file.lines.push("open");
  }
  const counter = new Sides(2).add("square").add("square").add("triangle");
  const both = new Set([1, 2, 3]).intersection(new Set([2, 3, 4]));
  const byParity = Object.groupBy([1, 2, 3, 4, 5], (n) => (n % 2 ? "odd" : "even"));
  const taken = Iterator.from([5, 6, 7]).filter((n) => n > 5).take(1).toArray();
  const settings = { theme: "dark", size: 12 } satisfies Record<string, string | number>;
  const found = "2026-12-25".match(/(?<year>\d+)-(?<month>\d+)/)?.groups?.year ?? "none";
  const mixed: unknown[] = ["a", 1, "b"];
  return [
    ...log,
    ...counter,
    `made ${Counter.made}`,
    `levels ${Level.High} ${Level[Level.Low]}`,
    `direction ${Direction.Down}`,
    `both ${[...both].join()}`,
    `odd ${byParity.odd?.length ?? 0}`,
    `taken ${taken.join()}`,
    `theme ${settings.theme.toUpperCase()}`,
    `year ${found}`,
    `first ${first(["x", "y"])}`,
    `texts ${mixed.filter(isText).join()}`,
    `sum ${Math.sumPrecise([0.1, 0.2, 0.3])}`,
    `escaped ${RegExp.escape("a.b")}`,
    `next to last ${[1, 2, 3].at(-2)}`,
  ];
}

const later = await Promise.try(async () => {
  let sum = 0;
  for await (const n of [1, Promise.resolve(2)]) sum += n;
  return sum;
});

export default panel({
  title: "Modern",
  state: { later },
  view: ({ state }) => column([...lines().map((line): Child => text(line)), `later ${state.later}`]),
  tests: {
    "all of it works": (panel) => {
      for (const line of [
        "open",
        "closed",
        "square (4): 4",
        "levels 4 Low",
        "direction down",
        "both 2,3",
        "odd 3",
        "taken 6",
        "year 2026",
        "texts a,b",
        "sum 0.6",
        "next to last 2",
        "later 3",
      ]) {
        assert(panel.text.split("\n").includes(line), `"${line}" is missing in:\n${panel.text}`);
      }
    },
  },
});
