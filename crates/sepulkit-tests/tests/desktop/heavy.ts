import { button, column, drawing, extension, input, row, sleep, spacer, table, text } from "sepulkit";

const items = Array.from({ length: 5_000 }, (_, id) => ({ id, name: `Thing number ${id}` }));
const lines = Array.from({ length: 45 }, (_, line) => line);
const steps = Array.from({ length: 120 }, (_, step) => step);

/** Has nearly as much as Sepulkit accepts, and everything in it changes with every round. */
export default extension({
  name: "heavy",
  description: "Shows as much as a panel can.",
  sessionState: { round: 0, name: "" },
  commands: {
    run: {
      title: "Change it all the time",
      async run(text, { sessionState }) {
        const end = Date.now() + Number(text) * 1_000;
        while (Date.now() < end) {
          sessionState.round++;
          await sleep(16);
        }
      },
    },
  },
  panels: {
    main: {
      title: "Heavy",
      view: ({ sessionState: { round, name } }) =>
        column([
          row([text(`Round ${round}`, { style: "heading" }), spacer(), button({
            id: "more",
            label: "More",
            onClick() {},
          })]),
          input({ id: "name", label: "Name", value: name, onChange() {} }),
          drawing({
            width: 320,
            height: 90,
            label: "Something that moves",
            shapes: steps.map((step) => ({
              kind: "rectangle" as const,
              x: step * 2.6,
              y: 45 + 40 * Math.sin((step + round) / 9),
              width: 2,
              height: 4,
              fill: "accent" as const,
            })),
          }),
          ...lines.map((line) => text(`Line ${line} of round ${round}`)),
          table({
            id: "things",
            items,
            key: (item) => item.id,
            columns: [
              { title: "Name", cell: (item) => item.name },
              { title: "Now", cell: (item) => text(item.id * round, { tone: "accent" }) },
              { title: "", cell: () => "ok" },
            ],
          }),
        ]),
    },
  },
});
