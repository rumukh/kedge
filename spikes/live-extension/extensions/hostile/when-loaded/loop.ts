// Expect TooSlow.
import { panel, text } from "kedge";

while (true) {}

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});