import { extension } from "kedge";

export default extension({
  description: "An example.",
  tool: { add: { description: "Adds one.", run: () => "Added." } },
});
