import { extension } from "sepulkit";
import { readdir } from "node:fs/promises";

export default extension({
  name: "example",
  description: "An example.",
  tools: {
    list: {
      description: "Lists the files.",
      run: async () => (await readdir(process.cwd())).join("\n"),
    },
  },
});
