import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    return text(state.count, { tone: "red" });
  },
});
