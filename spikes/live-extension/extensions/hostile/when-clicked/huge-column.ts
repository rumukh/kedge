// Expect BadPanel. Unlike a list, the app would lay all of it out on every frame.
import { button, column, panel, text } from "sepulkit";

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      column([...Array(state.clicks).keys()].map((number) => text(number))),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          set({ clicks: 5000 });
        },
      }),
    ]),
});