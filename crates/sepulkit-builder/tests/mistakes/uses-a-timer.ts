import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { count: 0 },
  commands: {
    later: {
      title: "Later",
      run(_, { sessionState }) {
        setTimeout(() => (sessionState.count += 1), 1000);
      },
    },
  },
});
