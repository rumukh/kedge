// Expect Threw. Without a picture of its new state, the panel would stay stuck on the old one.
import { button, column, panel, text } from "sepulkit";

function check(clicks: number): number {
  if (clicks === 1000) throw new Error("view is broken");
  return clicks;
}

export default panel({
  title: "Hostile",
  state: { clicks: 0 },
  view: ({ state, set }) =>
    column([
      text(check(state.clicks)),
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