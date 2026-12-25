import { panel, text } from "kedge";

export default panel({
  title: "Broken",
  state: { name: "kedge" },
  view({ state, set }) {
    return text(state.name.toUppercase());
  },
});
