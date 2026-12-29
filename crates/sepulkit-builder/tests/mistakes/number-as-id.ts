import { button, extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  panels: {
    main: { title: "A", view: () => button({ id: 1, label: "A", onClick() {} }) },
  },
});
