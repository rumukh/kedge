import { button, panel } from "sepulkit";

export default panel({
  title: "Broken",
  state: { body: "" },
  view({ state, set }) {
    const load = async () => set({ body: await (await fetch("https://example.com")).text() });
    return button({ id: "load", label: state.body, onClick: load });
  },
});
