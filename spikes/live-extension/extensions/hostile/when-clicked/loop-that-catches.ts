// Expect TooSlow. Catching the interruption must not help.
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
          while (true) {
            try {
              while (true) {}
            } catch {
              continue;
            } finally {
              set({ clicks: -1 });
            }
          }
        },
      }),
    ]),
});