import { panel, text } from "sepulkit";

function describe(count: number): string {
  if (count > 0) return "some";
}

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    return text(describe(state.count));
  },
});
