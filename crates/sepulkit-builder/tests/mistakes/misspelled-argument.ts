import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  tools: {
    add: {
      description: "Adds one.",
      parameters: { title: { type: "string" }, count: { type: "integer", optional: true } },
      run: ({ titel, count }) => `${titel} ${count + 1}`,
    },
  },
});
