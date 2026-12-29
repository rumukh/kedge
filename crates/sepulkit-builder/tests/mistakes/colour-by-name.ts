import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  themes: { night: { title: "Night", dark: true, colors: { background: "black" } } },
});
