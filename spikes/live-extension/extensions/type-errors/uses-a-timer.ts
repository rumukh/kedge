import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    setTimeout(() => set({ count: state.count + 1 }), 1000);
    return text(state.count);
  },
});
