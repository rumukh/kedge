import { extension, useState, h1 } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  panels: {
    main: { title: "A", view: () => h1("A") },
  },
});
