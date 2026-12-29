import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { opened: new Date() },
  view({ state, set }) {
    return text(state.opened.toISOString());
  },
});
