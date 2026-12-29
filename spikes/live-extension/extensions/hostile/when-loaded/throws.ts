// Expect Threw.
import { panel, text } from "sepulkit";

throw new Error("not today");

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});