// Expect Threw. The module never finishes.
import { panel, text } from "kedge";

await new Promise(() => {});

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});