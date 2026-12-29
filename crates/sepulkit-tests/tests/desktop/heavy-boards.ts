import { board, column, extension, sleep, text, type Tone } from "sepulkit";

const digits = [1, 2, 3, 4, 5, 6, 7, 8, 9];
const tones: Tone[] = ["normal", "accent", "good", "warning", "bad"];

/** More boards than anybody would want at once, and everything in them changes with every round. */
export default extension({
  name: "heavy",
  description: "Shows as many cells as a panel can.",
  sessionState: { round: 0 },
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
      title: "Boards",
      view: ({ sessionState: { round } }) =>
        column([
          text(`Round ${round}`, { style: "heading" }),
          board({
            id: "sudoku",
            label: "A sudoku with all notes",
            rows: 9,
            columns: 9,
            groups: [3, 3],
            cell: (row, column) => ({
              notes: digits.map((digit) => ((digit + row * column + round) % 7 ? digit : "")),
            }),
            onSelect() {},
          }),
          board({
            id: "mines",
            label: "Mines",
            rows: 16,
            columns: 30,
            lines: "gaps",
            cell: (row, column) => {
              const count = (row * 7 + column * 3 + round) % 9;
              return { text: count || "", color: tones[count % 5], fill: count ? undefined : "muted" };
            },
            onClick() {},
          }),
          board({
            id: "all",
            label: "2,500 different texts",
            rows: 50,
            columns: 50,
            cell: (row, column) => row * 50 + column + round,
          }),
        ]),
      onKey() {},
    },
  },
});
