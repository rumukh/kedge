// Paints a small picture of dots, with the mouse or with the keyboard.

import { assertEqual, board, button, column, extension, row, spacer, text, type Tone } from "sepulkit";

const SIZE = 12;
const PENS: Tone[] = ["accent", "good", "warning", "bad"];

interface Picture {
  /** The number of a pen for each painted dot, such as `{ "2/3": 0 }`. */
  dots: Record<string, number>;
  pen: number;
  at: [row: number, column: number];
}

export default extension({
  name: "dots",
  description: "Paints small pictures.",
  projectState: { dots: {}, pen: 0, at: [0, 0] } as Picture,

  panels: {
    picture: {
      title: "Dots",
      key: "ctrl-shift-o",
      view: ({ projectState: picture }) =>
        column([
          board({
            id: "dots",
            label: "Picture",
            rows: SIZE,
            columns: SIZE,
            cell(row, column) {
              const pen = picture.dots[`${row}/${column}`];
              return pen === undefined ? null : { fill: PENS[pen], strength: 1 };
            },
            selected: picture.at,
            onSelect(row, column) {
              picture.at = [row, column];
            },
            onClick(row, column) {
              picture.dots[`${row}/${column}`] = picture.pen;
            },
          }),
          row([
            ...PENS.map((tone, pen) =>
              button({
                id: `pen-${pen}`,
                label: pen === picture.pen ? `✓ ${pen + 1}` : `${pen + 1}`,
                tone,
                onClick: () => (picture.pen = pen),
              }),
            ),
            spacer(),
            button({
              id: "clear",
              label: "Clear",
              tone: "muted",
              disabled: Object.keys(picture.dots).length === 0,
              confirm: "Remove all dots?",
              onClick: () => (picture.dots = {}),
            }),
          ]),
          text("1 to 4 paint, and Backspace removes.", { tone: "muted", style: "small" }),
        ]),
      // The arrows aren't in here, because the board has them.
      onKey(key, { projectState: picture }) {
        const [row, column] = picture.at;
        const pen = Number(key) - 1;
        if (pen in PENS) picture.dots[`${row}/${column}`] = pen;
        if (key === "Backspace" || key === "Delete") delete picture.dots[`${row}/${column}`];
      },
    },
  },

  tests: {
    async "the keyboard paints where the cursor is"({ panel, projectState }) {
      const picture = panel("picture");
      await picture.click("dots/2/3");
      await picture.key("ArrowRight");
      await picture.key("4");
      assertEqual(projectState.dots, { "2/3": 0, "2/4": 3 });
      await picture.key("Backspace");
      assertEqual(projectState.dots, { "2/3": 0 });
    },
  },
});