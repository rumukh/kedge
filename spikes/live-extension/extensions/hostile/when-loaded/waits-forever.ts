// Expect Threw. The module never finishes.
import { panel, text } from "sepulkit";

await new Promise(() => {});

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});