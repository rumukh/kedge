import { button, panel } from "kedge";

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    return button({ id: "add", onClick: () => set({ count: state.count + 1 }) });
  },
});
