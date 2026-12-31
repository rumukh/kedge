import { column, panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { count: 0 },
  async view({ state, set }) {
    return column([text(state.count)]);
  },
});
