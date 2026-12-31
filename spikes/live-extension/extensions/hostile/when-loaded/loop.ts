// Expect TooSlow.
import { panel, text } from "sepulkit";

while (true) {}

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});