// Expect TooMuchMemory.
import { panel, text } from "sepulkit";

const kept: string[] = [];
while (true) kept.push("x".repeat(1000) + kept.length);

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});