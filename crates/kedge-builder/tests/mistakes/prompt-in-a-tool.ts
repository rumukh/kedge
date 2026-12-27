import { extension } from "kedge";

export default extension({
  name: "example",
  description: "An example.",
  tools: {
    ask: {
      description: "Asks.",
      run(_, { prompt }) {
        prompt("Go on.");
        return "Asked.";
      },
    },
  },
});
