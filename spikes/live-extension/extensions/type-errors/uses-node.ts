import { readFileSync } from "node:fs";
import { panel, text } from "sepulkit";

export default panel({
  title: "Broken",
  state: {},
  view: () => text(readFileSync("secrets.txt", "utf8")),
});
