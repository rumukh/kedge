// Expect a report and no rollback. Running out of stack is an ordinary error.
import { button, column, panel, text } from "sepulkit";

function deeper(depth: number): number {
  return deeper(depth + 1) + 1;
}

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
          set({ clicks: deeper(0) });
        },
      }),
    ]),
});