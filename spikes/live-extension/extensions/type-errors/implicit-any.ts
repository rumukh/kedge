import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { count: 1 },
  view({ state, set }) {
    const double = (value) => value * 2;
    return text(double(state.count));
  },
});
