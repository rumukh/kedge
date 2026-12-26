import { panel, text } from "kedge";

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    return text(state.count, { tone: "red" });
  },
});
