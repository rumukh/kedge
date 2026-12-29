import { extension } from "sepulkit";

export default extension({
  description: "An example.",
  tool: { add: { description: "Adds one.", run: () => "Added." } },
});
