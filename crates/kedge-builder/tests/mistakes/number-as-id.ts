import { button, extension } from "kedge";

export default extension({
  name: "example",
  description: "An example.",
  panels: {
    main: { title: "A", view: () => button({ id: 1, label: "A", onClick() {} }) },
  },
});
