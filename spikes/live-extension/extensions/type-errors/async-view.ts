import { column, panel, text } from "kedge";

export default panel({
  title: "Broken",
  state: { count: 0 },
  async view({ state, set }) {
    return column([text(state.count)]);
  },
});
