// Expect TooSlow. The handler is fine, describing the panel afterwards is not.
import { button, column, panel, text } from "sepulkit";

function slow(clicks: number): string {
  while (clicks === 1000) {}
  return `clicks: ${clicks}`;
}

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      text(slow(state.clicks)),
      button({ id: "count", label: "Count", onClick: () => set({ clicks: state.clicks + 1 }) }),
      button({
        id: "go",
        label: "Go",
        onClick: () => {
          set({ clicks: 1000 });
        },
      }),
    ]),
});