import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  tools: {
    add: {
      description: "Adds one.",
      parameters: {
        type: "object",
        properties: { title: { type: "string" } },
        required: ["title"],
      },
      run: ({ title }) => `Added ${title}.`,
    },
  },
});
