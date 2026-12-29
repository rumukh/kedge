import { extension } from "sepulkit";

export default extension({
  name: "example",
  description: "An example.",
  tools: { add: { description: "Adds one.", run: () => "Added." } },
  tests: {
    async "adds one"({ call }) {
      await call("ad", {});
    },
  },
});
