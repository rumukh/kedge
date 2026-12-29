import { button, extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  sessionState: { count: 0 },
  panels: {
    main: {
      title: "Count",
      view: ({ sessionState }) =>
        button({ id: "more", label: "More", onClick: () => void (sessionState.cuont += 1) }),
    },
  },
});
