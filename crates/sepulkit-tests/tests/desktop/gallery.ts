import {
  button,
  checkbox,
  code,
  column,
  diff,
  drawing,
  extension,
  image,
  input,
  link,
  list,
  markdown,
  row,
  select,
  sleep,
  spacer,
  table,
  text,
} from "sepulkit";

// Four squares with two colours, 8 pixels wide.
const picture =
  "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAHElEQVR4nGOQzmyFoxUpDHDEQEUJZA6yIipKAAAQjkKhFR2zCQAAAABJRU5ErkJggg==";

const costs = [
  { day: "Mon", copilot: 12, tests: 4 },
  { day: "Tue", copilot: 30, tests: 9 },
  { day: "Wed", copilot: 21, tests: 6 },
  { day: "Thu", copilot: 44, tests: 12 },
  { day: "Fri", copilot: 17, tests: 3 },
];

const chart = () => {
  const height = 120;
  const scale = (value: number) => (value / 60) * height;
  return drawing({
    width: 320,
    height: height + 24,
    label: "What agents have cost this week",
    shapes: [
      { kind: "line", points: [[0, height], [320, height]], stroke: "muted", strokeWidth: 1 },
      ...costs.flatMap(({ day, copilot, tests }, index) => {
        const x = 12 + index * 62;
        return [
          {
            kind: "rectangle" as const,
            x,
            y: height - scale(copilot),
            width: 22,
            height: scale(copilot),
            radius: 3,
            fill: "accent" as const,
          },
          {
            kind: "rectangle" as const,
            x: x + 25,
            y: height - scale(tests),
            width: 22,
            height: scale(tests),
            radius: 3,
            fill: "warning" as const,
          },
          { kind: "text" as const, x: x + 24, y: height + 16, text: day, align: "center" as const },
        ];
      }),
      {
        kind: "line",
        points: costs.map(({ copilot }, index) => [23 + index * 62, height - scale(copilot) - 8]),
        stroke: "good",
        strokeWidth: 2,
      },
      { kind: "circle", x: 23 + 3 * 62, y: height - scale(44) - 8, radius: 4, fill: "bad" },
    ],
  });
};

export default extension({
  name: "gallery",
  description: "Shows everything that a panel can have.",
  sessionState: {
    name: "",
    notes: "First line\nSecond line",
    size: "medium" as "small" | "medium" | "large",
    isOn: true,
    chosen: "",
    count: 0,
    left: 3,
  },

  panels: {
    texts: {
      title: "Texts",
      view: () =>
        column(
          [
            text("A heading", { style: "heading" }),
            text("An ordinary text that is long enough to need more than one line in a panel."),
            text("A small one", { style: "small", tone: "muted" }),
            text("code --style", { style: "code" }),
            row([
              text("muted", { tone: "muted" }),
              text("accent", { tone: "accent" }),
              text("good", { tone: "good" }),
              text("warning", { tone: "warning" }),
              text("bad", { tone: "bad" }),
              spacer(),
              text("right"),
            ]),
            markdown(
              "## Markdown\n\nWith **bold**, `code` and [a link](https://example.org).\n\n- one\n- two\n  - three\n\n| Name | Size |\n|---|--:|\n| a.rs | 12 |\n| b.rs | 1,300 |",
            ),
            code("fn main() {\n    println!(\"Hello\"); // says it\n}", { language: "rust" }),
            diff("let a = 1;\nlet b = 2;\n", "let a = 1;\nlet b = 3;\n", { path: "src/a.rs" }),
            row([link("Example", "https://example.org/a"), link("github.com", "https://evil.example/")]),
          ],
          { gap: "medium" },
        ),
    },

    controls: {
      title: "Controls",
      refresh: { seconds: 600, run: () => {} },
      view: ({ sessionState }) =>
        column(
          [
            row([
              button({ id: "normal", label: "Normal", onClick: () => { sessionState.count++; } }),
              button({ id: "accent", label: "Accent", tone: "accent", onClick: () => {} }),
              button({ id: "muted", label: "Muted", tone: "muted", onClick: () => {} }),
              button({ id: "good", label: "Good", tone: "good", onClick: () => {} }),
              button({ id: "warning", label: "Warning", tone: "warning", onClick: () => {} }),
              button({ id: "bad", label: "Bad", tone: "bad", onClick: () => {} }),
              button({ id: "off", label: "Disabled", disabled: true, onClick: () => {} }),
            ]),
            text(`${sessionState.count} clicks, ${sessionState.left} left`),
            text(`name ${sessionState.name}, notes ${sessionState.notes.length}, ${sessionState.size}`),
            row([
              button({
                id: "delete",
                label: "Delete one",
                tone: "bad",
                confirm: `Delete one of ${sessionState.left}?`,
                onClick: () => {
                  sessionState.left--;
                },
              }),
              button({
                id: "slow",
                label: "Takes a while",
                onClick: async () => {
                  await sleep(1500);
                  sessionState.count += 10;
                },
              }),
              button({
                id: "fail",
                label: "Fails",
                onClick: () => {
                  throw new Error("The printer is on fire.");
                },
              }),
            ]),
            checkbox({
              id: "on",
              label: "A checkbox with a long label that goes on in the next line of the panel",
              checked: sessionState.isOn,
              onChange: (isOn) => {
                sessionState.isOn = isOn;
              },
            }),
            select({
              id: "size",
              label: "Size",
              value: sessionState.size,
              choices: { small: "Small", medium: "Medium", large: "Large" },
              onChange: (size) => {
                sessionState.size = size;
              },
            }),
            input({
              id: "name",
              label: "Name",
              placeholder: "What's it called?",
              value: sessionState.name,
              onChange: (name) => {
                // Only digits.
                sessionState.name = name.replace(/\D/g, "");
              },
            }),
            input({
              id: "notes",
              label: "Notes",
              multiline: true,
              value: sessionState.notes,
              onSubmit: (notes) => {
                sessionState.notes = notes;
              },
            }),
            input({ id: "locked", label: "Locked", value: "Nobody can change this", disabled: true }),
          ],
          { gap: "medium" },
        ),
    },

    lists: {
      title: "Lists",
      view: ({ sessionState }) =>
        column(
          [
            text(`Chosen: ${sessionState.chosen || "nothing"}`),
            table({
              id: "costs",
              items: costs,
              key: (cost) => cost.day,
              columns: [
                { title: "Day", cell: (cost) => cost.day },
                { title: "Agents", cell: (cost) => cost.copilot, align: "right" },
                { title: "Tests", cell: (cost) => text(cost.tests, { tone: "muted" }), align: "right" },
              ],
              onSelect: (cost) => {
                sessionState.chosen = cost.day;
              },
            }),
            list({
              id: "numbers",
              items: Array.from({ length: 2000 }, (_, index) => index + 1),
              key: (number) => number,
              row: (number) => row([text(`Number ${number}`), spacer(), text(number * number, { tone: "muted" })]),
              onSelect: (number) => {
                sessionState.chosen = `${number}`;
              },
            }),
          ],
          { gap: "medium" },
        ),
    },

    drawings: {
      title: "Drawings",
      view: () =>
        column(
          [
            text("What agents have cost", { style: "heading" }),
            chart(),
            row([
              image({ data: picture, type: "image/png", label: "Two colours", width: 48 }),
              text("A picture, and a text beside it."),
            ]),
          ],
          { gap: "medium" },
        ),
    },
  },
});