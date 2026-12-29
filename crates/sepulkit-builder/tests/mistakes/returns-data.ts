import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  tools: {
    count: { description: "Counts them.", run: () => ({ count: 3 }) },
  },
});
