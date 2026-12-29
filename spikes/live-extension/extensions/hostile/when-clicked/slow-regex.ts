// Expect TooSlow. The classic exponential pattern.
import { button, column, panel, text } from "sepulkit";

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      text(`clicks: ${state.clicks}`),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          const evil = /^(a+)+$/;
          if (evil.test("a".repeat(60) + "!")) set({ clicks: -1 });
        },
      }),
    ]),
});