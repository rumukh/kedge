import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  tools: {
    good: {
      description: "This one is fine.",
      parameters: { count: { type: "integer" } },
      run: ({ count }) => (count + 1).toFixed(),
    },
    bad: {
      description: "This one isn't.",
      parameters: { count: { type: "int" } },
      run: ({ count }) => `${count}`,
    },
  },
});
