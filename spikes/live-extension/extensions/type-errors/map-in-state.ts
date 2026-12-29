import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { seen: new Map<string, number>() },
  view({ state, set }) {
    return text(state.seen.size);
  },
});
