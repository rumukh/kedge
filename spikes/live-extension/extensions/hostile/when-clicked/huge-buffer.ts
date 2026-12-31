// Expect a report and no rollback. The engine refuses one huge allocation as an ordinary error.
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
          new Uint8Array(2 ** 31).fill(1);
        },
      }),
    ]),
});