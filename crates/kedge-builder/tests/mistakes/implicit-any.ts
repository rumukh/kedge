import { extension } from "kedge";

const describe = (title) => `Added ${title}.`;

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { items: [] },
  tools: {
    add: {
      description: "Adds one.",
      parameters: { title: { type: "string" } },
      run({ title }, { sessionState }) {
        sessionState.items.push(title);
        return describe(title);
      },
    },
  },
});
