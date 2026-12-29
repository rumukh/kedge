import { button, column, extension, text } from "sepulkit";

export default extension({
  name: "counter",
  description: "Counts what you count.",
  sessionState: { count: 0 },
  panels: {
    main: {
      title: "Counter",
      view: ({ sessionState }) =>
        column([
          text(`${sessionState.count} so far`),
          button({ id: "add", label: "One more", onClick: () => void sessionState.count++ }),
        ]),
    },
  },
});
