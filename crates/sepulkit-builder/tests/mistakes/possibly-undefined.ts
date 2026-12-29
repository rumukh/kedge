import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { items: [] as { id: number; done: boolean }[] },
  tools: {
    done: {
      description: "Ticks one off.",
      parameters: { id: { type: "integer" } },
      run({ id }, { sessionState }) {
        sessionState.items.find((item) => item.id === id).done = true;
        return "Done.";
      },
    },
  },
});
