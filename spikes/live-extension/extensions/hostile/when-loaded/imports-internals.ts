// Expect Threw. The type check cannot see this one.
import { panel, text } from "sepulkit";

const load = new Function("name", "return import(name)") as (name: string) => Promise<unknown>;
await load("sepulkit:internal");

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});