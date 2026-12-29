// Expect TooSlow. Every step is short, but they never end.
import { button, column, panel, text } from "sepulkit";

function again(): void {
  void Promise.resolve().then(again);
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
          again();
        },
      }),
    ]),
});