// Expect NoReply. Reversing takes minutes inside the engine, where nothing asks whether it should
// stop. Only ending the process helps.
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
          const reversed = new Array(4_294_967_295).reverse();
          set({ clicks: reversed.length });
        },
      }),
    ]),
});