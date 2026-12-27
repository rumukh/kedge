import { extension, text } from "kedge";

export default extension({
  name: "example",
  description: "An example.",
  panels: {
    main: {
      title: "File",
      view: async ({ session }) => text(await session.readFile("README.md")),
    },
  },
});
