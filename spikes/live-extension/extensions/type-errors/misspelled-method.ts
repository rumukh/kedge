import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { name: "sepulkit" },
  view({ state, set }) {
    return text(state.name.toUppercase());
  },
});
