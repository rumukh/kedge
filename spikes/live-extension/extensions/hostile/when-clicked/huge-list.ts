// Expect BadPanel.
import { button, column, list, panel, text } from "sepulkit";

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      list({
        id: "rows",
        items: [...Array(state.clicks).keys()],
        key: String,
        row: (number) => text(number),
      }),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          set({ clicks: 6_000 });
        },
      }),
    ]),
});