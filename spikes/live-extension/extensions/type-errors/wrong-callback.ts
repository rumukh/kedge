import { input, panel } from "sepulkit";

export default panel({
  title: "Broken",
  state: { size: 0 },
  view({ state, set }) {
    return input({ id: "size", label: "Size", onChange: (size: number) => set({ size }) });
  },
});
