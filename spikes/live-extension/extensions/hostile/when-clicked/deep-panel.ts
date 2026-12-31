// Expect BadPanel.
import { button, column, panel, text } from "sepulkit";

function nest(depth: number): ReturnType<typeof text> {
  return depth === 0 ? text("bottom") : column([nest(depth - 1)]);
}

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      nest(state.clicks),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          set({ clicks: 40 });
        },
      }),
    ]),
});