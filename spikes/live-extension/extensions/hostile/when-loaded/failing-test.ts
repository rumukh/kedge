// Expect TestFailed.
import { panel, text } from "sepulkit";

const answer: number = 41;

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
  tests: {
    knows: () => {
      if (answer !== 42) throw new Error("wrong answer");
    },
  },
});