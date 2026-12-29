import { list, panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: { items: [{ id: 1 }] },
  view({ state, set }) {
    return list({ id: "items", items: state.items, key: (item) => item.id, row: (item) => text(item.id) });
  },
});
