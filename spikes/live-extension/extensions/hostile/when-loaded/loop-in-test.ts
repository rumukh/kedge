// Expect TooSlow.
import { panel, text } from "kedge";

const forever = true;

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
  tests: {
    loops: () => {
      while (forever) {}
    },
  },
});