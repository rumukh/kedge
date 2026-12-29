import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { items: [] as string[] },
  tools: {
    add: {
      description: "Adds one.",
      parameters: { title: { type: "string" } },
      run({ title }, { sessionState }) {
        sessionState.items.push(title);
      },
    },
  },
});
