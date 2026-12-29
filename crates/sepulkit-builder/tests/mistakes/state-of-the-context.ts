import { extension, text } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { count: 0 },
  panels: {
    main: { title: "Count", view: ({ state }) => text(state.count) },
  },
});
