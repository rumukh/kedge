import { panel, text } from "kedge";

export default panel({
  title: "Broken",
  state: { items: [{ id: 1, title: "One" }] },
  view({ state, set }) {
    return text(state.items.find((item) => item.id === 2).title);
  },
});
