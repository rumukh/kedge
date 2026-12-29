import { extension, text } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  panels: {
    main: { title: "A", view: () => text("Failed", { tone: "error" }) },
  },
});
