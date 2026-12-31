import { button, panel } from "sepulkit";

export default panel({
  title: "Broken",
  state: { count: 0 },
  view({ state, set }) {
    return button({ id: "add", label: "Add", onClick: () => { state.count += 1; } });
  },
});
