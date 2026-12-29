import { extension } from "sepulkit";
import { format } from "date-fns";

export default extension({
  name: "example",
  description: "An example.",
  tools: { now: { description: "Says when it is.", run: () => format(new Date(), "yyyy") } },
});
