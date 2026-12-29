// Expect TooSlow. Runs when the state is turned into JSON.
import { button, column, panel, text } from "sepulkit";

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      text("clicks: ?"),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          const bomb = {
            toJSON() {
              while (true) {}
            },
          };
          set({ clicks: bomb as never });
        },
      }),
    ]),
});