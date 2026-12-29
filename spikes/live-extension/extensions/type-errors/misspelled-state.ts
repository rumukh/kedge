import { button, panel } from "sepulkit";

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    return button({ id: "add", label: "Add", onClick: () => set({ cuont: state.count }) });
  },
});
