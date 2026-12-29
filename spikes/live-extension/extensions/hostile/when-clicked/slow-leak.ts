// Expect TooMuchMemory. Each click keeps 5 MB, so it takes about a dozen.
import { button, column, panel, text } from "sepulkit";

const kept: Uint8Array[] = [];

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
          kept.push(new Uint8Array(5_000_000).fill(1));
          set({ clicks: state.clicks + 1 });
        },
      }),
    ]),
});