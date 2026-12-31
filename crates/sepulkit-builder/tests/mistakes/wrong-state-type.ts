import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { title: "" },
  commands: {
    clear: {
      title: "Clear",
      run(_, { sessionState }) {
        sessionState.title = null;
      },
    },
  },
});
