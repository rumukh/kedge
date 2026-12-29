// Expect Threw. Sorting by a language's rules would be wrong without a word.
import { panel, text } from "sepulkit";

export const names = ["Zoe", "Ärzte", "Anna"].sort((a, b) => a.localeCompare(b));

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});
