// Expect Threw. The type check cannot see this one.
import { panel, text } from "kedge";

const load = new Function("name", "return import(name)") as (name: string) => Promise<unknown>;
await load("kedge:internal");

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});