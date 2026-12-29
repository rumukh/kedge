// Expect BadPanel.
import { button, column, panel, text } from "sepulkit";

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      text("x".repeat(state.clicks)),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          set({ clicks: 1_000_000 });
        },
      }),
    ]),
});